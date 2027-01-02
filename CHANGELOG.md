# Changelog

Release notes of i3cm-base, newest first. Versions before 0.11.1 are described by their git tags
(`git tag -n`, `git log v0.10.0..v0.11.0`). Operators: read the upgrade notes of a release before
deploying it; the details are in [docs/operator/README.md](docs/operator/README.md#upgrades).

## Unreleased

- **Fixed: refusals in protected rooms say `room.protected`.** A caller who does not read the
  protected room (a module's acting account, say) was told `room.unknown`; it now gets
  `room.protected` like a caller who reads the room, without naming the room. A `link` with
  `replace: true` in a protected room answered `rights.denied` where module hooks run; it now
  answers `room.protected`.
- **Changed: the image bundles `colors` 0.18.0.**
- **Added: open work keeps rooms from being protected and objects from being frozen.** A module
  marks a named filter `openWork: true`; an object it finds is work in progress. A `protect` that
  would make such an object write-protected, and a `remove` that takes away its last own
  placement outside a protection, answer 409 `room.open_processing` (`count`, `ids`, `filters`);
  freezing it, or a whole with such a part, also by `@autoFreeze`, answers 409
  `object.open_work`, on the end state of the order. The kernel evaluates the filter without the
  caller's rights; an object whose work failed for good does not count, and the kernel's own
  orders are not bound. The check is repeated at the commit, so it also covers an order that
  writes open work (or moves a room holding it) into a room another order protects at the same
  time, and the end of an explicit transaction; work that becomes open only through other
  objects (reference paths, `first`) is found by the next `protect` or freeze. A filter of open work cannot use `%me`
  (`filter.open_work_me`). `GET /v1/filters` shows `openWork`. Feature `open-work` in
  `GET /v1/version`.
- **Added: `_writable('<type>')`, what the caller may write, as a filter criterion.** It holds where
  the caller may write the type at the object as an order would: `write` on it where it is
  attached, the right to attach it where not, not frozen, and with room protection as writing
  applies it. It works in queries, lists, module code and named filters, with `and`, `or` and
  `not()`. Feature `writable-filter` in `GET /v1/version`.
- **Changed: a lock by filter asks for the filter's type.** It takes only objects where the caller
  may write the filter's type (or attach it), or, where it is attached, a type it requires (the
  document a processing type hangs on), or holds `derive` for derived texts; apart from derived
  texts it leaves write-protected objects out. Write on another type of the object no longer counts. A drone that wrote only another type of the object gets no lock now:
  give it `write` on the filter's type.
- **Changed: deactivating a person leaves their agents working.** Until now the agents a person
  invited were deactivated with the person. They now go on, so work an agent does for others does
  not stop with its person. An order that confirms `agents` (`"confirm": ["agents"]`, or
  `I3cm-Confirm: agents` on `PATCH /v1/objects/{id}`) switches them off with the person as before.
  Deleting a person is unchanged, as are the agent accounts modules made for a person. Feature
  `agents-keep-running` in `GET /v1/version`.
- **Fixed: module code could not lift a protection and freeze a whole with parts in one run.**
  The checks at the end of a module operation or lifecycle hook used the protection the run began
  with, so the parts of a whole frozen after an `unprotect` were refused with `room.protected`.
  The end of the run now uses the protection the run left. A part of a frozen whole counts as
  protected at the end only through a room protected both when the `freeze` marked it and at the
  end, so a run may also protect again after the freeze. This holds for every order: a `freeze`
  followed by a `protect` of a part's room in the same order, refused before, now freezes.
- **Added: module code seats the person who asked without reading their account.** Module code
  acting as a module's carrier may now seat the person whose request started the operation, and
  take them off a seat, also where the carrier does not read that person's account. Until now
  `seat` and `unseat` answered `object.not_found` then, so a carrier had to read every account of
  the tenant to seat the person it was acting for. Other holders still need a read right, and
  seats filled by `grant` are unchanged. Feature `seat-requester` in `GET /v1/version`.
- **Added: an invitation can be looked up without redeeming it.** `POST /v1/invitations/peek
  {"secret"}` (feature `invitation-peek`) names whom an open device invitation signs in (account,
  display name, tenant), so a user interface can redeem only on a click and a mail scanner opening
  the link uses nothing up. Every other secret, a claim included, answers alike (404
  `invitation.unknown`); it counts against the redeem limit. The bundled web interface still
  redeems on opening for now.
- **Fixed: a protection module code set or lifted held only for the handle that sent it.** After
  an `order()` with `protect` or `unprotect`, the other handles of the same run (the caller's, or
  a carrier impersonated before) still read and wrote with the old state, so writing through
  them after a lift was refused with `room.protected`. Every handle of the run now acts with the
  new state, as the documentation says.

## 0.13.0-beta.7 (2027-01-02)

Pre-release of milestone 0.13, the seventh beta. The latest stable release stays 0.12.10. It makes
room protection stricter: placement rules and wholes no longer lift it, a write-protected object is
not placed elsewhere, and objects name the room that protects them (`protectedBy`). A module's
version now comes from its package's `module.json`, a lifecycle hook may report what it did, and a
module can give a room it created its kind later, outside a hook. Operators: packages whose
`module.json` declares no version, or whose file name names another version, are refused now, and an
`upgrade` hook that gives a protected room its kind fails now (see the [upgrade
notes](docs/operator/README.md#upgrades)).

- **Added: a room kind given later outside a lifecycle hook.** The carrier of the module that
  declares a room kind gives a room it created itself, and that has no kind yet, that kind also
  from an operation or a schedule, with the same `update` of `{"base:Room": {"kind": …}}` as in
  the hook. So a module whose `upgrade` hook passed over a protected room catches up once the
  protection is lifted, without a new version. Only a declared kind that is not retired; the room's
  protection holds (`room.protected`), the kind stays fixed once set, and the change is a version
  like any update. Anyone else outside a hook, and a room someone else created, are refused with
  `room.kind_fixed` as before; module code giving a kind of another module gets
  `room.kind_foreign`, as in a hook. Feature `room-kind-later` in `GET /v1/version`.
- **Fixed: giving a room its kind passed over the room's own protection.** An `update` that gave a
  protected room without a kind its kind (in a lifecycle hook) went through where only the room
  itself, not a room above it, was protected. It is now refused with `room.protected` (`art`
  `write`) like any other write there. An existing `upgrade` hook that gives such a room its kind
  without asking `room-protection` first now fails, and the module stays held in the tenant
  (`module.upgrade_pending`) until a later sync runs the hook through, after the protection is
  lifted or with a version whose hook passes over the room.
- **Behaviour change: placement rules and wholes no longer lift a protection.** Until now an object
  that lay in an unprotected room as well was written through the rights there, whatever put it
  there. Now only the object's own placements (created, placed or moved there) count: an object none
  of whose own placements lies outside a protected area, and that lies in one, is refused with
  `room.protected` for every writing art, also when a module's placement rule or its whole puts it
  into an unprotected room. Deleting a whole elsewhere is refused as before for a part lying inside
  by a placement of its own; a rule's placement outside no longer lets that delete through.
- **Behaviour change: a write-protected object is not placed elsewhere.** `place` and `move` of an
  object protected by the rule above into any other room, an unprotected one included, are refused
  with `room.protected` (`art` `place`), as are attaching a type, hiding or showing it again, a
  write lock through an attachable type and reporting a failed attempt without a lock; module code's
  `may()` answers `false` for them. Freezing, hiding or showing again a whole outside is refused
  when one of its parts is such an object and lies in the protected area by a placement of its own
  or of a rule, as deleting it already was (a part frozen already does not stop a freeze).
  Placement rules act as before.
- **Behaviour change: `params.room` of `room.protected` names the nearest protected room.** Where
  protected rooms lie inside each other, a refusal named the outermost one; it now names the nearest
  one on the path, the same room `protectedBy` of rooms and objects names.
- **Added: `protectedBy` on objects.** `GET /v1/objects/{id}`, `POST /v1/objects/batch` and the
  object module code reads with `get` name the protected room that keeps a write-protected object
  from being written, the same for every caller and the same room a refusal names in `params.room`;
  absent when the object is not write-protected. Feature `object-protected-by` in `GET /v1/version`.
- **Added: a lifecycle hook's `report` reaches the log and the sync report.** The last answer of an
  `activate` or `upgrade` hook (the one without `more`) may carry `report`, any JSON value that
  says what the hook did; reports of earlier sections are ignored. The kernel logs it at `info`
  (`lifecycle hook report`) and puts it into the tenant's sync report under `modules`, per module
  as `{"hook", "from", "to", "report"}`; an activation answers it as `hookReport`. A report above
  16 KiB serialized (`MAX_HOOK_REPORT`) is kept as `{"truncated": true, "bytes": n}` with a
  warning. Feature `hook-report` in `GET /v1/version`.
- **Fixed: `room.protected` through module code answered 400.** A write into a protected room that
  an operation of a module made, and that the module passed on, answered 400 instead of 403.
  It now keeps 403 like the same refusal of an order sent directly.
- **Fixed: a failed attempt reported without a lock under a protection answered 404.**
  `POST /v1/objects/{id}/fail` answered 404 `rights.denied` where only a protected room kept the
  caller from writing: for an object lying only in protected rooms, and for a caller whose `write`
  lies only inside a protected area. It now answers 403 `room.protected` naming the room (`art`
  `write`), like other writes there. A caller without `write` keeps 404 `rights.denied`, and under
  the caller's own lock the report goes through as before.
- **Fixed: `object.second_whole` stayed English.** Its hint differed from the hint table, so it was
  never translated, and it had no German description; both now follow `Accept-Language`.
- **Fixed: names of objects of a module without the caller's language.** A module that brings
  only English texts showed the type name (`ns:Type`) as `displayName` to a caller asking for
  another language. Names and descriptions of types now come in English then.
- **Behaviour change: a module's version comes from its package's module.json.** The installer took
  the version from the file name (`<module>-<version>.tar.gz`) and recorded `0.0.0` for a package
  named otherwise (`build.tar.gz`). The wrong version showed in `GET /v1/modules`,
  `GET /v1/operator/packages` and the install history, and decided whether a package counted as
  installed already. The version now comes from the package's `module.json` on every path
  (`i3cm-server module install` from a file or the registry, `POST /v1/operator/modules/install`,
  its dry run). Refused now: a package whose `module.json` declares no version
  (`install.no_version`); a file named `<module>-<version>.tar.gz` (the version starting with a
  digit and containing a dot) for another version than its `module.json`, or a registry entry naming
  another version than its package (`install.version_mismatch`); a registry entry naming another
  module than its package holds (`install.name_mismatch`). `i3cm-server module check` reports a
  missing version and a file name for another version the same way. An entry recorded as `0.0.0` is
  corrected by installing the same package again. `pack --version` now writes that version into
  `module.json` as well, with the warning `pack.version_differs` when `module.ts` declares another
  one. A package built by an earlier `pack` with a `--version` other than the one in `module.ts` is
  refused now: pack it again, or rename the file to the version its `module.json` declares.
- **Changed: the hint of `room.protected` speaks to people.** It no longer names a route and a
  parameter but says that reading still works, that the protection may come from a room above,
  and that someone who may protect that room can remove it in the room's details.
  `params.room` still names the protecting room.
- **Docs: upgrade hooks under a protection.** A hook passes over rooms someone else protected,
  notes them outside the protection and lets a schedule of the module do the rest after the
  protection is lifted, instead of failing and leaving the module held
  (`module.upgrade_pending`).

## 0.13.0-beta.6 (2026-12-31)

Pre-release of milestone 0.13, the sixth beta. The latest stable release stays 0.12.10. It adds
rooms protected against writing, personal tool tokens and a page to issue them, moving
assignments by a module's carrier, and parts that belong to at most one whole. Requests of
transactions that module code makes end with its deadline, an aborted order no longer reports
success, a registry entry without a signature no longer makes the whole registry unreadable (it
is refused only when installed), the registry token never goes over plain http, a deactivated
account takes no seat, and the online office is for persons only. Upgrade: a module's carrier
no longer gets a token, device or invitation, and tokens it holds are revoked at the first
start; see the upgrade note below.

- **A deactivated account takes no seat.** `seat` refuses it with `seat.holder_invalid`
  (`reason: deactivated`). A seat it already holds stays (seating it again changes nothing), and
  `adopt` keeps the members of the group it adopts, deactivated ones included.
- **A module's carrier can move assignments of the module's own profiles** (feature
  `assignment-move` in `GET /v1/version` and the image label). When a new version of a module
  renames or reorganizes its rooms, its code, acting as the module's carrier, may now create an
  assignment of one of the module's own profiles beyond the carrier's own rights, if the same
  order ends an assignment of the same profile for the same holder (one ended for one new, either
  order of the steps). Both rooms lie in the module's own rooms; the old room may also be a room
  an earlier version of the module declared (the tenant keeps it). Within them the new one may be
  broader, so the holder may hold the profile over more of the module's rooms, and blocks and
  minus rights at the old room do not reach the new one. The new mask is no wider than the old,
  neither has `profileRooms`, the new assignment keeps its holder and lives at the end of the
  order, and a group as holder gains no member in the same order (also not through a group below
  it). The carrier's own assignments, and those of groups it belongs to (directly or through
  groups), move only to the old room or below it: the carrier widens no right of its own. A move
  also works when a person calls the module operation that impersonates the carrier. Otherwise
  the order is refused with `grant.beyond_own` as before; a refused move names its `reason`
  (`partner`, `widening`, `ended`, `holder`, `room`, `groupMembers`). A new assignment within
  the carrier's own rights needs no partner. Only module code gets this: not a request made
  directly as the carrier's account, not persons, not explicit transactions. An assignment of an
  agent a person invited is not moved (`rights.denied`, `reason: delegated`, or
  `object.not_found` when the carrier cannot read it; the whole order is refused). The new assignment
  records the room of the ended one in the new attribute `movedFrom` of `base:Assignment`, which
  only the kernel sets (`base.managed`); `GET /v1/assignments` lists it. See
  [moving assignments](docs/developer/modules.md#moving-assignments).
- **An object is a part of at most one whole.** A `@partOf` reference that is a list of
  references is refused when a catalog or a module is loaded (`reference.part_of_list`; `typecat`
  refuses it too). Several single part references on one type, or inherited ones, stay allowed,
  but an order that leaves an object it linked to a whole with two or more live wholes, over any
  part references of any modules, is refused at its end with 409 `object.second_whole`
  (`params.id`, `references`, `count`; a dry run answers the same). `count` and `references`
  take in only the wholes the caller may read, and the object is named only when the caller may
  read it. The
  same whole over two part references is one whole; an explicit transaction is checked at its end
  with the links of all its requests. Only the end state of the order counts, so moving a part from one whole to another in
  one order passes, and a link to a deleted whole does not count. Existing data is not changed:
  objects that already have several wholes keep them, but any order that links one of them to a
  whole is refused while it keeps more than one, and so are a clone of such a part or of one of
  its wholes and a `create` with `sameWholeAs` such a part. A module update that adds `@partOf`
  to an existing reference can create such objects too. The server logs one warning per tenant at
  every start of `serve` or `dev` (counted in the background, by one instance at a time) with
  their number and up to five ids (`objects that are parts of more than one whole`); end the links
  to all but one whole of each to clear it. An installed module that declares a list of `@partOf` references is left out at the
  start with `reference.part_of_list`, like any module part the catalog check refuses, until a
  version without it is installed.
- **The online office is for persons only.** `POST /v1/objects/{id}/wopi-session` for an agent
  (one a person invited included), a drone or a module's carrier answers 403 `wopi.person_only`
  in either mode, before the object is looked at; such accounts read and write content through
  the API; a person's personal tool token or browser session opens it as before. A pass such an
  account holds from an earlier version is refused as unknown (401 `wopi.bad_token`) and ended
  whenever the server, or a command that opens the database, starts (info: `office sessions of
  accounts that are not persons ended at start`, `ended` = the count). A lock such a pass held
  stays until it runs out (at most 30 minutes), so content writes may answer 409 `lock.held`
  until then. Clients that opened office sessions with an agent's token switch to the content
  routes (`GET …/content`, upload tokens and tickets).
- **Requests of transactions module code makes end with its deadline too.** An `order` naming an
  explicit transaction, `begin-transaction`, `transaction-lock`, `transactions` and `fail` run in
  a database transaction of their own beside the order. Each statement in it may now take at most
  the time the code had left when that transaction began, as the order's own statements do since
  0.13.0-beta.5.1: a write that waits for a row lock is cancelled at the deadline (400
  `module.timeout`) instead of after the lock wait of 5 s, and a slow statement no longer runs on
  for minutes. An `order` cancelled this way aborts its transaction, as any other failed `order`
  does. The short reads before such a transaction are not bounded, nor is the kernel's own work:
  `end-transaction` (a lock it does not get still answers `order.retry`; the hooks it sets off in
  module code still end with the deadline of the code that ends it) and `rollback-transaction`,
  and the abort after a failed `order`, are not cut off by that deadline.
- **Fixed: an order whose database transaction was aborted could report success.** When a
  statement of an order failed in the database and module code caught the error and went on, the
  database had aborted the transaction, and the order's end answered success although nothing was
  saved (with a write, the end failed with an internal error instead). Such an order, and its dry
  run, now ends with 400 `order.aborted`, and further reads or writes in it answer
  `order.aborted` instead of an internal error. Let the failed call end the operation instead of
  catching it.
- **How long module code runs, in the log.** Each call of module code (operation, lifecycle hook,
  hook, view provider, call from other module code) writes one line `module call` with `module`,
  `version`, `kind`, `op`, `phase` and `on` (a hook's phase and event), `tenant`, `duration_ms` and
  `outcome` (`ok`, the returned error id, `trap`, `timeout` or `error`); never arguments or answers. At `info` from `I3CM_MODULE_CALL_LOG_MS` milliseconds
  on (default 1000, `0`: every call), otherwise at `debug`; a value that is no whole number stops
  the start.
- **The newest registry entry by SemVer.** `module install <name>` without a version took the
  newest entry by comparing version texts, so `0.9.0` won over `0.10.0`. Versions now compare as
  SemVer, and, as when a tenant installs from the catalog, a pre-release is never chosen without
  its version being named; nor is an entry whose version is no SemVer version. A module with only
  pre-releases stops with `registry.only_prereleases`, one without any SemVer version with
  `registry.bad_version`.
- **`I3CM_REGISTRY_TOKEN` never over plain http.** A registry, package or signature URL on
  `http://`, or a redirect to one, that would receive the token is refused with
  `registry.insecure` instead of sending the token unencrypted; loopback hosts (`localhost`,
  `127.0.0.1`, `::1`) stay allowed and are never reached through a proxy. Redirects are followed
  one by one, each getting the token only when its own host is meant to, so a chain of redirects
  no longer carries it to another host. Without the token, plain `http://` is fetched as before.
  The operator surface answers the new ids instead of `operator.install_failed`.
- **One broken registry entry no longer breaks the registry.** An entry without `signature` made
  the whole registry unreadable, so no module could be installed from it. Now such an entry is
  refused only when it is installed (`registry.no_signature`, 400), and an entry the server cannot
  read is left out with a warning in the log (`registry entry left out`); when it is the version
  named, or newer than the one that would be installed, the installation stops with
  `registry.unreadable_entry` instead of falling back to an older version.
- **Docs:** module code has no network access; it reaches the outside only through host functions.
- **Save conflicts are called conflicts.** The frame page and a case's name say "Conflicts" and
  "Conflict: <document>" (German "Konflikte", "Konflikt: <Dokument>"). `GET /v1/save-conflicts`
  answers each case's `reasonText` as well: the reason as a sentence in the caller's language, from
  the catalog's texts `base-SaveConflict-reason-<reason>`. Routes, types and error ids keep their names.
- **A page to issue a personal tool token.** A tool sends the person to
  `/_/tokens/new?purpose=personal-tool&label=…`; the UI image redirects it to the frame's page
  (`/#tokens/new?…`, relative, so it works behind a proxy). Nothing is issued on opening; after
  the person confirms, the token is shown once with its actual end.
- **Rooms protected against writing.** `POST /v1/rooms/{id}/protect` and `/unprotect` (the order
  operations `protect` and `unprotect` `{"room"}`, also for module code) protect a room and lift
  the protection; both are idempotent, write a line in the audit trail (`protect`, `unprotect`)
  and no version. Where a protected room lies on the path of a placement (the room itself or a room
  above it), that placement grants only `read`, `history` and `derive`; every other art is refused
  with `room.protected` (403, `params.room` the protecting room, `params.art`). It binds everyone
  but the kernel, the guardian role and modules' carriers included; an object that also lies in an
  unprotected room is written through the rights there. The protected room is not renamed, moved
  or deleted, nothing is placed into or taken out of the protected area, assignments and seats
  there stay as they are, freezing is refused, and a refused save of an online office there is kept
  as a save conflict with the reason `denied`. `GET /v1/rooms/{id}` answers `protected`, `protectedAt`,
  `protectedBy` and `_may.protect`. The root room is never protected (`room.root_fixed`, 400).
  Placement rules pass over objects whose move would cross a protection and place them after the
  lift (details in the API docs). Deleting an account still ends its assignments and seats in a
  protected area; deactivating one ends nothing. New tables `room_protect` and `rules_deferred`
  (neither in backups; the restore rebuilds the first). New feature `room-protect` in
  `GET /v1/version`.
  **Upgrade note for clients and modules:** there is a new art `protect` (on `base:Room`, checked
  at the room). `*` includes it, the guardian role holds it, and a module's carrier holds it on
  the module's own rooms, so an `upgrade` hook can lift a protection, write and set it again in one
  order. Profiles and pages may name `protect`; code that lists every art (`GET /v1/catalog`
  consumers, TypeScript `Art`) should expect it. Handle `room.protected` like `rights.denied` for
  the user, but show that the room is protected rather than that a right is missing.
- **Module code reads a room's protection.** WIT `i3cm:module@0.13.0` adds
  `room-protection(room)`: the same JSON as `GET /v1/rooms/{id}` (`protected`, `protectedAt`,
  `protectedBy`, `_may.protect`) for the handle's identity, read in the open order, so a
  `protect` or `unprotect` the run made earlier counts. It writes nothing, so read-only handles may
  call it. Both answer a caller who reads the room or holds `protect` at it (a module's carrier on
  the module's own rooms, whose room objects it does not read); a room the caller neither reads nor
  may protect is `room.unknown`. Components built against older worlds are unchanged. Feature
  `host-room-protection` in `GET /v1/version`.
  Upgrade: nothing to do; a component that imports `room-protection` needs this kernel (name the
  feature in `kernelFeatures`).
- **Personal tool tokens.** A person issues a token for a tool of their own with
  `POST /v1/tokens` `{"purpose": "personal-tool", "label": "…"}`: for themselves only, as a person
  only (`token.bad_purpose`, 400, otherwise), at most 90 days (`token.bad_ttl` above), labelled
  `personal tool` when no label is given. `GET /v1/tokens` shows it with
  `"purpose": "personal-tool"`, and every transaction written with it names it `personal tool` (or
  `personal tool: <label>`) in `txn.token_label`. It acts as the person (every route not refused
  works as with the person's other tokens) and revokes itself, but issues no token, device or
  invitation, opens no operator session and revokes no other token, device, invitation or invited
  agent: `token.tool_cannot_issue` (403). Inside a module operation such a request started,
  `issue-redeem-code` and `revoke-tokens` answer the same; `create-agent-account`,
  `activate-account` and `deactivate-account` stay allowed, and a schedule run on demand runs as
  the module, unlimited by the token. Revoking the token ends neither the upload tokens (they run
  out within the hour) nor the WOPI sessions (bound to the account) made with it. No other token
  takes a label, and no device a name, starting with `personal tool` (`token.bad_label`,
  `device.bad_name`). `base:Token` has the new attribute `purpose`. New feature
  `personal-tool-tokens` in `GET /v1/version`.
- **`GET /v1/tokens` marks the token of the request** with `"current": true` (every entry carries
  `current`).
- **A module's carrier never gets a token, device or invitation.** `POST /v1/tokens` for a carrier
  now answers `token.carrier_refused` with 403 (was `token.carrier_account`, 400); device
  invitations for it, the command line (`create-token`, `invite`) and every other way a token or
  invitation is made refuse it the same way. The sign-in refuses a carrier's token as an unknown
  token (`auth.invalid_token`), and tokens a carrier holds from before are revoked at every start
  (logged with their number) and by a restore. An upload token issued to an account before it
  became a carrier is refused at its next upload request, also reading or releasing a session
  (`upload.bad_token`, 401).

  Upgrade: integrations that used a token of a module's carrier stop working at the first start
  of this version (the tokens are revoked, the sign-in answers 401); move them to the module's
  operations. Clients that matched `token.carrier_account` (400) match `token.carrier_refused`
  (403) instead. `create-token --label` and `init-tenant --label` refuse labels starting with
  `personal tool`.

## 0.13.0-beta.5.2 (2026-12-30)

- **The kernel of 0.13.0-beta.5.1, published.** The tag v0.13.0-beta.5.1 was never released: its
  release run failed on two tests that depended on timing on slow build machines. Both tests are
  fixed (a test server now reads a whole request before it closes the connection; a test of a
  module update asks a server with the new catalog). Nothing in the kernel changed; the notes of
  0.13.0-beta.5.1 below apply to this release.
- **Rights beyond its own tree in a module preview are notes, not errors.** The module console
  and the operator UI show a right a module asks for outside its own tree as a yellow note
  instead of a red error; it never blocks an activation.
- **The online office's refused saves are called conflicts in the UI.** The page (still "Save
  conflicts" in the person menu) is headed "Conflicts" ("Konflikte"), one conflict "Conflict:"
  with the document's name. Its note says the changes did not reach the document, that Accept
  replaces the current content, and how to merge: download, work the changes in, discard. After
  a refused Accept the page keeps what was typed, and reads the conflict anew when the document
  or the conflict changed. A module's reason is shown in every language, the kernel's English
  text only in the English UI. Routes are unchanged.
- **Fixed: the fields for keeping a conflict as a new document, and the label of "Invite an
  agent", could not be filled in.** They are plain inputs with visible labels now.
- **The help mark at a seat is a letter in a circle drawn by CSS**: the symbol "ⓘ" is missing
  from many fonts. It has a larger area to click and stays on one line with the title's last word.

## 0.13.0-beta.5.1 (2026-12-29)

- **A database statement module code causes ends with the deadline of that code.** Before, the
  deadline (`module.timeout`, 10 s) stopped only the module's own code: a query or write it had
  started, a slow named filter or a wait for a row lock, ran on to its end, holding the database
  connection and the order's locks, sometimes for minutes. Now each statement of the order made
  while module code runs may take at most the time that code had left when it was called (never
  more than a `statement_timeout` the database or role sets), and one past it ends the order with
  400 `module.timeout`. The bound is per statement: a host call that runs many statements can
  still end somewhat after the deadline. The kernel's own work outside module code (applying a
  transaction, migrations, the module sync) and orders module code starts in an explicit
  transaction of its own are not bounded yet. Module code that ran expensive queries close to the
  deadline may now see `module.timeout` where it used to finish late.

- **`_may.mkdir` of a folder says what `POST /v1/folders/{id}/children` without a type does.** It
  checks the create of the sub-folder's type (the folder type's `children`, else the folder's own
  type) in the rooms the route would place it in, no longer only of `base:Folder`. A caller with
  the right on a folder type alone now sees `mkdir: true` on its folders; a writer of plain
  folders sees `false` on a folder of a folder type, where the route refuses. An abstract child
  type or one of an inactive module gives `false`.
- **`may(room, "create@<type>")` honours a block on a part the new object needs**, as the order
  does: a block on `base:Folder` refuses `create@<folder type>` even with a create right on the
  folder type.

## 0.13.0-beta.5 (2026-12-29)

Pre-release of milestone 0.13, the fifth beta. The latest stable release stays 0.12.10. It adds
folders, room kinds and seats, groups that become seats (`adopt`), late folder types for existing
types, a dry run of an installation, `link` with `replace: true`, and the module query filter
`room`. Three checks are stricter: an end with a maximum is checked at each link, not only at the
end of the order; rooms, groups, memberships, assignments and other kernel objects with delete
rules of their own are no parts over a module's reference (`partOf.kernel_object`); and a part
deleted with its whole runs the `delete` hooks of its modules. Placement rules may step over
attached types and pass over objects in a person's own room; module timeouts and traps are
logged. An `unlink` by `end` naming a `target` the caller cannot read now answers 404
`reference.not_found` whether a link exists or not. For an upgrade from 0.13.0-beta.4.1 read
the upgrade notes below: rooms keep their name in `base:Structure`, link
hooks also fire for the links the kernel makes for `sameWholeAs` and clones, and several
refusals over objects the caller cannot read are now generic errors that name no ids.

- **Folders.** The new abstract kernel type `base:Structure` holds the `name` of rooms and of the
  new `base:Folder`. A folder files objects that lie elsewhere (`items`, `@weak`: a folder
  protects nothing; an object is filed once), forms trees over `parent` and belongs to an object
  over `of`; neither forms a cycle (`folder.cycle`). A structure with `base:Room` and
  `base:Folder` is coincident: created as one, its parent folder follows its room. Modules declare
  folder types in `module.ts` (`folderTypes`: compartments, accepted types, the type of
  sub-folders `children`); attaching a folder type creates its compartments, which lie and move
  only with their folder. New routes under `/v1/folders` list, read, file, take out, create,
  rename and delete folders; they need read on the folder part. A right on a module's folder type
  covers the `base:Folder` part of its folders and their name, also in `may(room,
  "create@<folder type>")`, and a right or block on folders does not reach rooms. Feature `folders`; see [Folders](docs/developer/api.md#folders). New error ids:
  `folder.cycle`, `folder.two_wholes`, `folder.coincident_parent`, `folder.coincident_items`,
  `folder.coincident`, `folder.coincident_fixed`, `folder.compartment_fixed`,
  `folder.type_not_accepted`, `folder.attach_room`, `folder.item_unknown`, `folder.bad_cursor`,
  `folder.not_a_folder_type`, `folderTypes.bad_definition`, `rights.structure_type`; warning
  `rights.folder_broad`.
- **Room kinds and seats.** Modules declare room kinds in `module.ts` (`roomKinds`): a room
  given a kind at its creation (`base:Room.kind`, fixed afterwards) serves an object of the module
  and has the kind's seats. A seat is a group of the kernel at the room with an assignment of each
  of the seat's profiles; the order operations `seat` and `unseat` (also `POST`/`DELETE
  /v1/rooms/{id}/seats/{seat}/holders`) make and end memberships in it. `fill: "grant"` seats are
  filled by whoever may grant memberships and the seat's profiles there, `fill: "operation"`
  seats only by the module's code as its carrier; `single` seats take one account. A holder
  leaves any seat on its own. Seat groups, their memberships and assignments are the kernel's,
  and group names starting with `seat:` are reserved. References marked `@seat` are derived from
  the holders by the kernel; the `seat` hook runs after each change of seating. New routes `GET
  /v1/rooms/{id}/seats`, `GET /v1/me/seats`, `GET /v1/carriers/{id}/seats`; WIT 0.13.0 gains
  `seat-holders`, `seats-of` and `may-caller`; operations may be marked `kernelOnly`. Features
  `room-kinds` and `seats`; see [Room kinds and
  seats](docs/developer/types.md#room-kinds-and-seats). New error ids `roomKinds.bad_definition`,
  `room.kind_unknown`, `room.kind_foreign`, `room.kind_retired`, `room.kind_needs_folder`,
  `room.kind_fixed`, `seat.unknown`, `seat.operation_only`, `seat.single_taken`,
  `seat.holder_invalid`, `seat.not_holder`, `seat.kernel_only`, `seat.retired`,
  `seat.foreign_profile`, `seat.profile_fixed_room`, `seat.bad_derived`, `group.name_reserved`,
  `attribute.derived`, `operation.kernel_only`; warning `seat.profile_broad`.
- **A whole spreads its rooms to every level of parts.** Placing a whole no longer stopped
  silently after 10,000 visited objects.
- **Module timeouts and traps are logged.** An operation, hook or view provider that runs out of
  time (`module.timeout`) or traps (`module.trap`) now writes a warning with the module, the
  operation or hook and the trap to the kernel log; before, only the caller saw the error.
- **A dry run of an installation.** `POST /v1/installs?dry_run=true` and `POST
  /v1/operator/modules/install?dry_run=true` (also a bare `?dry_run`) make every check the
  installation makes and keep nothing: no install, no package file, no catalog change, no tenant
  data. The answer is the installation's answer with `"dry_run": true` and `tenants`, per tenant
  `{"tenant", "name", "report"}` with a report `{"changes", "withdraws", "warnings"}`. The tenant
  route reports its own tenant (the activation of a package on the instance, computed and rolled
  back); the operator route adds `module` and `version` and reports every tenant in which the
  module is active under the new catalog, with the module's sync as the next start would run it,
  in a transaction per tenant that is rolled back. A dry run runs no module code (no lifecycle
  hooks). Refusals are the same as without dry run; another value than `true` or `false` is 400
  `install.bad_dry_run`. The sync reports withdrawals as entries: `profiles.retired` (a profile
  the module no longer defines) and `block_removed` (a block the profile's new version lacks); a
  module sync and the tenants of a sync job (`GET /v1/operator/modules/sync/{job}`) carry them
  in `withdraws` and the whole as `report`. The operator's dry run takes the tables' locks while
  each tenant's check runs, as an installation does; a server started without a store for it
  answers 400 `install.dry_run_unsupported`. Feature `install-dry-run`.
- **An end with a maximum is checked at the link.** A link that would give an end more links than
  its maximum is refused at once with `integrity.violated` (`cardinality.violated`), not only at
  the end of the order. Before, an order could link a second target to an end of at most one,
  let a hook check the first and act on the second, and end the first link again before the
  order ended. This applies alike to orders of clients and SDKs and to orders of module code
  (also from hooks).
- **Parts deleted with their whole run their module's delete hooks.** Deleting an object deleted
  its parts with it, and only the hooks of the object named ran. An account that may create a
  type of module A could attach it to an object of module B, link that object as a part of a
  throwaway whole and delete the whole: B's delete guard never ran. Now a part deleted with its
  whole runs the `delete` hooks (`before`, `after`, `commit`) of every module whose type it
  carries (`id` the part, `deletedWith` the object deleted), unless it hangs at its whole over
  part references of that module only: a module guards links over its own part references with
  its link hooks, so a cascade within its own whole-part structure runs no hooks for the parts
  and reads no types of them. The kernel's references (`base:Folder.of`, `base:Folder.parent`)
  and other modules' references count as foreign, also when the object deleted carries a type of
  the module, so attaching a type of B to the throwaway whole does not get past B's guard either.
  Transaction hooks see such parts as deleted. A `before` hook refusing refuses the delete; for a
  part the caller cannot read a refusal of its hooks (also of a transaction hook over it) is the
  generic 409 `delete.part_refused` (a refusal asking to repeat the request stays one, without
  parameters). The parts are read only when an active module has a `delete` hook or a
  transaction hook on deletes; a part linked by another order while the hooks ran, or whose
  hooks would be others now (a type attached, a link over another reference), refuses the delete
  with 409 `delete.parts_changed`. Kernel objects with delete rules of their own (rooms, groups,
  memberships, assignments, save conflicts, compartments, objects the module sync manages) are
  no longer linked as parts over a module's reference (409 `partOf.kernel_object`); a delete
  refuses a group, membership or assignment among its parts, and an account among its parts is
  held to the rules of deleting it by name.
- **The kernel's links of a new object fire link hooks.** The links a `create` with `sameWholeAs`
  makes to the wholes of the model object, and those a clone makes (to its wholes, the links it
  takes over, the links between its objects), fire the `before`, `after` and `commit` link hooks
  and count for transaction hooks, like an explicit `link`. Before, they fired none, so a module
  that guards the parts of its wholes with a link hook (say, no attachment added to a received
  mail) could be bypassed. Modules guarding wholes with link hooks are now also asked for
  `sameWholeAs` and clones; a `before` hook refusing such a link refuses the order. In phase
  `before` one end does not exist yet: the new hook parameter `new` says which (`"id"` or
  `"other"`; for a clone's links held by an object of the clone made earlier it is `other`). A
  refusal never names a whole taken from the model object or the clone's source, nor does a
  failure of module code or a transaction hook in that order (also at the end of an explicit
  transaction). When the caller cannot read that whole, a link hook's refusal (also one through a
  failing `call` or `order` of the hook) is answered with the generic 409 `create.link_refused`
  or `clone.link_refused`, without anything of the hook's error.
- **`link` with `replace: true`.** Since an end with a maximum is checked at the link, a part
  whose only room comes from its single whole (a sub-folder under `base:Folder.parent`, a module
  part with no room of its own) could not move to another whole at all: the plain link was
  refused with `cardinality.violated`, and ending the old link first with `object.last_room`.
  The order operation `link` (and `POST /v1/references`) now takes `"replace": true`: at each
  full end the links counted there end as an explicit `unlink` would end them (rights, frozen
  objects, versions, `unlinked`, unlink hooks of both ends in every phase), and the new link is
  made in the same step; the rooms of parts follow the new whole before the last-room check runs.
  Where no end is full it is a plain link; `base:Room.parent` ignores it, kernel-managed
  references refuse it as before. Links watched by module code are laid out before the hooks run;
  if they changed when the link runs, it is refused with 409 `link.replace_changed`. The rights
  of ending them are checked before the hooks. A link to end at an other end the caller cannot
  read is refused with the generic 409 `link.replace_refused`, and a hook refusing over such an
  end the same way; an `unlink` by `end` refuses a link at an unreadable other end with the
  generic 409 `unlink.refused` (an `unlink` by `end` named that end before, as
  `object.not_found`). The Rust
  client has `Order::link_replace`. Feature `link-replace`.
- **Placement rules over attached types.** The second step of a placement target (`end.end2`)
  may name a data end on `base:Room` of a type of the rule's module that is attached to the object
  the first end reaches (joined to its type by `@requires`, `@requiresAll`, `@imprintsOn` or
  `@brings`, or a subtype of it; any type of the module when the first end reaches `AnyObject`),
  e.g. `assignees.taskRoom` with `taskRoom` on a tray type attached to accounts and groups. Such a
  rule was refused with `placement.bad_target` ("unknown end") by the server and by typecat.
  Several such types with an end of that name are refused with reason `path.ambiguous`. At run
  time only reached objects carrying that type count; when objects are reached but none carries
  the type of `end2`, the rule counts as not holding (its placements go back, the last one to the
  fallback room) instead of failing the order with `placement.no_target`.
- **Placement rules at the personal boundary.** A `place` or `reparent` rule passes over an
  object lying in a person's own room (settings): it does not place or move it, the object stays
  private, and the order goes on, also in the rules run of a module update. Before, such an order
  failed with `placement.denied` (`art` `read`) when the carrier could not read the object.
  Explicit `place` and `move` by the caller still answer `room.park_boundary`.
- **Groups become seats (`adopt`).** The new order operation `{"op": "adopt", "room", "seat",
  "group"}` turns an existing group lying in a room with a kind into the seat group of `seat`, for
  the step from groups to seats in existing tenants. Only module code of the kind's module as its
  carrier adopts (`seat.operation_only` otherwise), with the rights of seating. The group's live
  assignments must be exactly the seat's profiles at the room (`seat.adopt_mismatch`, `reason`
  `assignments` with `missing` and `extra`; also `room`, `member`, `single`, `group`), and the seat
  must have no seat group there yet (`seat.adopt_exists`); every member passes the checks of `seat`.
  The kernel renames the group `seat:<room>:<seat>`, marks it, and writes the seat's origin on its
  assignments; members keep exactly their rights, the `seat` hook runs per member with `add`, and
  derived references are written. The Rust client has `Order::adopt`. Feature `seat-adopt`. Every
  member must be visible to the caller (as a holder of `seat`; its own account and groups need no
  read right), otherwise one `seat.adopt_mismatch` with `reason` `members` that names no member and
  no count; an extra assignment at a room the caller cannot read is not listed in `extra`, `hidden:
  true` says there is one. The group is locked before its assignments and members are read: a link
  to it (an assignment, a membership in it or of it) that an adoption waited for is seen, and one
  that waited for an adoption is refused as one to a seat group. A group a module's sync keeps is
  not adopted (`base.managed`).
- **`unlink` by end with a target the caller cannot read.** An `unlink` by `end` naming a `target`
  the caller cannot read answers 404 `reference.not_found` whether a link to it exists or not, takes
  no lock on the target, runs no link hook and changes nothing. Before, with no link it answered
  `reference.not_found`, but with a link it answered 404 `object.not_found` naming the target where
  ending the link needed write on it, and ended the link where the target's end is a lookup end
  (which needs nothing of it): the answer told whether such a link exists. The generic 409
  `unlink.refused` is for links the kernel finds at an end where no `target` was named, when ending
  one is refused at an other end the caller cannot read. An `unlink` by link id refused at an end
  the caller cannot read answered `object.not_found` naming that end; it now answers as for an
  unknown link id (`reference.not_found` with the link `id`). The caller's own account and groups
  need no read right as the `target`, as for `link`: a caller that cannot read its own account
  object still takes it off by end.
- **A type becomes a folder type in an update.** A new version of a module may declare `extends
  base:Folder` for a type that has objects (the one change of supertypes an install accepts for such
  a type; a type whose objects are rooms is refused with `folder.attach_room`, any other change
  stays `install.supertype_changed`). Its `folderTypes` entry names where the type kept its items
  and its name before: `itemsFrom` (existing) and the new `nameFrom`. Before the module's own sync
  in a tenant, the kernel gives every object of the type, frozen and deleted ones included, the
  parts `base:Folder` and `base:Structure` with the same id, moves the old links into
  `base:Folder.items` (`@weak`, unlike the old reference) and the old value into
  `base:Structure.name`, and ends or empties the old values in the same step; in pages of 500
  objects, each a transaction of its own, taken up again by the next sync if one fails. Each object
  moved gets a version of the kernel's own, with the new kind `migration` in its version list; a
  frozen object keeps its content as it was. The sync report and the dry run of an install name the
  move as a change `types.supertype_added` (`changeEntries` of the sync). Feature
  `folder-supertype`. Whether the move is due goes by the data (objects of the type without the
  folder part, or with an old name or old links left), not by the version the tenant recorded, so a
  package built again under the same version moves too. An object that is a folder already through
  another type gets the old items added to the ones it files (each object once) and the old name
  only where it has none. An open explicit transaction with rows the move would miss or take half
  (an object of the type it created, a pending link or unlink in the old items table, a write to an
  object the move takes) fails the module's sync with the new `folder.move_blocked` (`module`,
  `type`); the next sync, after the transaction ended, moves; a folder it creates with its folder
  part pending holds nothing back. The install refuses the change while any object of the type is a
  room (`folder.attach_room`), coincident ones included. In the sync, which also covers objects made
  after that check, a coincident room is merged like any other folder and a room without the folder
  part fails the module's sync with `folder.attach_room`. An activation moves under the tenant's
  sync lock, after checking that the instance is not superseded (`module.stale`) and the module
  still inactive.
- **`query` by room.** `query` of module code takes the filter key `room`: only objects placed in
  that room, paged and filtered like any query, read from the room's placements without the rest
  of its content (`query("base:Assignment", {"room": r, "references": true})`: the assignments at
  room `r` with holder, profile and origin). A room the caller cannot read, or an unknown one,
  finds nothing; a `room` that is no id is `query.bad_filter`. An attribute named `room` is
  compared only under `equals`. Feature `query-room`.
- **A room end of a deleted object no longer holds its room.** Deleting a room that a placement
  rule's room end pointed at was the module carrier's alone (`placement.end_reserved`), also after
  the object holding that end was deleted. Now only links of live objects count.

Upgrade notes:

- The `name` of rooms moves from the table of `base:Room` to that of `base:Structure`; the kernel
  copies it once at the first start. Writing and reading `base:Room.name` through the API stays as
  it was; an object view shows the name in the part `base:Structure`. Profiles must not name
  `base:Structure` (the module is refused at load). The search index finds room names under
  `base:Structure` after the first start; a restore of a backup of an earlier version moves the
  names of rooms there as well.
- An end with a maximum is checked at the link. To replace a link, end the old one first, or link
  with `"replace": true`; an order that links the new one first is now refused, in module code as
  well.
- A room, save conflict, group, membership, assignment, object the module sync manages or folder
  compartment is refused as a part over a module's reference (409 `partOf.kernel_object`). A
  delete of a whole whose parts include a group, membership or assignment is refused the same
  way; end those links first. An account among the parts is held to the rules of deleting it by
  name (409 `deployment.active` for an approved or running deployment, `partOf.kernel_object` for
  a host's account).
- A module whose objects may be parts of other modules' wholes, or of kernel folders, now gets
  `delete` hooks for them when the whole is deleted; check `deletedWith` if the hook should act
  differently.
- Link hooks now also fire for the links the kernel makes for `sameWholeAs` and clones. In phase
  `before` one end of such a link does not exist yet: check the parameter `new` and read only the
  end that exists. `op` of such a hook is the `create` (for a clone, as create hooks of a clone
  see it), not a `link`; in `after` and `commit` there is no `new`.
- Clients show these as a refusal without detail and do not retry: `create.link_refused`,
  `clone.link_refused`, `delete.part_refused`, `link.replace_refused`, `unlink.refused`. 409
  `delete.parts_changed` and `link.replace_changed` are safe to send again unchanged.
- `unlink` by `end` with a `target` the caller cannot read answers 404 `reference.not_found`
  whether a link exists or not (before, with a link, it ended it at a lookup end or answered
  `object.not_found`), and an `unlink` by link id refused at an end the caller cannot read answers
  as for an unknown link id.
- Module code: the `query` filter key `room` now means "placed in that room". A filter that
  compared an attribute named `room` in the short form `{"room": …}` must use `{"equals":
  {"room": …}}`.
- An `update` that names no value (`"types": {}`, empty types) writes no version, of the object
  or of its wholes, and changes nothing; before, it gave the object a new version.
- Group names starting with `seat:` are reserved: a `create`, `update` or `attach` that gives a
  group such a name is refused with `group.name_reserved`, and writing `base:Group.seat` with
  `seat.kernel_only`. An existing group with such a name keeps it and stays an ordinary group
  (only the kernel's mark makes a seat group); an update that names its `name` must give one
  without the prefix.
- A `place` or `reparent` rule now passes over an object in a person's own room; before, the
  order failed with `placement.denied` (`art` `read`) when the carrier could not read the object.
  A module that relied on that refusal no longer gets it.
- Version lists (`GET /v1/objects/{id}/versions`) may name the new kind `migration`; clients with
  a closed list of kinds must accept it.

## 0.13.0-beta.4.1 (2026-12-29)

Pre-release of milestone 0.13: 0.13.0-beta.4 with cheaper reads of module code, a cheaper
`detach`, the new `get-with` and a time limit for the end of a transaction that counts module
code only. The latest stable release stays 0.12.10. Read the entries below for what changes for
module code, and the upgrade note on the end of a transaction.

- **Module code reads cheaply within an order.** `get`, `ends` and `query` of module code read
  every object they touched on their own, several statements each (types, placements, object row,
  attributes, texts), and every target of a reference was read as a whole object to check that
  the handle may read it; hooks that read a plan of a few dozen objects sent tens of thousands of
  statements per order and ran into the 10 s timeout. Now the targets of a page of `query`, of
  `ends` and of the references of `get` are read in a few statements for all of them, and the
  first page of all reference ends of an object in one statement. One frame of module code keeps
  the raw rows it read until it calls a host function other than `get`, `get-with`, `ends`,
  `query`, `blockers` or `me` (each other may write) or ends; the rights of the handle are checked
  on every read as before, against the kept placements and hidden state. A second `blockers` on
  the same handle with the same ids, with only `get`, `get-with`, `ends`, `query` or `me` in
  between, answers from the first. Bound filters of module hooks are asked only for objects that
  have their type or a subtype of it, and the wholes the transaction hooks of an order need are
  read in one statement per level. Measured
  (debug build, `tests/hook_cost.rs`): removing a step 60 dependencies need (two `blockers`, one
  order, 60 after-delete hooks that read) 16,878 statements and `module.timeout` after 10 s →
  6,921 statements in 8.9 s; cloning a step with 20 dependencies (21 after-create hooks that read)
  7,659 → 2,242 statements (4.2 s → 1.8 s); the 40th dependency of a plan whose link hook reads
  the whole plan 2,628 → 286 statements, growing by 2.9 instead of 56.8 statements per existing
  dependency.
  Upgrade: nothing to do. Reads are no snapshot: within one frame, until the next other host
  call, a repeated `get`, `get-with` or `query` may answer an object's attributes, types,
  placements and texts as first read, while its `references`, `ends` and the objects a `query`
  finds are read anew. Another order's commit in between can therefore show in one and not the
  other. Rely on neither; call any other host function to read everything anew.
- **Detaching a type no longer walks the object's neighbours.** A `detach` checked every object
  linked to the object (all 10,000 parts of a whole, for a working type of the whole) as if it had
  been written: end-state checks, unique values, bound filters, and the parts were listed in the
  order's `_written`. A detach makes and ends no link; now only the neighbours over a reference
  whose end at the object needs a type it loses are checked with it (the order is refused with
  `reference.type_lost` for those anyway). Detaching a type without references from a whole with
  2,000 parts, with an after-detach and a transaction hook (debug build): 8,230 → 167 statements
  (4.3 s → 0.15 s); it no longer grows with the number of parts.
  Upgrade: nothing to do. `_written.updated` of a detach no longer names the neighbours of the
  object (they never got a version); clients that reloaded them after a detach no longer do.
- **`get-with`: `get` with a choice of reference ends.** WIT `i3cm:module@0.13.0` adds
  `get-with(id, options)`: `{"ends": ["<end>", …]}` reports only those ends in `references`, an
  empty list none; without `ends` it answers as `get`; malformed options are
  `module.bad_get_options`. Feature `get-with` in `GET /v1/version`.
  Upgrade: nothing to do; a component that imports `get-with` needs this kernel (name the feature
  in `kernelFeatures`).
- **The end of an explicit transaction counts the time of module code only.** The 5 min for all
  hooks of an end (`END_TIMEOUT`) used to run from the start of the end, so the kernel's own work
  (applying 10,000 objects, filter memberships, settling, placement rules) used them up and the
  last hook was cut off with `module.timeout`. Now only the time hooks run counts against it (each
  hook still has 10 s from its start). The kernel's own work is held against the transaction's
  deadline, checked after each step (a running step is not interrupted): past it the end stops,
  the transaction is aborted as `expired` (`tx.expired` with `phase`, `kernelMs`, `elapsedMs`) and
  an error is logged with the transaction, the tenant, the phase and the times. The transaction
  no longer stays `ending` past its deadline while the kernel works.
  Upgrade: an end whose kernel work passes the transaction's deadline used to commit and is now
  aborted as `expired`, its work lost. End large transactions well before their deadline or open
  them with a longer `ttl`.
- **Docs: transaction hooks read deleted objects.** modules.md said that an object deleted in the
  order cannot be read by a transaction hook any more. For a module that names `minKernel`
  0.13.0-beta.2 or later it can, as in `delete` hooks: `get` answers its state before the order,
  marked `"deleted": true`, also at the end of an explicit transaction whose earlier request
  deleted it; tests now cover both cases.
  Upgrade: nothing to do.

## 0.13.0-beta.4 (2026-12-28)

Pre-release of milestone 0.13, the fourth beta. The latest stable release stays 0.12.10.
0.13.0-beta.4 is 0.13.0-beta.3 with the changes below; for an upgrade from 0.13.0-beta.3 only the
upgrade notes below apply, from earlier versions also those of the releases since. The kernel adds
its new columns and types at start. Clients that read a hook refusal from the online office's save
see 500 now, and deleting an account with open save conflicts needs a confirmation; read that entry
before the upgrade.

- **An end runs on when its client goes.** `POST /v1/transactions/{id}/end` used to stop with
  the client's connection: a client that stopped waiting for a long end (thousands of objects)
  left the transaction `ending` until its deadline, holding its locks, and then `aborted` with
  cause `expired`, without a word in the log. The end now runs to its outcome whether or not the
  client waits: `committed`, `aborted`, or `open` again when it ran into a lock (`order.retry`;
  repeat the end). The client reads it with `GET /v1/transactions/{id}`.
  Upgrade: nothing to do.
- **Orders no longer slow down with the number of part references.** Since 0.13.0-beta.1 every
  object an order wrote or deleted read each `@partOf` table of the catalog on its own, several
  times; with many module types a module order of a few dozen objects sent about 20,000
  statements and took several seconds, and deleting a whole with 70 parts ran into the 10 s
  timeout of module code. The parts and wholes of an object are now read in one statement over
  all part tables, a delete reads its whole tree once (one statement per level), objects the order
  created and gave no parts skip the lookup, the neighbours of what a delete locks are read
  together, and the end-state checks read the states and types of all objects at once. Measured
  with a catalog of 19 part references (debug build): a project order of 42 objects 3,725 → 1,397
  statements (1.5 s → 0.54 s), a clone with 7 parts 1,158 → 459, the delete of a whole with 70
  parts 18,169 → 1,540 statements (7.7 s → 1.2 s). The count no longer grows with the number of
  part tables or the size of the tenant; a new test holds that. Behaviour is unchanged, except that
  a delete refused because it would leave a frozen whole behind may name another of several frozen
  wholes.
  Upgrade: nothing to do.
- **`blockers` in explicit transactions.** `blockers` in module code asks against the state of
  the transaction when the open order is a request of one (its earlier requests and the open
  order's own links count), and against the end state in a transaction hook; before, a transaction
  hook got `blockers.unavailable` (the transaction's own locks counted as someone else's). The
  answer names what the end of the transaction will refuse with `object.referenced`; a delete
  request inside the transaction still passes, and the reference check stays at the end.
  Upgrade: nothing to do; module code that handled `blockers.unavailable` in a transaction hook
  may drop that.
- **A save the kernel refuses becomes a save conflict.** When an online office's regular save
  (not an autosave; an exit save counts as regular) of an edit session is refused (the document
  is gone or unreadable, the right to write is gone, it was frozen, the lock was lost, the office
  saw an outdated state, or a content hook or another check of the save's order refused), the kernel keeps the bytes as a read-only document of the new kernel
  types `base:SavedDocument` and `base:SaveConflict` in the person's own room (made for it if
  needed). The office gets the answer it knows plus `X-I3cm-Save-Conflict: <id>`; a hook refusal
  now answers 500 with `X-WOPI-ServerError` instead of the hook's status. A pass that expired at
  most a day ago still has its save kept (answer unchanged: 401 `wopi.session_expired`). One
  session makes one case, a later refused save of it a new version; when the user overwrites in
  the office with exactly the case's bytes, the case ends. Up to 100 open cases and 2 GiB per
  person. New routes: `GET /v1/save-conflicts` (the caller's open cases, newest first, paged)
  and `POST /v1/save-conflicts/{id}/accept` (`expectVersion` required), `…/keep` (`room`,
  `types`, `name`) and `…/discard`; a frame page "Save conflicts" lists them. Only the kernel
  creates or changes the two types (`saveconflict.kernel_only`); the person reads a case and its
  versions but cannot write or delete it (`saveconflict.use_discard`). Deleting an account with
  open cases answers 409 `account.open_save_conflicts` unless confirmed: an order takes
  `"confirm": ["save-conflicts"]`, `DELETE /v1/objects/{id}` the header
  `I3cm-Confirm: save-conflicts`; only a caller who may delete the account is told about the
  cases. `accept` and `keep` take `I3cm-Lock`. No module code runs on the two types: the module
  check refuses a hook or filter hook on them (`hook.save_conflict`) and a type imprinted on
  them (`type.imprints_on_save_conflict`). This is the first of two steps; the feature is not
  listed in `features` yet.
  Upgrade: the database gains columns on `wopi_session` (`id`, `version_at_open`, `name`,
  `filename`, `media_type`) and `wopi_buffer` (`session`), added at start; passes issued before
  have no recorded version or name. The catalog gains the two kernel types (their tables and a
  unique index on `saveKey`) and `base:self` reads them in the person's own room. Clients that
  read a hook refusal from the office's PutFile status see 500 now. Clients and module code that
  delete accounts handle 409 `account.open_save_conflicts` (repeat with the confirmation). For every
  save a lost lock is now answered before an outdated state: a save with both gets 409 with
  `X-WOPI-Lock`, not 1010.

## 0.13.0-beta.3 (2026-12-26)

Pre-release of milestone 0.13, the third beta: the interfaces of 0.13 should now change only where
a fix needs it. The latest stable release stays 0.12.10. 0.13.0-beta.3 is 0.13.0-beta.2 with the
changes below; for an upgrade from 0.13.0-beta.2 only the upgrade notes below apply, from earlier
versions also those of the releases since. Moving, placing and removing now need the room right on
one original type of the object; read that entry before the upgrade. Module code that reads an
object its order deleted needs `minKernel` 0.13.0-beta.2 or later. Locks by filter and the events
of a filter changed some status codes, and module code acting for an invited agent gets
`grant.reserved` where it got `rights.denied`.

- **Moving an object needs the right on one original type, as deleting it does.** `place`,
  `remove` and `move`, attaching an existing object as a part, and placement rules now ask the
  right in the room by the transition rule that already decides deleting and freezing a whole:
  `place` (`remove`) on `*` or on one type the object has carried since its creation and that the
  caller (for a rule: the module's carrier) may read. Types attached later, facets and failure
  types never count and go along without a right of their own, as do the parts. Before, the right
  was needed on every explicit type, so a type another module attached later (a task on an
  accounting draft) made a placement rule fail with `placement.denied`. Attaching a type gives
  nobody the right to move the object. A refusal (`rights.denied`) names in `params.type` only a
  type the caller reads, else `*`. Blocks on any type, park rooms, managed objects and locks
  count as before. Three things follow. An object created with several types moves by the right
  on one of them; before, it needed the right on each. A placement rule that takes an object out
  of a room (`leave`) is stopped by a block on `remove` on any type of the object, implied ones
  and supertypes included, as the operation `remove` is; before, only blocks on the explicit
  types counted there, unless the object carried a facet marked `@movesWithHost`. And
  `may(id, "remove")` in module code answers by the same rule: `remove` in one of the object's
  rooms on `*` or on one original type the identity reads. It no longer asks `remove` on each
  explicit type of the object and of its parts; a block on the object or one of its parts still
  gives `false`. The section "Deleting a whole" of the API reference is now "Deleting, freezing
  and moving a whole".
  Upgrade: no migration; check profiles and module code. A profile that gives `place` or
  `remove` only on a type attached later or on a facet moves no objects by it any more: give the
  right on an original type or on `*`. Whoever holds the right on one of several original types
  now moves the object; where the missing right on another type was meant to prevent that, add a
  block on that type. A module that relied on its own type stopping a move holds a lock on the
  object instead. Module code that asks `may(id, "remove")` gets `true` without rights on the
  other types and on the parts, and `false` where the only right is on a later type or a facet.
  Links to the old anchor `#deleting-a-whole` lead to the top of the page.

- **`@movesWithHost` has no effect any more.** Moving needs the right on `*` or on one original
  type, and every other type, facets included, goes along, so the mark has nothing left to do.
  typecat and the kernel still accept it (only on a facet, as before), so catalogs that carry it
  keep loading; `typecat check` warns `movesWithHost.no_effect`. Decision record 0046 is
  superseded.
  Upgrade: nothing to do; the mark can stay, or be removed at the next change of the module.

- **Blocks on `remove` and `place` stop moving an object created in the same order.** `remove`
  (and the leaving half of `move`) of an object the order created skipped every check in the room
  it leaves, blocks included; so did moving a room of the same order out of its parent. Hanging
  such a room under a new parent took `create` there for `place` even where a block on `place`
  covered rooms, and a new object attached as a part followed its whole into the whole's rooms
  past a block on `place` on its type. These still need no `remove` or `place` right, as
  documented, but a block on `remove` in the room left or on `place` in the room entered, on any
  type of the object, implied ones and supertypes included, now refuses them with 404
  `rights.denied`, as for any other object. A placement rule's `leave` already stopped at such a
  block and behaves as before. As for any object, the block is checked on the object that is
  placed, taken out or attached, not on the parts that follow it: a new part linked to a new
  whole follows the whole into a room it is placed in later, whatever blocks `place` on the
  part's type there.
  Upgrade: no migration; an order that creates an object or a room and takes it out of a room
  where a block on `remove` covers one of its types, or into one where a block on `place` does,
  now fails; create it in the rooms it should stay in.

- **Only modules that name `minKernel` 0.13.0-beta.2 or later read an object their order
  deleted.** Since 0.13.0-beta.2, module code's `get` answered an object the open order deleted
  with `"deleted": true`, and `ends` listed its links, where `object.not_found` came before. That
  broke modules written for that answer, such as a `commit` hook that took `object.not_found` as
  "gone". The new answer now goes only to modules that name `minKernel` 0.13.0-beta.2 or later
  (compared as SemVer, pre-releases included); others get `object.not_found` as before, in `get`
  and in `ends`. The example module names `minKernel: "0.13.0-beta.2"`.
  Upgrade: a module whose code reads an object its order deleted (written for 0.13.0-beta.2,
  for example an `after` hook on `delete` that releases references with `get` or `ends`) sets
  `minKernel: "0.13.0-beta.2"` or later in its `module.ts` and is built again; without it that
  code gets `object.not_found` again. Such a module no longer installs on older kernels
  (`module.kernel_too_old`). A module that names such a `minKernel` already, for another reason,
  keeps the answer of 0.13.0-beta.2: where it takes `object.not_found` as "gone", it checks for
  `"deleted": true` as well. Other modules need nothing.

- **A lock by filter and the events of a filter name an unknown filter alike.** `POST /v1/locks`
  with `filter` and `GET /v1/filters/{name}/events` answer a filter that does not exist, whose
  module is not active or whose type the caller may read nowhere with 404 `filter.unknown`,
  `params.filter` as `GET /v1/filters` lists the name (`ns:name`, without `@`) and the same
  hint, so neither tells whether the filter exists. A name without its module (`@open`) is 400
  `filter.unknown` with a hint on spelling on both routes. Module code is not affected: a
  `filter.unknown` it passes on answers 404 as before, with or without the module in the name.
  The events of a filter that carries none answer 400 `filter.not_bindable` only to a caller who
  may know the filter; to anyone else they answer 404 `filter.unknown` as well.
  Before, a lock named the filter as given (`@ns:name`) and gave the hint on spelling also for a
  filter the caller may not read, a lock by a name without its module answered 404, and the
  events of a filter that carries none answered 400 with its name and reason to anyone.
  Upgrade: clients that read `params.filter` of a lock by filter get the name without `@`; a lock
  by a name without its module (`POST /v1/locks`) answers 400 instead of 404; the events of a
  filter that carries none answer 404 instead of 400 to a caller who may not read its type or
  whose tenant has its module inactive.

- **Module code acting for an invited agent gets `grant.reserved`, also on the caller's
  handle and from `blockers`.** In an order of an invited agent, ending rights (an assignment,
  group, membership or token) or moving a room is refused. Module code that did so on the
  caller's handle, and `blockers()` asked on the caller's handle before such a delete, got 404
  `rights.denied` (`reason: delegated`), the answer meant for the agent's own request; only a
  carrier's handle got the documented 404 `grant.reserved`. Now all module code gets
  `grant.reserved` (`reason: delegated`, `type`; `op_index` from an order, none from
  `blockers()`). The agent's own request still gets `rights.denied`.
  Upgrade: module code that tells this refusal by `rights.denied` checks for `grant.reserved`
  with `reason: delegated` instead.

- **A clone leaves out types whose prerequisite it leaves out.** When a clone left out a type
  (`@noClone`, a facet marked `@noFreeze`, a type the caller cannot read, ...) that another type
  of the object requires (`@requires`, `@requiresAll`), the clone failed on its end state with
  409 `integrity.violated` (`type.precondition`), for example a deadline facet of a task that
  stays with the original. The clone now leaves such a type out as well, and so on, at the source
  and at its parts, and lists it in the new `omitted.prerequisite` (type names, as `noClone`). A
  type whose prerequisite the source itself already misses (an object older than a `@requires`
  of a new module version) still fails as before.
  Parts and links now follow the types of the clone, not those of the source: a part that hangs
  at a type the clone leaves out (a `@noClone` facet, or a type left out for its prerequisite) is
  left out with it, and a link between objects of the clone whose target lost the type the
  reference targets is left out; before, the clone failed with `reference.wrong_type`. Both are
  reported by the type that went (`noClone`, `prerequisite`, or counted in `unreadable` for a
  type the caller cannot read). A part all of whose types are left out no longer counts in
  `omitted.unreadable` when the caller reads one of them: its types are listed instead. When the
  source is itself a part and its clone loses the type that holds the link to its whole, the
  clone is made without a whole, in the rooms of the whole, and the type is reported the same
  way.
  Upgrade: nothing to do; clients that read `omitted` find the new list `prerequisite`, and may
  see a lower `unreadable` count.

- **Bundled colors 0.16.0.** The image also bundles colors 0.16.0 from its signed release
  (published from the repository `i3cm-farben`, so its entry in `deploy/modules.lock.json` names
  the `url`). colors declares itself mandatory (`mandatory: true` in its package), so it is
  active in every tenant, also right after `init-tenant`, and the module sync activates it in
  existing tenants at the first start. (This entry first said a tenant administrator activates
  it; that was wrong.) Some of its pages are still empty in this version.
  Upgrade: nothing to do. A colors the operator installed in the same or a higher version is kept;
  an older one is replaced by 0.16.0 at the next start (the log names both versions).

- **Bundled tasks 0.8.0-alpha.8.** The image bundles tasks 0.8.0-alpha.8 from its signed release
  instead of 0.8.0-alpha.5: `@weak` on the references for assignees, `escalateTo`, `concerns` and
  editor, so a task no longer keeps what it points at from being deleted (the link ends);
  `@noClone` on `tasks:Deadline` (a clone does not take the deadline over); an icon for the work
  page, which is now listed only for accounts that see the module. It needs kernel 0.13.0-beta.2
  with the features `clone`, `blockers` and `weak-references`.
  Upgrade: tenants with the bundled tasks get the new version at the next start, unless the
  operator installed a tasks of the same or a higher version.

- **The history of a holder shows its links to objects deleted since.** In
  `GET /v1/objects/{id}/versions`, a version that made or ended a link to an object deleted
  since showed as `kinds: ["hidden"]` without account, even to a tenant administrator: the
  other end counted only while it could be read now. That included the version a delete gives
  the holder of a `@weak` link. Such versions now show as `reference` with the account of their
  order to a caller who could read the deleted object: one who may read a type it carried when
  it was deleted, in a room it lay in (of its own or through its whole), checked as a read of
  the live object there (a hidden object counts only for a caller who may hide it). A type
  detached before the order that deleted the object does not count; a type that the deleting
  order itself detached does. Any other caller still sees `hidden`, as for every link to an
  object it cannot read. Versions still name no other end.
  Upgrade: nothing to do; clients see `reference` and the account where they saw `hidden`.

- **`may(id, "write")` and attached parts, documented.** The module docs now say that
  `may(id, "write")` without a type asks for every explicit type of the object, so it answers
  `false` once another module attaches a part the identity may not write.
  Upgrade: module code that checks before it changes its own part asks
  `may(id, "write@<module>:<Type>")` instead; clients read `_may.writeTypes`.

- **Weak links in transactions, documented.** The developer docs now say that no transaction hook
  sees the holder of a weak link the kernel ends at a delete (no `unlink` or other kind in
  `changed`), and that a pending weak link of an open transaction holds its target with the
  transaction's delete lock: a delete by someone else is refused with `lock.held` and `holders`.
  Upgrade: nothing to do; a module that must react to the end of a weak link uses a `delete` hook
  on the target's type or a `leave` hook of a filter.

## 0.13.0-beta.2 (2026-12-26)

Pre-release of milestone 0.13, the second beta: the interfaces of 0.13 should now change only where
a fix needs it. The latest stable release stays 0.12.10. 0.13.0-beta.2 is 0.13.0-beta.1 with the
changes below; for an upgrade from 0.13.0-beta.1 only the upgrade notes below apply, from earlier
versions also those of the releases since.

- **Bundled tasks 0.8.0-alpha.5.** The image bundles tasks 0.8.0-alpha.5 from its signed release
  instead of 0.8.0-alpha.3: clone marks on its task types (a task stays with the original), a
  default view with icons, and subject, description and waiting reason searchable. It needs kernel
  0.13.0-beta.1 with the features `clone` and `blockers`.
  Upgrade: tenants with the bundled tasks get the new version at the next start, unless the
  operator installed a tasks of the same or a higher version; the search index is rebuilt by
  itself after the upgrade.

- **Drone accounts of drone forms act for their module.** The drone account the kernel makes for a
  module's drone form (`drone:<module>:<form>`) now carries `base:Registered` with key
  `<module>:drone:<form>`, linked to the module's `base:Module`, as carriers and declared rooms do:
  from its creation on, and every module sync registers such an account that lacks it (also one made
  by an earlier version; a second sync writes nothing). Only an account the kernel created for the
  form counts: the kernel is its creator and its first version carries the form's login. A drone
  account a tenant made itself (`POST /v1/drones`, login `drone:<name>`) carries none, also when it
  is deployed, nor does one a tenant gave a form's login; the kernel no longer takes such an
  account for the form's deployment: the activation answers the warning `deployment.bad_drone` and
  requests no deployment for the form. `POST /v1/drones` now refuses a name with a colon (400
  `drone.bad_name`), so that no new name looks like a form's login. Unlike a carrier, a registered
  drone account is placed, removed and moved by the tenant like any other account, and stays the
  tenant's to delete while no approved or running deployment holds it; its deployment then gets a
  new account, registered again.
  Upgrade: module code that tells a module's accounts by `base:Registered` now finds its drone
  accounts too; the first module sync after the upgrade registers the existing ones the kernel
  made. Scripts that create drones choose names without a colon; existing accounts keep theirs.
  An account a tenant made under a form's login is no longer taken for the form. Where a
  deployment already holds such an account, it keeps it, unregistered: stop the deployment, have
  the tenant's administrator delete the account, and the deployment gets an account of the
  kernel's when it is approved again. Where an activation warns `deployment.bad_drone`, the
  administrator deletes the account that holds the login; the module sync at the next start, or
  the next activation, requests the deployment.

- **Weak references.** A reference marked `@weak` (`"weak": true` in the catalog; feature
  `weak-references` in `GET /v1/version`) protects no target: a delete of the target is not
  refused with `object.referenced` for it, `GET /v1/objects/{id}/blockers` and `blockers` in
  module code do not list it, and the delete ends its links in the same order (with `@mutual`, a
  delete of either object). The live object at the other end gets a version, without the caller's
  right to write it; a frozen object keeps its link. The delete ends weak links to everything it
  removes (parts, and groups and memberships that end with a room or account), once all of it is
  marked: links between objects it removes stay. A write lock someone else holds on the holder
  (or an open transaction that wrote it) refuses the delete with `lock.held` until it ends. A
  caller who may not read the holder learns nothing of it (`_written` counts the link in `hidden`;
  `lock.held` and `order.retry` name no `id`, `mode`, `holder` or `expires`). No `link` or
  `unlink` hook runs for a link ended so. `typecat` refuses `@weak` on `@partOf` (`weak.part_of`)
  and where an end needs a link (`weak.required`); the kernel refuses such a catalog with
  `reference.weak_not_allowed`. See
  [References, rights and deletion](docs/developer/api.md#references-rights-and-deletion).
  Upgrade: nothing changes for existing references. A module may mark references `@weak` with the
  `@i3cm/lib` of this release; it then names `weak-references` in its `kernelFeatures`, since an
  older kernel ignores the mark (the reference protects its target there).
- **Module code reads an object its order deleted.** In the order that deleted an object (that
  existed before the order), module code's `get` answers the object as it was before the order
  (not as the order changed it before the delete), marked `"deleted": true` at the top level,
  with its `references` as its links are now, and `ends` lists those links, with the rights the
  caller had before the order; before, both answered `object.not_found`. So an `after` hook on
  `delete` finds the references of its own module that point at the object and unlinks them.
  Over HTTP, in other orders and for an object the same order (or its transaction) created, the
  object stays not found. Upgrade: hooks that took `object.not_found` as "deleted" (a `commit`
  hook of an order that updated and then deleted the object, say) now check `deleted` in the
  answer of `get`.
- **Fix: the blocker of a clone's link names the clone's type.** An entry for `base:clonedFrom`
  in `object.referenced`, `GET /v1/objects/{id}/blockers` and `blockers` in module code named
  `type: "*"`, since any object may hold that link; it now names the clone's own type (the first
  type of it the caller reads that is not implied). Upgrade: a client that matched `"*"` there
  matches the field `clonedFrom` instead.
- **Fix: leave hooks at the end of an explicit transaction.** A `leave` filter hook for an object
  deleted in a request of an explicit transaction got neither `deleted` nor `old` at the end, and
  an object created by an earlier request of the transaction and deleted by a later one did not
  leave its filters at all. So a module that releases what points at a deleted object in its
  `leave` hook (records of a document, say) could not, and the end (also with `dry_run`) answered
  409 `object.referenced`, or 409 `integrity.violated` with `reference.target_deleted` for a link
  the transaction made whose holder the hook deleted. Now an object a request deletes leaves the
  filters it was in just before that request, with `deleted` and `old` as at the end of an order,
  before the reference check; within one request, as within an order, out and back is still
  nothing. A link the transaction made is no longer checked when its holder is deleted as well.
  `old` is kept for at most 1,000 deleted objects per order or request and 10,000 per
  transaction; further `leave` hooks get `deleted` without `old` (before, an order kept the state
  of every deleted object). Upgrade: nothing to do; a module's `leave` hook may now run at the
  end of a transaction for an object an earlier request of it created (so it removes what it
  recorded for that object), and gets no `old` beyond those limits.
- **Fix: `blockers` for a whole the order deleted names what points at its parts.** In module
  code, `blockers([id])` for an object the order deleted already listed only references to that
  object, not to the parts deleted with it; it now lists those too, as for a live id. Upgrade:
  nothing to do; the answer may now name more blockers.

## 0.13.0-beta.1 (2026-12-26)

Pre-release of milestone 0.13, the first beta: the interfaces of 0.13 should now change only where a
fix needs it. The latest stable release stays 0.12.10. 0.13.0-beta.1 is 0.13.0-alpha.4 with the
changes below; read the notes of 0.13.0-alpha.4, 0.13.0-alpha.3 and 0.13.0-alpha.2 for everything
else. For an upgrade from 0.12.x, the upgrade notes of all these releases and the ones below apply;
from 0.13.0-alpha.4, only the ones below.

- **Fix: names shared across modules.** A bare attribute or reference end name that several
  types at an object declare now means the one of the module that writes it: its own types (and
  the types they extend), then the base's, else `path.ambiguous`. A module's named filter on an
  attribute no longer fails to load (`path.ambiguous`) because another module, installed later,
  attaches a type with an attribute of that name; nor does a link hook on an end another module
  also declares, and such a hook no longer fires for the other module's reference. Module code
  (`get`, `ends`, queries) reads the end of its module's own types: before, a foreign type attached
  to an object could hide it silently, and the first end was used; an `unlink` by `end` from
  module code means that end too. Rights paths and conditions resolve their ends for their module
  the same way; they were refused as ambiguous before. So do placement rules and assurances, which
  used to take the first end silently: where the end stays ambiguous (neither the rule's module
  nor the base declares it, and two references of other modules do on the rule's type), the
  catalog check now fails with `placement.trigger_not_datum`, `placement.bad_target` or
  `assurance.bad_reference`, its `reason` starting with `path.ambiguous`. The paths of an aspect
  (levels, columns) are read as the caller reads the object, not for the aspect's module: a view
  over an object where several references have an end of the name answers 400 `path.ambiguous`
  where it used to take the first; only whether a sort column is numeric is decided for the
  aspect's module. A filter of a query over HTTP resolves a bare name for the module of its entry
  type, then the base. Reads of an object's ends over HTTP name no
  module, so there the name is no longer picked silently: `GET /v1/objects/{id}/ends/{end}` answers
  400 `path.ambiguous` (params `end`, `references`), and the references of
  `POST /v1/objects/batch` leave such an end out and list it in `referencesAmbiguous` (only where
  the caller reads one of the types declaring it). A bare end in a write over HTTP where the object
  carries several ends of the name answers `path.ambiguous` instead of `reference.unknown_end`.
  Upgrade: a client that read such an end over HTTP gets the error now; the module that owns the
  end reads it in its code. A module with a placement rule or assurance that names an end still
  ambiguous is refused when installed and is not loaded at the next start (`loadError` in
  `GET /v1/modules`) where it loaded before: run `typecat check` against the modules it is
  installed with and rename the end in one of them. An aspect whose path names an end that two
  types of one object declare fails for that object: rename the end, or keep the two types off
  one object. See [modules.md](docs/developer/modules.md#names-shared-with-other-modules).
- **The server stops on SIGTERM.** `i3cm-server serve` (PID 1 of the kernel image) ignored SIGTERM,
  so `docker stop` or `podman stop` waited for its timeout and killed it (exit code 137). It now
  stops on SIGTERM and SIGINT: no new connections, open event streams and long polls of named
  filters and of the host controller end at once (a long poll answers with no events), other
  open requests get at most 5 seconds, then the process exits with code 0. From the signal on, the
  scheduler, the sweeps, the search index rebuild and the module sync start no new pass; one under
  way gets the rest of the same grace. `i3cm-server dev` stops on SIGTERM too. See
  [Stopping](docs/operator/README.md) for what a cut-off request leaves. Upgrade: nothing to
  change in the deployment; clients of event streams and long polls reconnect as after any lost
  connection, and a client whose order was cut off repeats it with its idempotency key.
- **Bundled tasks 0.8.0-alpha.3.** The image bundles tasks 0.8.0-alpha.3 from its signed release
  package (`deploy/modules.lock.json`) instead of 0.6.0; it needs kernel 0.13.0-alpha.2 or later
  (`minKernel`). The module sync at the first start moves every tenant to the new version; a tasks
  the operator installed with a lower version is replaced by the image's copy, one with a higher
  version is kept. Upgrade: read the release notes of tasks 0.7 and 0.8 before deploying.
- **Cloning as an order operation.** `{"op": "clone", "id": "<source>", "ref": "c", "room": "<room
  id>"}` (or `sameRoomsAs` instead of `room`) makes a new object like the source, in orders,
  explicit transactions and `order()` of module code. It takes over the types, values, content (by
  its hash), texts, the links the source holds and its parts; a link between two objects of the
  source that are both cloned links their clones, other links keep their target. Only the clone
  itself (not its parts) links to its source over the new kernel reference `base:clonedFrom` (end
  `clonedFrom` at the clone, lookup end `clones` at the source); only `clone` makes that link
  (`link` on it is 400 `reference.kernel_managed`), `unlink` ends it. `"types": {"<type>": {...}}`
  gives values over those taken over, to the object the operation names only, not to its parts,
  before the hooks and the checks of the end state (400 `clone.unknown_type` for a type the clone
  does not carry). A frozen source gives the state it was frozen in, texts included; the clone is
  open, also with an `@autoFreeze` type. Left out: what the caller cannot read (counted), links to
  deleted objects (listed by end; in practice only a frozen source still holds one, since references
  of frozen objects do not protect their target), facets marked `@noClone` (by default every facet
  marked `@noFreeze` and every facet a named filter names; `@keepOnClone` keeps the latter), a type
  marked `@noClone` that is no facet when the object carries a type of another module not so marked,
  parts whose type is marked `@notClonable`, attributes and references marked `@noClone`, and values
  unique per attribute. A required value or reference left empty is checked on the end state
  (`value.required`), so a later operation of the order may set it. The answer names the clone in
  `created` and reports per `ref` in `cloned`: `{"from", "parts", "omitted": {"unreadable",
  "deletedLinks", "noClone"}}`. Errors: 404 `object.not_found` for a source the caller cannot read,
  409 `object.no_clone` (`params.id`, `params.type` when readable) for a source carrying a type
  marked `@notClonable` or a structural type of the base (rooms, groups, memberships, assignments,
  accounts, settings) or a module's subtype of one, and with `params.reason` when nothing of the
  source is left to clone, 400 `clone.room_at_part` for `room` at the clone of a part (it hangs at
  the same whole), 409 `object.frozen` for a part of a frozen whole, 409 `clone.too_many_parts`
  beyond 10 000 parts, 409 `clone.too_many_links` beyond 10 000 links of the object and its parts
  together, 409 `order.retry` when the source kept changing while it was read (the source and its
  parts are held shared until the order ends, and read again under the hold; a later operation of
  the order that meets an object a later order changed first answers `order.retry`). A part hanging
  at two objects of the source is cloned once. Module hooks: the `create` hooks of every type taken
  over run per object of the clone, with `op` in the shape of a create and the new parameter
  `clonedFrom`, and the right `create` is checked after the `before` hooks, as for a create; links
  taken over run no `link` hooks; transaction hooks see `kinds: ["create"]`. `_may` of `GET
  /v1/objects/{id}` gains `clone`, `GET /v1/types/{type}` gains `clonable` and `leftOutOnClone`,
  `GET /v1/version` lists the feature `clone`. The Rust client gains `Order::clone_object`,
  `OrderResult::cloned` and `May::clone`.
- **typecat: `@noClone`, `@keepOnClone`, `@notClonable`.** `@noClone` on a type, an attribute or
  a reference the type holds (not on `@partOf`: `noClone.part_of`; a warning `noClone.required` on
  a required attribute; a warning `unique.required_part` on a required `@unique` or `@uniqueIn`
  attribute of a part, which a clone of its whole leaves empty); `@keepOnClone` on a facet;
  `@notClonable` on any type. All three are inherited; `@keepOnClone` with `@noClone`,
  `@notClonable` or `@noFreeze` in one line of inheritance is `clone.conflict`. The end names
  `clonedFrom` and `clones` are reserved: a module reference with such an end is
  `reference.reserved_end`; a package built before that brings one keeps it at its type and its
  subtypes, elsewhere the name means the kernel's end.

- **Deleting keeps links; live references protect their target.** A delete puts the mark on the
  object and leaves its links standing; the objects at their other ends get no new version (the
  wholes of a deleted part still do). Only the kernel's records of rights end with what they belong
  to (assignments, memberships, settings of an account or group). In exchange the kernel refuses at
  the end of the order, after the `delete` hooks, with 409 `object.referenced` when a live reference
  from an object outside the deleted set points at an object in it. The refusal names up to 100
  references the caller may read in `params.blockers` (`object`, `type`, `field`, `target` or
  `null`, `transaction` for a pending reference of an open transaction), their number in `total`
  (counted up to 1000, `total_capped: true` beyond), `more_hidden` for others, and `hidden_settings`
  when one of those is held by a person's own settings (which not even a tenant administrator
  reads); a dry run answers the same. The check covers every delete of the order, also those of
  hooks and called operations. Module code asks beforehand with the new host function `blockers`
  (WIT `i3cm:module@0.13.0`), read-only, without aborting its order; a live id the handle cannot
  read answers `object.not_found`, an id the order deleted already needs no read right, and a trial
  refusal that would name what the handle cannot read answers `blockers.unavailable`. A live object
  may unlink one that is deleted already, whichever side holds the reference. References inside the
  deleted set, from deleted or frozen objects, placements and the kernel's own references (room
  tree, records of rights, sponsor and delegation, module references) do not count; references of
  hidden objects do. A clone's link `clonedFrom` protects its source like any reference: unlink it
  (or delete the clone) before deleting the source. `GET /v1/objects/{id}/blockers` lists them all,
  paged with `after`, for a caller who may delete the object; it takes the row locks of the delete
  and answers its other refusals. A new link to a deleted object is refused with 409
  `object.deleted`. Rights and filter paths no longer lead through deleted objects. See
  [Deleting](docs/developer/api.md#references-rights-and-deletion).

- **Deleting or freezing a whole through its original type (transition rule).** Deleting or
  freezing a whole object needs `delete` (`freeze`) in one of its rooms (as before: its own
  placements and those through its whole or a placement rule) on `*` or on one type the object
  has carried without a break since its creation and that the caller may read. Types attached
  later, facets (`@requires`, `@requiresAll`, `@imprintsOn`) and failure types never count; a
  right on them only detaches them. The rights on the other types are no longer needed. Blocks,
  `@noFreeze`, locks and the `delete` hooks of all types of the object stop it as before. The
  same rule answers `_may.delete`, `_may.freeze`, `may(id, "delete")`, `may(id, "freeze")` and
  `GET /v1/objects/{id}/blockers`. The rule holds until profiles name no types for deleting.
  An object created in an explicit transaction has its original types also in the later
  requests of the transaction. A refusal names in `params.type` only a type the caller reads at
  the object, else `*`.
- **`_may.writeTypes`.** `_may` of `GET /v1/objects/{id}` names, per explicit type the caller
  can see, whether the caller may write that type part, so a client offers writing where a type
  of another module hangs that the caller may not write (`_may.write` stays `false` there). The
  Rust client gains `May::write_types`; `May` is no longer `Copy`. Upgrade: Rust code that
  copied a `May` clones it (`.clone()`); other clients ignore the new field or use it.
- **Fix: deleted targets below a frozen object in views.** A target deleted after its frozen
  object was frozen showed in `ends` and through `via`, but views left it out below the frozen
  object and its pinned node `p:<frozen>:<target>` answered 404. It shows there pinned, as the
  other targets, until it is removed for good; pinned entries carry no `changedAt`. Upgrade: a
  client that reads `changedAt` of every entry of a view takes it as absent on pinned entries.
- **Fix: a locked part the caller cannot read.** Deleting (or otherwise changing) an object
  whose part someone else holds (an open transaction that wrote it, a lock) answered 404
  `rights.denied` without parameters when the caller could not read the part, as if the object
  were unknown. It answers 409 `lock.held` (params `mode`, or `scope` for an office session),
  naming neither the part nor the holder. Upgrade: a client that took this 404 for a missing
  object now gets 409 and can repeat the order once the lock is gone.
- **Fix: failed attempts in a transaction.** Detaching a processing type (or deleting its object)
  in a request of an explicit transaction dropped the failed attempts of that work at once, and a
  rollback did not bring them back: work that failed inside transactions never reached its limit
  of attempts. The attempts now go at the end of the transaction; a rollback keeps them.
- **Fix: group memberships in a transaction.** Creating, linking or deleting a
  `base:GroupMembership` inside an explicit transaction is now refused with 400 `tx.unsupported`
  (and aborts the transaction), as documented and as for rooms and assignments: a membership
  changes rights, which cannot wait for the end of a transaction. Upgrade: this also hits module
  hooks that write memberships while they run in such a transaction (for example a hook that adds
  a member when an account is attached): such orders now fail where 0.13.0-alpha.4 let them
  through; run them outside a transaction.
- **Fix: lock by filter without read.** `POST /v1/locks {"filter": …}` on a filter whose type
  the caller may read nowhere answered 200 with nothing locked; it now answers 404
  `filter.unknown`, as `GET /v1/filters/{name}/events` does. An unknown filter is 404 as well
  (it was 400). Upgrade: a client that fetches work with a lock by filter takes 404
  `filter.unknown` as "no such filter for this caller", not as "nothing to do"; code that matched
  status 400 for an unknown filter matches 404.
- **Feature `list-search`.** `GET /v1/version` names `list-search` among its `features`: the
  lists take the search slot (`q`, `prefix`). `blockers` names that references protect their
  target (`object.referenced`, `GET /v1/objects/{id}/blockers`, `blockers` in module code).

### Upgrade notes

- After the upgrade every object a caller reads can be cloned where the caller may create its
  types, also objects of modules built before cloning existed. Where that is wrong for a type,
  rebuild its module with `@notClonable` (no clone at all) or `@noClone` (left out of clones).
  typecat now warns `noClone.required` and `unique.required_part` and refuses module references
  with an end named `clonedFrom` or `clones` (`reference.reserved_end`).
- A clone runs only the `create` hooks of the types it takes over; the links, content and texts
  it takes over run no `link`, `content` or `text` hooks. A module that keeps sums or counters in
  such hooks (a balance per account over the lines that link to it) handles clones in its `create`
  hook, where the parameter `clonedFrom` is set.
- In `order()` of module code, an order that contains a `clone` answers `cloned` beside
  `conflicts`, and refuses a local name (`ref`) `cloned` with `order.bad_local`; orders without a
  clone are unchanged.
- The kernel adds the reference `base:clonedFrom` to the catalog: the schema gets its table at
  the first start, nothing to do.
- A module package built before the end names `clonedFrom` and `clones` were reserved still
  loads, with a warning in the log; at the module's type its end keeps the name and hides the
  kernel's, also at an object that carries types of other modules besides and in a path that names
  no type. Rebuild such a module with another end name.
- Modules must release their references before an object they point at is deleted: unlink them
  (or delete the referencing objects) in the same order or earlier, or in the module's `delete`
  hook, which may add `unlink` of its own module's references with the caller's rights. Deletes
  that used to end such links now fail with `object.referenced`. A required reference cannot be
  unlinked: the referencing object has to be deleted or ended first.
- Clients that expected the other end of a deleted object's link to get a new version no longer
  see one.
- Deleting an object that an open explicit transaction holds only through a pending reference
  (it links to it) is now refused with 409 `object.referenced`, the entry naming the
  `transaction`, instead of 409 `lock.held` with `holders`. Clients and modules that waited for
  or retried on `lock.held` there should treat this `object.referenced` the same way: it goes
  away when the transaction ends without the reference or is rolled back. A delete lock of a
  transaction without such a reference still answers `lock.held`.
- `base:ModuleConfig.colorScheme` and the references of a person's settings protect their target
  like any other reference: a chosen color scheme (or anything else a setting points at) cannot be
  deleted while a setting or a module configuration names it.
- Who may delete or freeze an object changes. A caller with `delete` (`freeze`) on the type an
  object was created with may now delete (freeze) it also when another module attached a type
  later on which the caller holds no right (a task, a mark, an annotation): such a type no longer
  blocks deleting the whole. A caller whose right is only on a type attached later, a facet or a
  failure type can no longer delete or freeze the whole, also where it held the right on every
  type the object carried; it can still detach that type. A type that was detached and attached
  again counts as attached later, except inside the explicit transaction that created the object:
  every type the object carries when that transaction ends counts as carried since its creation.
  Modules that must keep a part they attach (open work, bookkeeping) refuse in their `delete`
  hook; modules whose profiles give `delete` on a type objects are created with check where
  they give it. A refusal names in `params.type` only a type the caller may read, else `*`.

## 0.13.0-alpha.4 (2026-12-25)

Pre-release of milestone 0.13: interfaces added here may still change before 0.13.0. The latest
stable release stays 0.12.10. 0.13.0-alpha.4 is 0.13.0-alpha.3 with the changes below; read the
notes of 0.13.0-alpha.3 and 0.13.0-alpha.2 for everything else. For an upgrade from 0.12.x, the
upgrade notes of 0.13.0-alpha.2, of 0.13.0-alpha.3 and the ones below all apply; from
0.13.0-alpha.3, only the ones below.

- **Security: content and text routes no longer tell an unreadable object apart from an unknown
  one.** Orders already answered `object.not_found` for an object the caller cannot read, before
  anything else about it. The direct content routes checked the object's parts and the caller's
  rights first: `PUT`/`GET /v1/objects/{id}/content`, `PUT`/`GET`/`DELETE
  /v1/objects/{id}/texts/{textType}`, `POST /v1/objects/{id}/wopi-session` and the autosave
  buffer routes (`GET`/`DELETE …/wopi-buffer`, `POST …/wopi-buffer/adopt`) answered 400
  `type.no_such_part` for an object without content or without a type carrying the text, and 404
  `rights.denied` instead of `object.not_found` for one that has it. A caller who could read no
  part of an object thus learned that it exists and which kind of parts it has; nothing of its
  data, content or texts was disclosed, and nothing could be written. This affects all earlier
  releases (the office routes since 0.10.0). These routes now decide existence by the rule of
  orders: to a caller who cannot read the object (a hidden one included, unless the caller may
  hide it) it does not exist, 404 `object.not_found` with `params.id`, exactly as for an unknown
  id; the id is now also named for an unknown one. For an object the caller sees the answers
  stay: `type.no_such_part` without the part, `rights.denied` without the right. The office's
  WOPI calls (`/wopi/files/{id}`) answer 404 as before, whether the account of the pass can no
  longer read the object or only lacks the right on its content. Clients: on these routes treat
  404 `object.not_found` as "unknown or not readable"; `rights.denied` and `type.no_such_part`
  now only come for objects the caller sees. Nothing to do for operators beyond the upgrade.
- **Pages of the UI may frame further origins (`I3CM_FRAME_ORIGINS`).** The UI image reads
  `I3CM_FRAME_ORIGINS`: origins separated by spaces, each written like `I3CM_OFFICE_ORIGIN`
  (`https://apps.example.org`; a wildcard host such as `https://*.example.org` is allowed). They
  join `frame-src` of the page's content security policy beside the online office, so a module
  page may frame an app on another origin while an office is configured. They do not join
  `form-action`: only the office receives the session form. `I3CM_OFFICE_ORIGIN` keeps its
  meaning: empty or one origin, in `frame-src` and `form-action`. An origin written the same way
  in both variables appears once. `compose.ui.yaml` passes the variable on (empty by default). The
  server does not read `I3CM_FRAME_ORIGINS`; its WOPI origin check still uses the office origin
  alone.
- **The UI image checks origins more strictly.** `I3CM_OFFICE_ORIGIN` and every entry of
  `I3CM_FRAME_ORIGINS` must be `http://` or `https://`, a host (a name of ASCII letters, digits,
  `-` and `.`, or an IPv6 address in brackets), an optional port and at most a trailing `/`;
  entries of `I3CM_FRAME_ORIGINS` may also put `*.` before the name or use the port `:*`, the
  office origin may not. Before, the office origin could also hold `$` and `\`, which nginx
  expands or unescapes in the policy header (a `$name` taken from the request, a line break), as
  well as a path, user information, a wildcard or `_` in the host. Such a value now stops the
  start of the container with a message naming the variable. An IPv6 host in brackets
  (`http://[2001:db8::1]:9980`), which the old check refused, is now accepted. Values written by
  `i3cm-server offers` pass unchanged, unless the host ends in a dot or a label starts or ends
  with `-`.

### Upgrade notes

- Use the images `:v0.13.0-alpha.4` wherever the notes of 0.13.0-alpha.2 and 0.13.0-alpha.3 name
  `:v0.13.0-alpha.2` or `:v0.13.0-alpha.3`.
- **Check `I3CM_OFFICE_ORIGIN` of the UI image before the upgrade.** The new image refuses a value
  that is more than an origin: a path or query (`https://office.example.com/browser`), user
  information, `_` or a non-ASCII character in the host (write the punycode form), a trailing dot
  after the host, a label that starts or ends with `-`, a wildcard, `$` or `\`. With such a value
  the UI container does not start (with `compose.ui.yaml` it restarts again and again) and the web
  interface is unreachable; the kernel and the data are not affected. `docker compose logs web`
  shows the reason, for example
  `i3cm-ui: I3CM_OFFICE_ORIGIN: 'https://office.example.com/browser' is not an origin: …`. To
  recover, set the variable to scheme, host and optional port (`https://office.example.com`) where
  you set it: the environment or `.env` of the compose project, or, with the offers, the office
  URL by running `i3cm-server offers enable` or `offers external` again
  ([office.md](docs/operator/office.md)). Then recreate the container
  (`docker compose … up -d web`; with the offers, bring up all services with the start line
  `offers enable` prints, so the server and the office read the new URL too).

## 0.13.0-alpha.3 (2026-12-25)

Pre-release of milestone 0.13: interfaces added here may still change before 0.13.0. The latest
stable release stays 0.12.10. The tag v0.13.0-alpha.2 was set but never released: its build
stopped on a test that failed by chance, so it has no images. 0.13.0-alpha.3 is 0.13.0-alpha.2
with the changes below; read the notes of 0.13.0-alpha.2 for everything else, including its
upgrade notes, which apply unchanged to an upgrade to 0.13.0-alpha.3.

- **Security: `--help` no longer shows secret values from the environment.** clap printed the
  current value of every option backed by an environment variable in `--help`, so
  `i3cm-server --help` and the help of every subcommand (`--db` is global) showed
  `I3CM_DATABASE_URL` with its password; `i3cm-loadtest --help` showed `I3CM_TOKEN` and
  `I3CM_LOADTEST_DATABASE_URL` the same way. The value comes from the environment of whoever runs
  the help, so the exposure is help output that was shared or recorded: CI logs, pasted terminals,
  screen recordings. This affects every release up to and including 0.12.10 and 0.13.0-alpha.1,
  and the tag v0.13.0-alpha.2; `i3cm-server` has shown its database URL this way since the first
  tag, v0.2.0, then as `BASE_DATABASE_URL`. The help now names the variable without its
  value for `I3CM_DATABASE_URL`, `I3CM_PUBLIC_URL`, `I3CM_REGISTRY` (URLs that may carry
  credentials), `I3CM_TOKEN` and `I3CM_LOADTEST_DATABASE_URL`. `i3cm-server dev` prints the URL of
  its embedded database with the password replaced by `***`. Operators who passed the database URL
  through the environment and may have shared help output: change the database password. To keep
  it out of the environment afterwards, put the URL into the file `I3CM_DATABASE_URL_FILE` names
  (`--db-file`).
- **Delete an object from its page.** The Details tab of the browser UI offers "Delete…" beside
  "Edit" unless `GET /v1/objects/{id}` answers `_may.delete: false` or a deleted object. It first
  sends the delete as a dry run (`DELETE /v1/objects/{id}?dry_run=true`) and shows what it would
  do: the parts deleted with the object, the references that end and the changes the caller
  cannot read; "Delete" then deletes it, and a refusal shows the error with its hint
  (`docs/developer/ui.md`).
- **The header of the browser UI keeps to the width of a phone.** Up to 600 px only the app name,
  the search field and the name of the person shrink; "More" and "New…" keep their text.
- Tests: the backup test that grants a scope with `allTenants` runs on a database of its own, so
  the audit lines that grant writes into every tenant no longer change the history another backup
  test reads at the same time (the failure that stopped the build of v0.13.0-alpha.2).

### Upgrade notes

- Use the images `:v0.13.0-alpha.3` wherever the notes of 0.13.0-alpha.2 name `:v0.13.0-alpha.2`.
- **Help output that was shared:** if `--help` of `i3cm-server` (or of one of its commands) ran
  with `I3CM_DATABASE_URL` set and its output was shared or recorded, change the database
  password. To keep it out of the environment afterwards, put the URL into the file
  `I3CM_DATABASE_URL_FILE` names (`--db-file`). The same holds for `I3CM_TOKEN` and
  `I3CM_LOADTEST_DATABASE_URL` of `i3cm-loadtest`: revoke such a token.

## 0.13.0-alpha.2 (2026-12-25)

Not released: this tag has no images. Use 0.13.0-alpha.3 and its images `:v0.13.0-alpha.3`
wherever this section names `:v0.13.0-alpha.2`.

Pre-release of milestone 0.13: interfaces added here may still change before 0.13.0. The latest
stable release stays 0.12.10.

- **Security: operations no longer reveal objects the caller cannot read.** `attach` checked only
  `create` on the type and `detach` only `delete`: someone with those rights but without read on an
  object changed the types of an object they could not see. State errors came before the rights
  (`type.already_attached`, `type.not_attached`, the types an `update` or `link` names, and
  `object.office_session` before writing content), so anyone who knew an id learned that the object
  existed and which types it carried; `before` hooks of modules ran before the rights as well, so a
  hook that refused revealed the same. Now every operation on an existing object first needs read on
  it (a hidden one only for a caller who may hide it; a group, membership or assignment also for a
  caller who may `grant` it in its room; an object created in the same order counts as readable):
  otherwise 404 `object.not_found`, the same answer as for an unknown id, before the rights, the
  state errors, the guards for invited agents that look at the stored object, and the `before`
  hooks. `link` needs it at both ends (not at the account an assignment is for, the parent of a
  room, nor the caller's own account or groups), `unlink` by link id at one of its ends (otherwise
  `reference.not_found`). A room an object is created in, placed in, removed from or moved to
  answers `room.unknown` where the caller cannot read it and something there is refused. Objects of
  modules no longer active stay writable for anyone who may read their types (cleanup). **Behaviour
  change:** a caller who may create or delete a type but not read the object now gets
  `object.not_found` from `attach` and `detach`; `update` without read was `rights.denied` and is
  now `object.not_found`; linking to a lookup end the caller cannot read was `rights.denied` and is
  now `object.not_found`; writing an existing object in a park room the caller cannot read was
  `park.write_reserved` and is now `object.not_found`; `unlink` by end needs read on the named
  object; `unlink` by link id may answer `reference.not_found`; a refusal at a room the caller
  cannot read (`rights.denied`, `object.not_in_room`, ...) is now `room.unknown` (park rooms keep
  `park.write_reserved`). Give the profile `read` (or `write`, which covers it) on the object.
  Module code that matches these error ids from `order()` must adapt. Kernel orders are not
  affected.
- **Security, behaviour change: an invited agent's order can no longer end rights.** Module code
  acting for an agent a person invited (a delegated account) could already create no assignment,
  membership or token, but it could end them: an `after` hook fired by the agent's write could,
  through a carrier with `grant`, delete an assignment, for example lift a block the agent could
  never have set. Now an order started by an invited agent, in every hook it fires and every carrier
  handle reached from there, refuses to end an assignment (blocks included), group or membership:
  `delete`, `detach`, `unlink`, or a delete whose cascade would end one; to end tokens:
  `revoke-tokens`, and a delete of an account that still has a valid token (`type: token`); and to
  move a room (`move`, or ending or linking the parent of a room that exists: the room would leave
  the blocks of its old ancestors behind; `type: base:Room`). Module code gets 404 `grant.reserved`
  (`reason: delegated`, `type` naming what), the agent's own request 404 `rights.denied` (`reason:
  delegated`), or `object.not_found` when the caller (the agent, or the carrier for module code)
  cannot read the object it deletes, detaches, moves or unlinks (the read check comes first); an
  unlink by end of an object the caller cannot read (also a room, and also for module code) answers
  `object.not_found` before any other check; the whole order is rolled back, a detach that fired the
  hook included. The same order of the person, and the kernel's own work (an administrator deleting
  an account, expiry, sweeps), are not affected. For module authors: an operation that ends
  assignments, memberships or tokens through a carrier now fails for an invited agent; mark it
  `humanOnly` (409 `operation.human_only` instead of a rolled-back order). An `after` hook that ends
  rights makes every write of an invited agent that fires it fail: keep such work out of hooks on
  types agents write.
- **Settings live only in a person's own room.** Creating an object with a subtype of
  `base:PersonSettings`, or attaching one, anywhere else is refused with 409
  `settings.not_personal`. Before, anyone allowed to create the settings type in a room could attach
  another module's settings to an ordinary object there, and the hooks of the object's own modules
  (before, after, commit, delete, content, links, transaction) no longer ran on it. Hooks now leave
  out only the settings facet of another module, never an object's other types; a `leave` decides
  on the types the object had before the order, and its `old` state leaves out other modules'
  settings. Placement rules do not carry settings out of the personal room either, and a catalog
  where a type brings settings or settings imprint on another type is refused
  (`type.settings_implied`, also in typecat).
- **Behaviour change: deleting frees unique values; frozen objects may be deleted.** A deleted
  object no longer holds a `@unique` value or the place of the one configuration of a module, so a
  new object or configuration can take it (`config.exists` no longer counts a deleted one). Values
  unique per room ignored deleted objects already. The new decorator `@identifying` (with `@unique`
  or `@uniqueIn`, or `@identifying("attr")` on a class with `@uniqueIn`) keeps such a value taken
  while its object is deleted, until it is removed for good; `value.not_unique` then names `deleted:
  true`. A frozen object as a whole may now be deleted, with its parts; deleting a part of a frozen
  whole on its own is still refused with `object.frozen`. A reference from a frozen object no longer
  stops deleting its target, and through the frozen object a deleted target stays readable in its
  frozen state. Rows of objects an earlier version deleted are marked once when the schema is
  updated.
- **Behaviour change: a type attached again starts empty.** Attaching a type to an object that
  carried it before and had it detached copied the attribute values of the earlier attachment
  for every attribute the `attach` did not name. Now detaching removes the values: the type starts
  as on its first attach, with the values given and every other attribute empty (required
  attributes must be given, `value.required`). The earlier values stay in the object's versions.
  Implied types that went with the detach come back empty as well. A module that relied on
  getting the values back must pass them in `attach` (read them before the detach, or from
  `GET /v1/objects/{id}/versions`).
- **Behaviour change: delete locks also cover what ends with an object.** Deleting a room, group
  or account is now refused with 409 `lock.held` while someone else holds a delete lock on a
  group, membership or assignment that would end with it, or on an object in the personal room of
  the account. Example: a delete lock on an assignment now stops deleting its account. Before, the
  cascade went past the lock. Release or break the lock (`grant`) first.
- **Behaviour change: `work` pages need an `icon`**, an SVG in the module's `ui/icons/`: `typecat`
  refuses a `work` page without one (`page.no_icon`) and an icon that is no checked file there
  (`icon.missing`); the server never refuses a module for it. `GET /v1/ui/pages` answers `icon` as
  the file's address.
- **Module code that does not fit the kernel no longer takes the whole kernel down.** An
  installation checked a package's code only for its form, not against the kernel: a component built
  against interfaces this kernel does not offer (for instance `i3cm:module/host@0.13.0` of another
  pre-release) was installed (exit 0, listed with the new version), and at the next start the kernel
  stopped with "module code does not fit the kernel", without any module. Every installation of a
  module with operations (`i3cm-server module install`, from a registry, `POST
  /v1/operator/modules/install`) now compiles the code and links it against the kernel's interfaces,
  as the start does, before it writes anything: such code is refused with `module.code_mismatch`
  (params `module`, `import`, `kernel`; `module.code_invalid` for code that does not compile), and
  nothing changes. At the start, code in the modules directory that does not fit leaves only its
  module out (with the modules that require it): `GET /v1/modules` lists it with `"loaded": false`
  and `loadError` `module.code_mismatch`, tenants that activated it start, its operations and hooks
  are off. Installing a fitting version and restarting brings it back. A mandatory module, or
  `base`, with such code still stops the start, naming the module and the import.
- **A hook that runs into the deadline answers `module.timeout`** (400), as an operation does,
  instead of `module.trap`.
- **Explicit transactions for module code (WIT `i3cm:module@0.13.0`).** `begin-transaction`,
  `end-transaction`, `rollback-transaction`, `transaction-lock` and `transactions` act like the
  routes of `/v1/transactions`, for the module and the handle's account (the person, or the carrier
  after `impersonate`); `order` takes `{"ops": [...], "transaction": "<id>"}`. A transaction stays
  open across calls: later requests, schedules and workers of the same module as the same account go
  on with it. Its requests and its end run in database transactions of their own beside the open
  order; their errors come back to module code as errors it may catch and do not abort the open
  order (a schedule run that catches them and returns normally succeeds). A run that fails (also by
  a trap or its deadline) leaves its transactions as they are: ended ones committed, open ones open
  for the next run of the module as that account. A request that would use an object the open order
  wrote is refused (`tx.written_in_order`, 409); any other row lock of the open order ends its wait
  after 5 s (`order.retry`); at most a quarter of the database pool serves such requests at once
  (`server.busy`, 409). An end from code inside an end is refused (`tx.nested_end`). The open
  transactions of an account count together, whichever module or client opened them. 0.13.0 changes
  no existing function; components built against 0.12.0 keep running
  (`wit/compat/module-0.12.0.wit`); `GET /v1/version` lists the feature `module-transactions`.
- **Module operations by route inside a transaction.** `POST
  /v1/modules/{name}/ops/{op}?transaction=<id>` runs the operation as a request of the caller's
  transaction: what its code writes in the open order is pending until the caller ends the
  transaction; an operation that fails inside it aborts the transaction unless the error is a
  temporary conflict. Module code cannot end, roll back or lock for the transaction it runs in
  (`tx.in_use`, an error it may catch).
- **`fail` for module code (WIT 0.13.0)**, as `POST /v1/objects/{id}/fail`, counted at once in a
  database transaction of its own; an object the open order wrote is refused
  (`failure.written_in_order`).
- **`fail` with an own lock by filter.** `POST /v1/objects/{id}/fail` accepts, instead of `write` on
  the processing type, a valid lock by filter of the caller on the object for that processing type.
- **`POST /v1/objects/{id}/fail` honours `Idempotency-Key`**, and a repeat of a report whose lock by
  filter it already claimed is the same attempt (`"counted": false`): a lost answer no longer counts
  an attempt twice.
- **`may-with(id, art, options)` (WIT 0.13.0)**: `may` with options; `exceptOwn` leaves the calling
  module's own explicit types out of `write`, `delete` and `freeze` on the whole object, so a module
  with a facet on a foreign object asks whether the caller may change that object.
- **A transaction no longer write-locks what it only links to.** The target of a lookup link an
  open transaction creates or ends (and an object it holds) got the transaction's write lock until
  the end: a person who may only read a shared object and picked it in a transaction blocked every
  other writer of that object (409 `lock.held`) for up to the transaction's deadline. Such an
  object now gets a delete lock of the transaction: others update its attributes, content and
  links as before, but deleting it, or detaching a type a pending link needs, is refused with
  `lock.held` until the transaction ends or rolls back. An object the transaction writes keeps
  the write lock. Linking to an object another open transaction deletes is refused with
  `lock.held`. The end checks the link targets once more (`integrity.violated` with
  `reference.target_deleted` or `reference.type_lost`). `GET /v1/locks` lists a transaction's
  lock once, with its strongest mode.
- **`_may` on an object.** `GET /v1/objects/{id}` (current state only) answers `_may` with the
  booleans `write`, `delete`, `freeze` and `content`: what the caller may do with the object now,
  effective (on a frozen object all `false` but `delete`, which follows the rights as a frozen
  object may be deleted as a whole; `delete` is `false` only where the object or one of its parts
  belongs to a frozen whole the delete would leave behind; locks of others do not count). `write` is
  the right `PATCH` needs (every explicit type), `content` the one a content write and the office
  need. It is not in `?at=` reads, batch reads, lists or summaries, and is left out when it cannot
  be determined. Older kernels do not send it: clients treat a missing `_may` as unknown. The Rust
  client has it as `ObjectView::may`.
- **`minKernel` with a pre-release, and `kernelFeatures`.** A module's `minKernel` may name a SemVer
  pre-release (`"0.13.0-alpha.2"`), ordered as SemVer (`0.13.0-alpha.1` < `0.13.0-alpha.2` <
  `0.13.0`); without one, a pre-release kernel still meets the version of its release. The new
  optional field `kernelFeatures` lists features the module needs, by the names `GET /v1/version`
  lists under `features`: a kernel lacking one refuses the install (`module.kernel_feature_missing`,
  naming the feature) and leaves the module out at start. `typecat` checks both
  (`typecat.min_kernel`, `typecat.kernel_features`).
- **Features `failures` and `module-transactions`** in `GET /v1/version` and the image label.
- **Feature `pane-typed`** in `GET /v1/version` and the image label: typing into an agent's pane
  needs `write` on the pane type the module declares (`pane.type`) only, not on every type the
  object carries, and `pane.keys` audit lines record the length of the input, never its text. A
  module can check for it before it relies on that.
- **A generated failure type can be named in a module profile** (room `root`), for example to let a
  role list and clear the failures of its processing type (types.md).
- **Search slot on lists.** `q` (and `prefix`) on `GET /v1/types/{type}/objects` (every form,
  with `attr` and `where`), `GET /v1/rooms/{id}/objects`, `GET /v1/objects/{id}/ends/{end}`,
  `GET /v1/aspects/{aspect}/tab` and `GET /v1/aspects/{aspect}/children`: the list cut down to
  the objects the full-text search finds through a type part the caller may read, in the order
  and paging of the list; a blank `q` is absent, the limits of `GET /v1/search` hold. See
  [api.md](docs/developer/api.md#search-slot-of-lists).
- **`startsWith()` in the filter language.** `name.startsWith('ab')` on a text attribute, ignoring
  case; `%`, `_` and `\` are plain characters. Attributes marked `@indexed` or `@unique` get an
  index on `lower(<attribute>)` for it.
- **`where` over several types in `GET /v1/search`.** The filter is checked against each type of
  `types`; a type it does not fit is left out with the warning `search.where_skipped`, and when it
  fits none the error of the first type is the answer. `search.where_needs_type` now means only
  that `types` is missing (before, it also refused more than one type).
- **Duplicates by content hash.** `_content.sha256 = '…'` and `_content.sha256 in (…)` in filters
  look the objects up by an index on the hash instead of walking every object of the type; upper
  case hex is read as lower case.
- **Rust client:** `ends_matching`, `room_objects_matching`, `aspect_children_query` (with
  `I3cm-Next`), and `q`, `prefix` and `where_` in `ListQuery`.
- **`i3cm studio load` uploads the contents** of new and changed files (`/upload/{tenant}`) and
  attaches them with pickup tickets in its one order, instead of sending them inside the order. The
  limit of 1 MiB per file (`content.inline_too_large`) no longer applies to it. `load` and `save`
  send their order with an `Idempotency-Key` and repeat it with that key for about a minute while
  its outcome is not known (no answer, a gateway or internal error) or the server asks for it
  (`order.retry`, `tenant.busy`, `server.busy`); an upload is repeated a few times. A file above 64
  MiB stops `load` before the first upload.
- **`i3cm studio` in a tenant the server still brings to the installed module versions** (after a
  start or for a new tenant) says so, instead of calling it no development tenant.
- **`renderMarkdown(md, { images: "text" })`** in the UI library shows every image as its
  alternative text, so no image is requested when the fragment is added to the page; any other
  value of `images` is an error (ui.md).
- **Readers get into the online office.** A person who may read a document but not write it was
  offered "Open in office", which failed with 404 `rights.denied`, and was not offered "View in
  office". `POST /v1/objects/{id}/wopi-session` with `{"mode": "edit"}` now gives such a caller a
  view pass and answers `"mode": "view"`, as for a frozen object; a caller who may not read it
  still gets 404 `rights.denied`. The bundled module `office` offers "Open in office" only to a
  caller who may write the content (`_may.content`), otherwise "View in office".
- **Fix: two transactions ending at the same time no longer both pass their checks.** The end
  locked only the transaction's own row before its checks and hooks, so two ends (or an end and
  an order) could each check a state the other was changing: transaction A linked to an object
  whose type that link needs while transaction B detached that type, both ended at once, both
  passed, and the link pointed at an object without the required type. The end now locks, before
  its checks and hooks and in id order until it commits, for update the objects the transaction
  wrote; shared both ends of the links it creates or removes, the objects it only links to or
  holds, and the objects of its expected versions. Orders and other ends on those objects wait
  for it; the later one checks the state the earlier one left and is refused
  (`integrity.violated`) where it no longer fits. An end that runs into a lock (its locks not free
  within the lock wait, two ends waiting for each other, an object committed meanwhile) answers
  409 `order.retry` and the transaction stays open: repeat the end. **Behaviour change:** before,
  `order.retry` at an end aborted the transaction; it still does when module code made a side
  request during the end.
- **Fix: expected versions of module code inside a transaction were never checked.** An `order`
  of module code with `expectVersions` that ran inside the caller's transaction (an operation
  called with `?transaction=<id>`) put them only on that one order, which does not check them
  inside a transaction; the end never saw them either. They now join the transaction's expected
  versions and are checked at its end against the valid versions, like those of `begin`, of an
  order of the transaction and of `end`: an object another order changed meanwhile refuses the end
  with 409 `version.changed` and aborts the transaction. The first expected version per object
  counts. An `order` naming another transaction brings only its own expected versions to it. In
  module code running inside the end (transaction hooks) they are checked right away.
- **The end of a large explicit transaction no longer runs its hooks out of time.** Applying the
  transaction is the kernel's work; each hook of the end (filter hooks, transaction hooks) gets the
  whole 10 s of module code from its own start, all hooks of one end together at most 5 min;
  an end module code calls does not run past that code's own deadline. Before,
  applying a few thousand objects could use up the deadline and the transaction hook failed, which
  aborted the transaction.
- **Fix: writing the content or a text of one object twice in a transaction.** Two orders of one
  explicit transaction that set the content (or the same text) of the same object failed with 409
  `value.not_unique` (`constraint` `content_pkey`, `text_part_pkey`) and aborted the transaction,
  for new and existing objects and even for the same bytes. One order with two `content` (or `text`)
  operations on one object failed the same way without a transaction. The later write now replaces
  the version the order or transaction wrote: the order or the end makes one version with the last
  content and text, as for attributes.
- **Fix: a rollback gives the ticket back.** A pickup ticket attached by an order of an explicit
  transaction stayed used (`ticket.invalid`) after the transaction was rolled back or aborted.
  The transaction now holds the ticket until its end; a rollback or abort makes it valid again.
  While held it attaches nowhere else (`ticket.invalid`) and a release answers
  `released: false`; it no longer counts against the limits of uploaded bytes (account and
  tenant) and of tickets.
- **A failure that comes back after a retry is open again.** When work reached a final failure
  again after an administrator retried its first failure (or discarded it and the work was
  attached again), the kernel attached the failure type anew, but it kept `resolution`,
  `resolvedAt`, `resolvedBy` and the old `tool` and `toolVersion` of the first failure. Such a
  failure did not show in `GET /v1/failures`, retry and discard answered 404
  `failure.not_found`, the object could be frozen, `fail` answered 409 `failure.open` and a lock
  by filter left the object out: the work was stuck. A failure is now attached with the values of
  its own attempt only and is resolved like the first. As before, while a failure hangs on an
  object its processing type cannot be detached (409 `integrity.violated` with
  `type.precondition`); `discard` detaches both.
- **Fix: a read no longer pairs old attributes with a newer `_version`.** A read of an object
  took its attributes first and its version afterwards, each in its own statement: an order
  committed in between left the reader with the old attributes and the new version, so a write
  expecting that version passed and overwrote the change the reader never saw. Reads now take the
  version before the state (`GET /v1/objects/{id}`, batch reads, module code `get` and `query`,
  lists and current-state ends, settings, conflict reports): the state returned is never older
  than its `_version`, so a write based on a stale read is refused with `version.changed`. The
  WOPI save and the take-over of an office lock buffer read the version before the content the
  same way. Nothing changes in the API; clients need no change.
- **Fix: nested module calls keep the person's own settings.** A module called from another
  module's code (`call`, `call-data`, a hook inside module code) lost the person's settings rights,
  so `person-settings` and reads of its settings answered `object.not_found`. Each module now
  narrows from the rights the request loaded.
- **Fix: aspect children page by key everywhere.** In the built-in views `after` had no effect
  for the objects of a type (`_type`, `g:<type>`) and the objects at a reference end
  (`f:<id>:<end>`): every page started at the beginning, and a search with `q` read only the
  first 200 nodes and answered as complete. Every listing of `GET /v1/aspects/{aspect}/children`
  now answers `I3cm-Next`, an opaque cursor, also without `q`: page with
  `after=<I3cm-Next>` until it is absent, since objects the caller cannot read are left out after
  paging and a short or empty page is not the end. At a reference end the cursor is the place of
  a link, so a link ended between two pages does not cut the list short. An object with more than
  200 files no longer ends a search before its sub nodes. A cursor the listing does not hold is
  `400 after.unknown`; `offset` is ignored when `after` is given, with `q` as without. `#` in a
  group key is escaped in its node (`%23`).
- **Restore: backups that span the upgrade to free unique values.** The upgrade marks the rows of
  objects deleted earlier in place, so a backup begun before it still holds them unmarked. The
  restore gives them the mark of their object. Without it a tenant whose deleted object had a
  unique value (or was a module's configuration) that is in use again was refused with
  `restore.rows_conflict`, and a value nobody took again stayed taken after the restore.
- **The fixes of 0.12.10** (FUSE writes, `unlink` by `end`, start-up signature warning), see
  below.
- The example module has a processing type `example:Review` and a profile `example:failures` that
  names the generated failure type `example:ReviewFailure` at the room `root`.
- **Documented: errors after a failed order of module code.** When an `order` or `call` fails and
  the module returns an error of its own, that error goes out; only an error with the same
  `error_id` as the failed one passes the kernel's error (with its status) on. Reads after a failure
  a kernel check reported are allowed (modules.md, Errors of module code). This describes existing
  behaviour.
- **Corrected in the notes of 0.12.10:** the command-line client tries a call answered with
  `order.retry`, `tenant.busy` or `server.busy` (409) up to five times in all, the first included,
  waiting 25 ms to 400 ms between tries. `tenant.syncing` comes as 503 with `Retry-After`; the
  client waits for it, for at most a minute per call, as before.

### Upgrade notes

- **Order of the upgrade** of an existing instance from 0.12.x or 0.13.0-alpha.1. Coming from
  0.12.x, read the upgrade notes of 0.13.0-alpha.1 below as well (new tables and columns, no way
  back to 0.12). Every `docker compose` command takes the project name, the `-f` files and the env
  files of the instance.
  0. Drones: to keep them from taking new work around the upgrade, pause them first (see "Drones
     during the upgrade" below).
  1. Before stopping anything, pull or build both new images, the kernel
     (`ghcr.io/i3cm-org/i3cm-kernel:v0.13.0-alpha.2`) and the UI
     (`ghcr.io/i3cm-org/i3cm-ui:v0.13.0-alpha.2`; an old UI image keeps running against the new
     kernel otherwise), and run `module check` of the new kernel image on the kept packages of the
     modules you installed, leaving out modules the image bundles: `docker run --rm --network none
     -v <modules volume>:/m:ro ghcr.io/i3cm-org/i3cm-kernel:v0.13.0-alpha.2 module check
     /m/.packages/<module>.tar.gz ...`. It needs no database and names code this kernel cannot
     load (`module.code_mismatch`, see below) and parts it refuses.
  2. Stop every server of the instance (`docker compose … down`; never `-v`). This release is no
     rolling upgrade: the deletion marks of old rows (below) are set once, so objects a server of
     an earlier version deletes afterwards keep their rows unmarked.
  3. Start only the database (`docker compose … up -d db`) and take a backup of the database, the
     data directory and the modules volume together
     ([tokens-backup-fuse.md](docs/operator/tokens-backup-fuse.md#backups)). Restoring it is the
     way back: going back to 0.12 on a database a 0.13 pre-release has started is not supported.
  4. Install a fitting version, built for this kernel, of every module step 1 named, with the new
     image in a one-shot container on the same volumes: `docker compose … run --rm server module
     install <package>`. It is in force from the next start.
  5. Start the servers. The schema updates itself at the first start (below); then tenants answer
     `503 tenant.syncing` with `Retry-After` until their module sync ran.
     `GET /v1/operator/modules/sync` shows `backgroundDone: true` when the start's pass is over.
  6. Check `GET /v1/modules` for modules with `"loaded": false` and their `loadError`, and
     `GET /v1/version` for the version and `features` you meant to deploy; set paused drones to
     `paused: false` again.

  `upgrade-012` concerns only the upgrade from 0.11 to 0.12 and has nothing to do on an instance
  that already runs 0.12.x; its `--finish` step stays optional, this release does not require it.
- **Upgrade of the module stock.** There is no command of its own: the module sync at the start
  brings every tenant to the installed module versions. Bundled modules follow the image (a version
  the operator installed is kept unless the image brings a higher one); a new module version runs
  its `upgrade` hooks once per tenant, in sections when there is much to do, and a version that
  changes placement rules or assurances applies them to the tenant's stock in batches of 1,000
  objects. Until that is done the module's operations, schedules and hooks in others' orders answer
  `module.upgrade_pending` (409) in the tenant; reads go on. A module whose sync fails or whose
  stock breaks an assurance stays held there; the tenants and modules involved are listed in `GET
  /v1/operator/modules/sync` and counted in `failed` of `GET /health?format=json`
  ([tenants-and-modules.md](docs/operator/tenants-and-modules.md#when-a-sync-fails)).
- **Drones during the upgrade.** The kernel does not pause drones for an upgrade. While the
  servers are stopped their calls fail; after the start they repeat `503 tenant.syncing` on their
  own. To keep a drone from taking new work around the upgrade, set `paused: true` in its
  `base:DroneConfig` before stopping and `paused: false` afterwards: a lock by filter then finds
  nothing, while locks it holds stay until released or expired. An expired lock by filter on a
  processing type counts as one failed attempt of that work.
- **Schema changes and repairs at the first start.** The table `pickup` gains the column
  `held_tx` (NULL by default, with a partial index) for tickets an open transaction holds. Text
  attributes marked `@indexed` or `@unique` get an index on `lower(<attribute>)` (for
  `startsWith()`), `@identifying` attributes an index over the rows of deleted objects. Current
  rows of type tables whose object an earlier version deleted get the deletion mark of their
  object, in place, without a new version: from then on their `@unique` values and module
  configurations no longer hold their place (see "deleting frees unique values"); a restore of a
  backup begun before the upgrade marks them as well. Further repairs and reports: the stuck
  failures below, and the query for settings on ordinary objects (report only, below).
- **Stuck failures are reopened when the server starts.** Failures a server of an earlier version
  attached anew with the resolution of the failure before them (live failure rows whose `failedAt`
  lies after their `resolvedAt`) get `resolution`, `resolvedAt` and `resolvedBy` cleared at every
  start of the server, each logged as a warning naming tenant, object and type; they show in the
  failure list again (their `tool` and `toolVersion` may still be those of the earlier failure). The
  repair corrects the current version in place: it writes no new version and no change event, so
  subscribers and filter feeds do not see it; `GET /v1/failures` does. A discarded failure on a
  result object (resolved after it failed) stays as it is. A failure attached anew in the same
  second as the resolution before it is not caught. The operator has nothing to do; an administrator
  retries or discards the reopened failures as usual.
- **A kernel that cannot load a module's code now starts without it.** Before upgrading, run `module
  check` of the new image on the kept packages (see step 1 of the upgrade order): it names code that
  does not fit (`module.code_mismatch`). Before, code that did not link against the kernel stopped
  the start; now that module (and every module requiring it) is left out with `loadError`
  `module.code_mismatch` and the kernel serves the rest. Watch `GET /v1/modules` (or the log line
  `module not loaded`) after an upgrade instead of relying on the start to fail; mandatory modules
  and `base` still stop it. Installing such code is refused now, so a package that installed before
  may be refused after the upgrade: build it against the kernel's WIT version.
- **Behaviour changes clients and modules may meet** (details in the entries above):
  - Read first: an operation on an object the caller cannot read answers 404 `object.not_found`
    before rights, state errors and `before` hooks (`attach`, `detach`, `update` without read;
    `unlink` by end needs read on the named object; `unlink` by link id may answer
    `reference.not_found`), and a refusal at a room the caller cannot read answers `room.unknown`.
    Module code that matches error ids from `order()` adapts; give profiles `read` where a role
    wrote without it.
  - `GET /v1/objects/{id}` answers `_may` (`write`, `delete`, `freeze`, `content`); clients that
    refuse unknown fields must accept it, and treat a missing `_may` (older kernels) as unknown.
  - An end of an explicit transaction that runs into a lock answers 409 `order.retry` and leaves
    the transaction open: repeat the end. Before, it aborted the transaction; it still does when
    module code made a side request during the end.
  - Attaching a type an object carried before starts it empty: required attributes must be given
    (`value.required`); pass earlier values in `attach` where they are wanted.
  - Every listing of `GET /v1/aspects/{aspect}/children` answers `I3cm-Next`, an opaque cursor:
    pass it back unchanged as `after` and page until it is absent (a short or empty page is not
    the end); a cursor the listing does not hold is `400 after.unknown`.
  - The command-line client repeats a call answered with 409 `order.retry`, `tenant.busy` or
    `server.busy` up to five times in all; `i3cm studio load` and `save` repeat their order with
    an `Idempotency-Key`.
  - An order an invited agent started refuses to end assignments, groups, memberships and tokens
    or to move a room (`grant.reserved` / `rights.denied` with `reason: delegated`); mark such
    operations `humanOnly`. Delete locks now also stop deleting a room, group or account that
    would end the locked object.
  - `typecat` refuses a `work` page without an `icon` (`page.no_icon`); the server does not refuse
    a module for it.
- **Modules with a pre-release `minKernel` or with `kernelFeatures`:** kernels before
  0.13.0-alpha.2 ignore `kernelFeatures`, so also set `minKernel: "0.13.0-alpha.2"` (a plain
  `"0.13.0"` is met by 0.13.0-alpha.1). Kernels 0.12.2 to 0.13.0-alpha.1 reject a pre-release
  `minKernel` as `module.bad_part`; kernels before 0.12.2 ignore `minKernel` too.
- **Reverse proxies:** `i3cm studio load` now needs `/upload/` beside `/v1/`. The UI image passes
  both on; check a proxy of your own.
- **Smaller changes.**
  - A hook that runs into the deadline of module code now answers `module.timeout` instead of
    `module.trap`; clients that matched on `module.trap` for this case match on `module.timeout`.
  - A second `POST /v1/objects/{id}/fail` under the same valid lock by filter is the same attempt
    (`"counted": false`); to report another attempt, take the lock anew.
  - Transactions module code opens on a person's handle count against that person's open
    transactions (`tx.too_many`), but the person's own routes do not reach them (`tx.not_found`).
- **Coming from 0.12.9 or earlier, or from 0.13.0-alpha.1 (already in 0.12.10):**
  - **Settings on ordinary objects (report only).** Objects that already carry settings outside a
    personal room keep them; the server does not repair them. The operator lists them with this
    query (tenant and object; a module or the tenant administrator then detaches the settings type
    or deletes the object):

    ```sql
    SELECT DISTINCT s.tenant_id, s.object_id FROM t_base_personsettings s
    JOIN object_state st ON st.tenant_id = s.tenant_id AND st.object_id = s.object_id
      AND st.valid_to IS NULL AND st.deleted_at IS NULL
    JOIN object_room p ON p.tenant_id = s.tenant_id AND p.object_id = s.object_id AND p.valid_to IS NULL
    WHERE s.valid_to IS NULL AND s.deleted_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM room_anc a JOIN person_room r ON r.tenant_id = a.tenant_id AND r.room_id = a.anc_id
                      WHERE a.tenant_id = p.tenant_id AND a.room_id = p.room_id);
    ```
  - Modules that created or attached settings outside a person's own room now get 409
    `settings.not_personal`; create them through `PUT /v1/settings/{module}` or in the personal
    room.
  - `unlink` by `end` with write but no read on the named object now answers `object.not_found`.
  - The FUSE mount of the command-line client does not start on a kernel without atomic `O_TRUNC`.
  - `close` on a file in the FUSE mount no longer reports a refused send; scripts that need to know
    call `fsync` on the writing descriptor or read `/.i3cm-errors`.

## 0.12.10 (2026-12-24)

- **FUSE mount: a shell redirection into a new file no longer loses its content.** `echo x > f`
  closes a duplicate of the descriptor before it writes; the mount sent the file on that first
  close, stored it empty and dropped the new file, so the write failed with `ENOENT` (a document
  with 0 bytes remained). The mount now sends a written file at the release of its last write
  handle (or on `fsync`), never on a `flush`. `O_TRUNC` arrives with the open (atomic `O_TRUNC`;
  the mount does not start on a kernel without it), so an existing file is no longer stored
  empty in between; only `truncate` by path with no write handle open is sent at once. A new
  file's object, once created, is written again by later sends instead of being created twice,
  and its name keeps reading right after the redirection. A refused send fails `fsync`, is tried once more at the last close
  and is logged in `/.i3cm-errors`; `close` does not report it (the kernel releases after `close`
  returns). Unsent buffers are sent when the mount ends.
- **FUSE mount: writing a new file again right after it was stored** (`echo a > f; echo b > f`,
  `>>`, or a write after `fsync`) writes the content of the object the first send created,
  through the object itself; before, the second send went to a name the view need not have and
  was refused (`aspect.no_file`), and opening the name failed with an I/O error until the
  listing was read again.
- **Security: ending the links at an empty end checks rights and changes nothing.** An `unlink`
  with `id` and `end` at an end without links answered 200 to anyone who knew the id and gave the
  object a new version, so it could break other writers' `expectVersions` and tell existing ids
  from missing ones. It now needs the rights of ending a link there (write where the object's end
  is a datum, read at a lookup end); an object the caller cannot read is `object.not_found`, as a
  missing one, also for an unknown end name. For a caller with the rights it is a no-op without a
  new version. Ending the links at an end by `end` now needs read on the object also where the end
  holds links (before, write without read was enough there).
- **No false "package has no signature" warning at start.** The start-up check of an installed
  module re-read its kept package without the signature it had just verified, and logged it as
  an unsigned package accepted because the instance allows unsigned packages, also where that
  switch is off. The package is now unpacked without a second trust check; the warning comes only
  for a package that really is unsigned on an instance that allows it.
- **The command-line client repeats a conflict the server asks to repeat** (`order.retry`,
  `tenant.busy`, `server.busy`, 409) up to five times in all, waiting 25 ms to 400 ms between
  tries. Many files copied into one folder at once no longer lose one to
  `order.retry`.
- **Settings lie only in a person's own room.** Creating an object with a subtype of
  `base:PersonSettings`, or attaching one, anywhere else is refused with 409
  `settings.not_personal`. Before, anyone allowed to create the settings type in a room could attach
  another module's settings to an ordinary object there, and the hooks of the object's own modules
  (before, after, commit, delete, content, links) no longer ran on it. Hooks now leave out only the
  settings facet of another module, never an object's other types; a `leave` decides on the types
  the object had before the order, and its `old` state leaves out other modules' settings.
  Placement rules do not carry settings out of the personal room either, and a catalog where a
  type brings settings or settings imprint on another type is refused (`type.settings_implied`,
  also in typecat).

### Upgrade notes

- **Settings on ordinary objects (report only).** Objects that already carry settings outside a
  personal room keep them; the server does not repair them. The operator lists them with this
  query (tenant and object; a module or the tenant administrator then detaches the settings type
  or deletes the object):

  ```sql
  SELECT DISTINCT s.tenant_id, s.object_id FROM t_base_personsettings s
  JOIN object_state st ON st.tenant_id = s.tenant_id AND st.object_id = s.object_id
    AND st.valid_to IS NULL AND st.deleted_at IS NULL
  JOIN object_room p ON p.tenant_id = s.tenant_id AND p.object_id = s.object_id AND p.valid_to IS NULL
  WHERE s.valid_to IS NULL AND s.deleted_at IS NULL
    AND NOT EXISTS (SELECT 1 FROM room_anc a JOIN person_room r ON r.tenant_id = a.tenant_id AND r.room_id = a.anc_id
                    WHERE a.tenant_id = p.tenant_id AND a.room_id = p.room_id);
  ```

## 0.13.0-alpha.1 (2026-12-24)

Pre-release of milestone 0.13: interfaces added here may still change before 0.13.0. The latest
stable release stays 0.12.9.

- **Transaction hooks (phase `transaction`).** A hook declared per type runs once at the end of an
  order that changed objects of the type, with `{"phase": "transaction", "type", "changed": [{"id",
  "kinds", "deleted", "by"}], "page", "pages"}`. `kinds` names what happened to each object
  (`create`, `update`, `delete`, `attach`, `detach`, `link`, `unlink`, `content`, `text`, `freeze`,
  `part`), each once; `on` narrows the hook to one kind or a list. `by` is the account that wrote
  the change (a carrier acting through `impersonate`, not the person who called the operation), one
  id or a list. The hook reads the end state, with what the order freezes already frozen, as the
  module's first carrier, only reads (`module.read_only`) and may refuse the order; more than 100
  objects come in pages of 100. A module with such a hook declares a carrier (`hook.no_carrier`,
  typecat `typecat.transaction_hook_carrier`). Phase `commit` is deprecated and keeps working.
- **Transaction hooks run in the order of module requirements.** Modules are ranked by the longest
  chain of `requires` below them, so a required module's hooks run before those of the modules
  that build on it; within a depth by module name, within a module by type name.
- **Hooks on `attach` and `detach` run for every type of the object:** the types it carries before
  the operation and the type named, so a module sees a type of another module attached to its
  objects and may refuse it in phase `before` (`typeName` names the type attached or detached).
  In phase `transaction` the entry lists them in `attached` and `detached`.
- **A change of a part versions its wholes, over all levels.** Creating, changing or deleting a
  part, or moving it to another whole, gives each whole above it (`@partOf`, not frozen ones) one
  new version per order, kind `part` in the version list, and reaches the wholes' transaction hooks
  as `part`. The order locks those wholes together with the parts: a write lock someone else holds
  on a whole now refuses writing its parts (409 `lock.held`). Freezing and derived texts
  (`@derivedTexts`: OCR, renderings) version no whole. More than 10 000 wholes above the changed
  objects refuse the order (409 `partOf.too_many_wholes`).
- **Freeze when the work is done.** `@noFreeze` on a facet or a part type now marks work still to
  do: while such a type hangs at an object or at one of its parts, `freeze` is refused with 409
  `object.no_freeze`, whose `params` name the type, the carrying object (`id`) and, for a part, the
  `whole` (only the `whole` when the caller cannot read the part). The
  filter term `_freezable` (named filters of the catalog only; elsewhere
  `path.freezable_in_query`) finds objects no such type holds open. typecat drops the rules
  `nofreeze.attachable` and `nofreeze.part` and warns `nofreeze.on_autofreeze`. `move` and `hold`
  join the operations that stay free on a frozen object.
- **Paused drones.** `paused: true` in `base:DroneConfig` makes a lock by filter answer as one that
  found nothing; reading, events and locks on named ids go on, and held locks stay until released
  or expired. To stop a drone, deactivate it.
- **Named filters with the first `n` per group.** A named filter may carry `first: { n, per, order
  }`: of the objects matching its `where`, only the first `n` of each group count, ranked by
  `order`, ties by id, formed over all matching objects whatever the caller may read. It works in
  views, queries, search and locks by filter, but carries no events and no `enter`/`leave` hooks
  (`filter.not_bindable`, `reason` `first`). `n` is 1 to 1000, `per` and `order` take up to 3 keys;
  problems are `filter.bad_first` when the catalog is loaded.
- **Failures of processing work.** A type with `@retries(n)` (1 to 20, `@retries()` 3) is a
  processing type; `@failureContext("name")` groups the failures of several in the failure list.
  typecat generates for each a failure type `<Type>Failure` (a `base:Failure`, `@noFreeze`) with
  `message`, `tool`, `toolVersion`, `failedAt`, `attempts`, `final` and the resolution fields. A
  drone reports a failed attempt with `POST /v1/objects/{id}/fail` after its order rolled back; an
  expired lock by filter on the processing type counts one attempt as well. Only the kernel counts:
  each attempt below the limit sets a waiting time (60 s, doubled per attempt, at most 1 hour); at
  the limit or for `"final": true` it attaches the failure type and writes a `base:FailureLog`. Such
  objects leave locks by filter and drone queues and cannot be frozen. `GET /v1/failures` lists the
  open failures; `POST /v1/failures/{id}/{type}/retry` and `…/discard` resolve one. Failure types
  are written by the kernel alone (`failure.kernel_only`).
- **Explicit transactions.** `POST /v1/transactions` opens a transaction that spans several
  requests; orders with `"transaction": "<id>"` join it, and what they write is pending, invisible
  to everyone else, until `POST /v1/transactions/{id}/end` makes all of it valid at once (one
  version per object, under the end's `txn`, in commit order by `seq`) or `rollback` throws it
  away. Writing an object takes the transaction's write lock on it; a pending `@unique` value is
  reserved at once (`value.reserved` for anyone else). Transaction hooks run once, at the end.
  Limits per tenant: deadline 15 minutes by default, at most 1 hour (`tx.expired`, rolled back by
  the kernel); 100 000 objects (`tx.too_large`); 16 open transactions per account
  (`tx.too_many`). Rooms, assignments, memberships, tokens and hiding are not possible in a
  transaction yet (`tx.unsupported`). Only orders join a transaction: the single-object routes,
  uploads, the file system and module operations called by route do not, and module code cannot
  open one yet. An object a live transaction wrote cannot be purged (409 `purge.in_transaction`).
  See [transactions.md](docs/developer/transactions.md).
- **Order operation `hold`.** `{"op": "hold", "id": "<id>"}` locks an object until the order ends
  without writing it: no version, no hook. Orders that hold or write the same object run one after
  another, so a module can serialize imports into one channel object. It needs read on the object
  and `write` on one of its types, and meets someone else's lock like a write (409 `lock.held`).
  Inside a transaction it holds only until that one order ends; to keep an object for the whole
  transaction, use `POST /v1/transactions/{id}/locks`.
- **Embedded PostgreSQL waits up to 120 s for its start** (development and tests only), instead of
  the 5 s default that many test binaries starting at once on a loaded host overran;
  `I3CM_PG_START_TIMEOUT` (seconds) overrides it.
- Docs: hooks run in the identity of the frame whose write fired them; `by` and `me()` in a
  transaction hook.

### Upgrade notes

- **New tables and columns.** The first start creates the tables `tx`, `tx_object`, `tx_call`
  (explicit transactions) and `failure_attempt` (attempts below the limit), the columns
  `tx_ttl_max`, `tx_objects_max`, `tx_open_max` on `tenant`, `work_type` and `work_filter` on
  `lease`, and `pending_tx` and `closing_tx` (NULL by default) on every versioned table, with
  partial indexes and row triggers; no data is rewritten. The four new tables are not in the
  backup (volatile): a restore leaves no open transaction behind, and attempts below the limit
  start anew (failures that reached the limit are objects and are backed up).
- **Base catalog.** It gains `base:Failure`, `base:FailureLog` and the attribute `paused` of
  `base:DroneConfig`; their tables and column are created at the first start as well.
- **Phase `commit` is deprecated.** It keeps working; move such hooks to phase `transaction`.
- **Behaviour that changes for existing modules:** a write lock someone else holds on a whole now
  refuses writing its parts (`lock.held`), and changing a part gives its wholes a new version, so
  `expectVersions` of a whole see it; hooks on `attach` and `detach` now run for every type of the
  object, not only the type named; `@noFreeze` facets now hold their object open for freezing
  instead of being refused by typecat; an order that changes parts below more than 10 000 wholes is
  refused (409 `partOf.too_many_wholes`); the version list (`GET /v1/objects/{id}/versions`) has the
  new kind `part`, so clients that map kinds must accept it; `move` of a frozen object is no longer
  refused with `object.frozen`.
- **`minKernel`:** this pre-release counts as 0.13.0, so a module part with `"minKernel": "0.13.0"`
  loads. The CI of such a module names the image `v0.13.0-alpha.1`, as no `0.13.0` image exists yet.
- **No way back.** Take a backup before the first start; going back to 0.12.9 on a database this
  pre-release has started is not supported.

## 0.12.9 (2026-12-24)

- **Online office: a frozen document opens read-only.** Before, a frozen document opened for
  editing; the office then kept saving into an autosave buffer that could never become a version,
  and the work was lost without notice. Now `POST /v1/objects/{id}/wopi-session` with `mode: edit`
  on a frozen object issues a view pass, and its answer names the effective `mode`; CheckFileInfo
  reports `UserCanWrite: false` and `ReadOnly: true`. An edit pass issued before the object was
  frozen can no longer lock or save (`wopi.view_only`). The `office` module offers only "View in
  office" on a frozen object.
- **Freezing waits for the online office.** `freeze` is refused with 409 `object.office_session`
  while an office lock runs on the object or one of its parts, or an autosave buffer waits; the
  hint names `wopi-buffer/adopt` and `DELETE …/wopi-buffer`.
- Docs: modules register entries and the frame decides how they behave (decision record 0048),
  old node addresses, plan editing in the attribute view, tasks with a role.

## 0.12.8 (2026-12-19)

- **typecat: hook ends as the kernel resolves them:** `typecat check` (also with `--server none`)
  now refuses a link or unlink hook whose `end` names more than one reference end reachable from
  the hooked type, for example a facet with `@requires(Host)` where facet and host both declare
  `room`, with the kernel's error id `path.ambiguous` and a hint (rename the end, or hook the
  opposite end of the reference); an end that names none is `path.unknown_step`. Ends are counted
  as in the kernel's catalog check: over the type, its supertypes and subtypes, and the types
  joined to it by `@requires`, brings or `@imprintsOn` in either direction. typecat also refuses a
  hook on an unknown type (`hook.unknown_type`) and an aspect folder with a `dropType` whose path
  is not one reference end (`aspect.bad_drop`), as the kernel does. The kernel adds the same hint
  to `path.ambiguous` of a hook end.
- **`i3cm-server module check`: module packages checked as the kernel loads them.** The new
  command runs the checks of the start and of an installation on module packages, without a
  database. It checks each package, each part and the merge with the base catalog and the bundled
  modules (a module the start would leave out is an error), the model, the translations, and the
  code of every module with operations (compiled and linked against the kernel's interfaces, hook
  filters resolved). It prints a JSON report and exits with 1 when the kernel would refuse
  something. Module parts (`<name>.json`) are checked without code. Signatures, the database and
  the module sync per tenant are not covered.
  `typecat check --server` uses the command for the modules given with `--module` (parts only: no
  code check), and falls back to `catalog check` with an older server. Module CI runs it in the kernel image (shared workflow
  `push.yml`, input `kernel-check`), so a package the kernel would refuse no longer passes CI.
  See [modules.md](docs/developer/modules.md#checking-a-package-as-the-kernel-loads-it).
- **Modules: a part failing the catalog check no longer stops the start:** a module part in the
  modules directory that fails the kernel's catalog check together with the base and the other
  modules (for example `path.ambiguous` for the end of a link hook) is left out, with the modules
  that require it, and listed in `GET /v1/modules` with `"loaded": false` and `loadError`; the
  server starts with the rest, and `upgrade-012 --check` reads the same model. A mandatory module
  or the base failing the check still stops the start.
- **Bundled tasks 0.6.0 from its signed package.** The image bundles tasks 0.6.0 from its release
  package (`deploy/modules.lock.json`) instead of the copy of tasks 0.2 kept in `deploy/modules`,
  which is removed; its code is built against `i3cm:module@0.7.0`, which the kernel keeps for
  compatibility. The module sync at the first start moves every tenant to 0.6.0: it creates the
  module room `tasks-trays`, the carrier `tasks:system`, the profiles `tasks:assignee`,
  `tasks:escalation` and `tasks:system` and the hourly schedule of `escalate`, and takes the rights
  to place and remove tasks and deadlines from `tasks:worker`; no profile is dropped. 0.6.0 is an
  interim version: assigning a task or naming an escalation target gives nobody access to it yet
  (`tasks:assignee` and `tasks:escalation` act only in `tasks-trays`, where the module places
  nothing); assign no profile at the module room `tasks`. A server that ran a hand-installed tasks
  0.5 gets 0.6.0 from the image as well. Before deploying, end every assignment of `tasks:assignee`
  or `tasks:escalation` made at a room other than the root room (under 0.6.0 it gives every task
  there); if kernel 0.12 left that 0.5 out at start (for its conditions), resume the resting
  generators of `tasks` in every tenant afterwards (`GET /v1/generators`,
  `POST /v1/generators/{id}/resume`). See the module's changelog.
- **Bundled mail 0.14.1.** The image bundles mail 0.14.1 instead of 0.13.5 (code built against
  `i3cm:module@0.8.0`; 0.14.0 does not load on any kernel). Importers hand in the original as an
  upload of any size; a mail the module cannot read or cut itself (over 16 MiB, too many parts or
  nested too deep) is stored uncut and waits for the cutting drone, a separate program the operator
  runs with the new profile `mail:cutter` (assigned without a room; filters `mail:readyToCut`,
  `mail:needsCut`; `mail:waitingForCut` lists every uncut mail, failed ones too). Until it is cut,
  `reply` and `forward` refuse the mail (`mail.not_cut`) and `freezeStock` leaves it out. A mail
  with neither `Received` nor `Date` is taken with the time of its import (warning `mail.no_date`)
  instead of being refused; `createMailbox` takes `sendRate` and `sendWindow`. The module sync
  creates the new profile; no profile is dropped and no stock step is needed.
- **Bundled dms 0.5.4.** The image bundles dms 0.5.4 instead of 0.5.3: `addParts` and
  `finishUnpack` at an archive without content answer `done: "no_content"` and end its unpacking
  work instead of failing again and again. No stock step is needed.
- **UI image passes uploads to the kernel.** The nginx of the UI image now forwards `/upload/` (upload
  sessions and their parts, streamed, up to 64 MiB a part) to the kernel. Before, agents and drones
  that uploaded through the UI's address got 404 or 405 from nginx.

## 0.12.7 (2026-12-17)

- **Uploads: a part is kept once:** a part of an upload session sent again with other bytes is now
  refused with 409 `upload.part_conflict`, as documented, instead of silently replacing the part
  received first (compared by SHA-256); a repeat with the same bytes still answers as the first
  time. `i3cm-core-client` releases a resumed session that answers `upload.part_conflict` (or
  `upload.checksum_mismatch` on completion) and sends the file through a new one.
- **Uploads: release what is not needed:** `POST /v1/tickets/release {"ticket"}` gives up a pickup
  ticket and `DELETE /upload/{tenant}/sessions/{id}` an open upload session, by the account they
  belong to only (404 `rights.denied` for another). Their bytes stop counting against
  `upload.staging_full` (and a content ticket against `ticket.too_many`) at once instead of after
  a day. A second release, or releasing a ticket an order already attached, answers
  `released: false` and touches nothing. A released ticket is `ticket.invalid`, a released session
  `upload.session_not_found`. `i3cm-core-client` has `release_ticket` and `release_session`.
- **Docs and checks:** `ticket.too_many` counts only tickets for existing content
  (`content/ticket` and module code), not tickets of uploads; the API reference says so. An
  `Idempotency-Key` must be visible ASCII (`!` to `~`) as documented; a key with a space or other
  characters is 400 `idempotency.bad_key`.
- **Module list for module code:** WIT `i3cm:module@0.12.0` adds the host function
  `modules() -> result<string, string>`: the loaded modules as JSON
  `[{"name", "active", "mandatory", "color"}]`, with the same values as `GET /v1/modules`
  (modules installed but not loaded are left out), with
  `active` for the caller's tenant and `color` `{"start": n}` when the module declares a start
  number, `null` when it declares none. It needs no right. Components built against 0.11.0 and
  older keep running unchanged (`wit/compat/module-0.11.0.wit`); `GET /v1/version` lists the
  feature `module-list`. The example module builds against 0.12.0 with `--features v12`.
- **Tenant time for module code:** the same WIT `i3cm:module@0.12.0` adds
  `tenant-time(request) -> result<string, string>`. `{}` answers `{"zone", "now", "today"}` in
  the zone `today()` uses (the tenant's `timeZone`, else `I3CM_TIMEZONE`, else UTC);
  `{"local": "YYYY-MM-DDTHH:MM[:SS]"}` answers `{"utc"}`, the instant of that wall-clock time in
  the zone. A time in the summer-time gap moves forward by the gap; a doubled time is the earlier
  instant. Errors `time.bad_request`, `time.bad_local`. `GET /v1/version` lists the feature
  `tenant-time`. Earlier docs said module code took the time zone from its context; it had none.
- **Changed for clients:** `GET /v1/modules` now gives `"color": null` for a module that declares
  no `color` instead of `{"start": 0}`, so a client can tell a declared start 0 from the default.
  Treat `null` as start 0.
- **`@movesWithHost`:** a facet's own module may mark it (only on a type with `@requires`,
  `@requiresAll` or `@imprintsOn`); on an object that carries its host, `place` and `remove` (people,
  module code, placement rules) need the right on the object's other explicit types, not on the
  facet, as for an implied type. Blocks on the facet still refuse. A placement rule of the host's
  module no longer fails with `placement.denied` at objects carrying such a facet; module code's
  `may(id, "remove")` answers accordingly.
- **`@requires` where types change:** the end state of an order checks `@requires` and
  `@requiresAll` only for objects whose types it changed (created, attached, detached). Objects
  older than a requirement that a new module version added can be written and linked again; the
  module's `upgrade` hook attaches the host, and frozen objects keep their types as they are. A facet is still not attached
  without its host, nor the host detached while a facet requires it. The module sync and the
  activation report the objects still missing what a type requires as `requiresUnmet` (per type,
  kept for `upgrade-012` like `frozenSkipped`).
- **`install.supertype_changed`:** an install that adds, removes or changes `extends` in the
  supertype chain of a type that has objects in any tenant is refused (the objects would have no
  row in a new supertype, writes failed with `type.not_attached`).
- **typecat `name.shadows_host`:** a warning when a facet (`@requires`, `@imprintsOn`) declares an
  attribute named like one of its host's: paths, filters and grouping at the facet read the
  facet's own.
- **Docs:** rights of a whole reach the type part that declares the `@partOf` reference, not every
  type of the part (behaviour unchanged, the wording was wider).
- **A module gives another module's agent account a profile of its own.** A carrier of a module
  may now assign one of that module's own profiles to an agent account another module made, when
  the profile and what it includes carry no `grant`, the assignment lies in a room of the
  module's own tree, and the module's operation was started by a request of the account's
  sponsor (a token not made in a browser session; never a hook, schedule or call from another
  module). Otherwise `grant.agent_reserved` names the failed condition in `reason`:
  `profileGrants`, `foreignRoom` or `notSponsorRequest`; a membership, a profile of another
  module and every other case stay `notSponsor`. The module ends such an assignment in any
  request. The 20 accounts per sponsor and module and a change of sponsor are unchanged
  ([0045](docs/decisions/0045-a-module-gives-another-modules-agent-a-profile-of-its-own.md)).
- **Agent accounts of a module can be deleted:** deleting one (by an administrator, or by module
  code through its carrier with `delete` on `base:AgentAccount` in its room) failed with
  `object.not_found`: the kernel still took the deleted account for a module agent and tried to
  record it as switched off by an administrator. Since a person sponsors at most 20 agent
  accounts of one module, this made the limit a lifetime limit for a person whose module
  replaces agents. A deleted account is no longer taken for a module agent (also not by the host
  functions, which answer `agent.not_found` for it) and leaves the limit; switched-off accounts
  keep counting.
  modules.md describes what counts and how such an account is deleted, and the hint of
  `agent.module_limit` says that switched-off accounts count.
- **Frame: pages by level:** the frame reads `GET /v1/ui/pages` at the start and places the pages:
  `work` pages in the header, `self` pages in the person menu, the administration levels under a
  node Administration at the end of the tree; a page opens beside the tree and has an address
  (`#p=<module>/<name>`, optionally for a node). The fixed header buttons are gone; if the list
  cannot be read, the frame does not start and names the failing request. A call waiting to be
  repeated after a 503 is not sent again once the session has ended, and the pasted token is
  cleared from the sign-in field with the session.
- **Pages: guardians and tenant administrators pass `requires.profiles`:** a page whose
  `requires` names `profiles` is listed for guardians and tenant administrators also when they hold
  none of the profiles; drones and agents a person invited still need one. `may` and `tenantAdmin`
  in the same `requires` are still checked for them.
- **`i3cm op`:** `i3cm op <module> <operation> [--param KEY=VALUE]… [--json -|FILE]
  [--idempotency-key KEY]` runs any module operation (`POST /v1/modules/{m}/ops/{op}`) with the
  stored token, as `i3cm sendkeys` does. This is how a person starts operations that a browser
  session may not (`agent.token_required`), such as making an agent account or its redemption
  code; the stored token must itself not have been made in a browser session. `--param` values
  are taken as JSON when they parse and as strings otherwise; `--json` reads the parameter object
  from standard input (`-`) or a file, not together with `--param`. `--idempotency-key` goes as
  the header `Idempotency-Key`. The answer goes as JSON to standard output only, never to a file
  or a log, since an operation marked `secretResult` answers a secret. An error goes to standard
  error with the kernel's error code, and the program exits with 2.
- **Fixed:** `typecat check` no longer warns with `operation.grants_without_human` about an
  operation marked `hookOnly`: no account starts it and it cannot be `humanOnly`
  (`typecat.direct_only_hook`), so the warning could not be fixed. An operation a hook or schedule
  runs without `hookOnly` is still warned about, since a request can start it; the warning then
  names the way out: `hookOnly` or a separate `humanOnly` operation for requests when a hook runs
  it, a carrier without `grant` for what a schedule runs.
- **Backup: a redaction links its replacement content.** A `redacted` line of
  `GET /v1/backup/tenants/{id}/changes` that replaced the content now carries `"download"` like a
  content row, the path of the replacement's bytes (compare them with
  `row.summary.values.content.sha256`); a redaction of attributes or texts alone carries none. A
  reader that checks every `download` against `row.sha256` takes the hash from the summary for
  these lines, and expects a mismatch for a line of an object whose content a later redaction
  replaced. The developer documentation no longer says that redactions are not written to the
  backup and describes the line in full.
- **Bundled mail 0.13.5.** The image bundles mail 0.13.5 instead of 0.13.3. It adds a counting mode
  to the mail stock migration's freeze step (`freezeStock {"count": true}`), which counts frozen and
  open mails per room set from the query page alone and writes nothing (on a test copy with about
  111,500 mails: 200 mails per call in 1.3 to 4.4 seconds), and it keeps `prepareStock` within its
  time budget on mailboxes it has not seen yet.
- **Docs: renewing an agent account's tokens.** The module docs now say that a new redemption
  code does not end the tokens the account already holds, and that `revoke-tokens` comes first when
  the tokens should be replaced.

## 0.12.6 (2026-12-16)

- **Bundled dms and mail from their packages:** The image bundles dms 0.5.3 and mail 0.13.3 from
  their signed release packages. `deploy/modules.lock.json` names each with its version and
  SHA-256; the build fetches the package from the module's release in i3cm-org and stops unless
  the checksum matches and the signature is one by the key of i3cm-org
  (`deploy/keys/i3cm-org.pub`). An entry's `url` is now optional and only allowed below
  `https://github.com/i3cm-org/`. The copy of dms in `deploy/modules` is gone; the modules still
  kept there are `tasks` and `office`. The image build needs https access to github.com.
- **Application backup:** backup readers read a tenant's transactions as rows
  (`GET /v1/backup/tenants`, `GET /v1/backup/tenants/{id}/changes`) and its contents
  (`GET /v1/objects/{id}/content?tenant=`). A backup reader is a drone account of the operator
  tenant with the profile `base:backupReader`, assigned to it at the root by a holder of
  `base:operator` (`grant.reserved` otherwise), whose tokens expire within 90 days
  (`token.ttl_required`); the right `backup` counts only at these three routes, and `*` does not
  include it. Which tenants it reads is a `base:BackupScope` object in the operator tenant, set
  through `GET /v1/operator/backup-scopes` and `GET`/`PUT`/`DELETE
  /v1/operator/backup-scopes/{drone}` (`tenants` or `allTenants`,
  `backup.bad_scope`, `backup.tenant_unknown`, `backup.not_a_drone`), with audit lines in the
  operator tenant and in each tenant gained or lost. A running answer checks the caller again
  before a piece once 60 seconds have passed and breaks off once the right or the tenant is
  gone. At most 8 downloads and 8 `changes` answers per reader and process
  (`429 backup.too_many` with `Retry-After`). The reader's tokens
  renew through the bridge like any drone's. The head of each transaction carries `onBehalfOf`.
  `i3cm-server restore` restores tenants from such a directory, also under a new name (`--as`),
  up to a transaction (`--until`) and in two phases (`--phase rows|contents|all`); it rebuilds
  `token_hash`, the grants, the own rooms and the hidden objects, and revokes the tokens of
  backup readers (all tokens under `--as`, `--until`, a directory that ends early or
  `--revoke-credentials`), reports who can act in each restored tenant, refuses content rows whose
  hash could name a path, and keeps development mode on; exit codes
  8 (contents lost) and 9 (the report could not be written). Rows written before they named
  their transaction are stamped at every start. New errors `content.not_restored` (503),
  `content.lost` (404), `backup.*`, `restore.*`, `grant.reserved`, `token.ttl_required`; new
  setting `I3CM_BACKUP_DOWNLOADS`
  ([0042](docs/decisions/0042-backup-reads-transactions-restore-in-two-phases.md)).
- **Redaction.** `i3cm-server redact --tenant <name> --file <redaction.json> --who <name>` and
  `POST /v1/operator/tenants/{id}/redact` (people holding `base:operator`, or the operator secret)
  replace attributes, texts and the content of one object in every version, in place, and freeze
  it with its parts. **A redacted object can no longer be deleted or purged**, nor a whole it is
  part of or what it points to through data ends: purge an object that must go entirely instead
  of redacting it. A type marked `@noFreeze` (for example an account, group or room) is frozen
  only with `--freeze-structure` (`"freezeStructure": true`), and then for good. Tickets on the
  replaced content, the object's autosaves, its search index rows and stored idempotent answers
  naming it are dropped; `deleteBlob` removes replaced files at once where nothing else names them
  (`blobShared` otherwise). The redaction is a transaction of the tenant and an entry in
  `purge_log` with the replacements, never the old values. Backups taken before keep the old
  values. New feature `redact` in `GET /v1/version`
  ([api.md](docs/developer/api.md#redaction),
  [0043](docs/decisions/0043-redaction-replaces-in-place-and-always-freezes.md)).
- **`purge-object` is a numbered transaction** of the tenant (`function` `purge`); its entry in
  `purge_log` names it (new column `txn`).
- **Build:** the workspace is formatted with rustfmt (`rustfmt.toml`: width 140) and clippy-clean;
  CI checks both again (`cargo fmt --check`, `cargo clippy -- -D warnings`). No behaviour change.
- **Fixed: a restore no longer brings back redacted texts.** A restore re-applied the values a
  redaction replaced (`summary.values`) but not its texts (`summary.texts`), so a text redacted
  after the backup read its rows came back in the restored tenant. Now each text gets its
  replacement in every version opened before the redaction, and a text the redaction ended
  (`null`) is gone from those versions. The restore's answer lists per redaction the texts and how
  many versions each touched (`texts`).

### Upgrade notes

- **mail is new, dms now runs code, both are active everywhere after the first start.** The image
  brings `mail` for the first time, as a mandatory module, and `dms` now as its package with
  module code (`dms.wasm`, compiled at the first start and kept in `<modules dir>/.cache`). At the
  first start of the new image the module sync activates `mail` in every existing tenant, with
  `dms` it requires, and moves `dms` to the package's version (its upgrade hook runs once per
  tenant). This happens once and needs no action; tenants where it stayed held show in
  `GET /v1/operator/modules/sync`. A `dms` you installed yourself in a lower version is replaced
  by the image's, as for every bundled module; one that names no version is kept.

## 0.12.5 (2026-12-10)

- **Load test: the `rooms` gauge.** `i3cm-loadtest --rooms catalog|build|measure|run` measures
  reading and writing in rooms with a gauge module of its own and 19 filler modules (20 active
  modules): tenants of 20,000, 500,000 and 2,000,000 objects (50, 2,000 and 5,000 cases with four
  rooms each), read by an administrator and by members of 3 and of 200 cases with ten queries
  each (object, batch of 200, list pages 1, 10 and 100, list with `where`, aspect pages 1 and 10,
  room objects, a reference end), two cases of parts read by a reader of the whole only,
  `GET /v1/ui/pages`, and the writes `create`, `link` and `place` with the database time per order
  (`pg_stat_statements`). `build` writes the tenant once into a database meant to be dumped;
  `measure` starts from a copy and appends one JSON line per run. The same source builds against
  0.11, where the members' rights come from a room condition instead of assignments. `--probe
  case=ms` adds a `pg_sleep` to one case, to check the thresholds of a comparison.
- **Fixed: installing a module next to a running server no longer deadlocks with the search index
  build.** The schema setup at every open (`module install`, every command that opens the store,
  every server start) ran its DDL even when the schema was current, and `ALTER TABLE … ADD COLUMN
  IF NOT EXISTS` and `CREATE INDEX IF NOT EXISTS` take table locks even when they change nothing.
  Now each applied statement is recorded by its fingerprint and only new ones run, under the
  advisory lock of migrations. On a current schema nothing runs, so an open or an install neither
  waits for nor deadlocks with a running server; installing a new module runs only that module's
  statements. When statements on existing tables are due (a kernel upgrade, a module update that
  adds attributes), each waits at most 5 seconds for its table lock, and an install can still meet
  a deadlock; it is then tried again. A server start tries each due statement three times (about
  18 seconds per statement); an install tries the whole install three times (about 18 seconds of
  waiting for table locks in all). Then the start or command fails with `database.schema_busy`
  (exit code 6 on the command line) instead of hanging, and an install installs nothing. Waiting
  for another opener that holds the schema lock ends the same way after 60 seconds, once per start
  and once per install try (an install gives up after about 198 seconds at worst). **Changed:** a
  container that starts while another one runs a long data migration or index build on the same
  database now stops with `database.schema_busy` after 60 seconds instead of waiting; restart it,
  or start the containers one after another for such upgrades. The first start of this version
  applies the kernel schema once more and records it (its statements changed); from then on only
  new statements run.

- **Generators and the settings of a tenant are objects:** every generator is a `base:Generator`,
  every template a `base:GeneratorTemplate`, and each tenant has one `base:TenantSettings` (time
  zone, development mode, search configurations), all in the park room of `base`. Creating,
  changing, deleting and resuming a generator, each run, `PUT /v1/tenant/time-zone`,
  `PUT /v1/tenant/search-configs` and the switch to development mode write versions with a commit
  number; an order that writes, places, removes, deletes or links one answers `base.managed`. No
  profile reads generators and templates through the object API (their routes stay the way to
  them); `base:admin` reads the settings. A run keeps what it created in its version
  (`lastRun.created`); the list of recent runs is read from the versions; which container ran a
  run is no longer kept. Versions are never trimmed: measured at about 2.4 KB a run, some 3.5 MB a
  day per module schedule that runs every minute (tenant and user generators run at most hourly).
  At the first start existing rows move with their ids; only the latest run of each generator
  moves into it, the earlier ones stay in the renamed table `generator_run_moved` for one release
  (`upgrade-012 --finish` drops it with the other renamed generator tables).
  No rolling update across this change
  ([0041](docs/decisions/0041-generators-and-tenant-settings-are-objects.md)).
- **Changed: templates take their content when the run happens.** A template names the object it
  takes its content from and no longer keeps the hash of the content it was given: a run clones
  the content that object has then. If it has none, the run fails with `content.none`; if it was
  deleted, with `template.source_gone`; if the generator's account cannot read it, with
  `rights.denied`; three failures in a row put the generator to rest. Creating or replacing a
  template checks that the generator's account can read the object (`template.source_unreadable`).
  `GET /v1/generators/{id}` shows the content's details only to a caller who may read that object.
  Right after the upgrade, a template whose object still holds the content it was given goes on as
  before; where that object changed or went since, the content it was given is kept for it as a
  `base:TemplateContent` of the kernel (logged), so no run takes other content than before.
- **Changed: new answers on the generator and settings routes.** Changing, deleting or resuming a
  generator and changing its templates wait at most 5 seconds for a run of it in progress and then
  answer `409 generator.running`; these routes, `PUT /v1/tenant/time-zone` and
  `PUT /v1/tenant/search-configs` can also answer `409 tenant.busy` or `409 order.retry`, as
  writes of tokens do. Repeat the request. `GET /v1/generators/{id}/preview` builds the next run's
  operations with the rights of the generator's account, as the run does.
- **Changed: a passing conflict leaves the occurrence open.** A run that meets `lock.held`,
  `lock.expired`, `version.changed`, `order.retry` or `tenant.busy` is no longer logged as
  `conflict`: nothing is written, and a later scheduler pass runs the occurrence while it is still
  the due one. Real failures are logged and counted as before.
- **Fixed: lists, counts and search in a tenant with many hidden objects stay fast.** Postgres
  could decide to read the whole set of hidden objects (the parts below hidden wholes included)
  again for every row when it expected the set to be large or memory to be short: with ten thousand
  hidden objects a list of 100 took a quarter of a second and a count over the type several
  seconds. The set is now built once for each place a query needs it and always looked up through
  a hash, whatever Postgres estimates. It is held in memory, not limited by `work_mem`: measured at
  roughly 300 bytes per hidden object for each place (a query with several branches, such as a
  search, has one per branch), about 30 MB with a hundred thousand hidden objects.
- **Search in the browser:** the header of the UI has a search field. Enter shows the hits of
  `GET /v1/search` instead of tree and detail pane (address `#s=<words>`), each with the icon,
  name, type, description, fields and views of its default view and the snippet with the matches
  marked; "More results" pages with `I3cm-Next`, a click opens the object. `/` focuses the field,
  Escape clears it. Only types with a default view are searched; an empty answer says so and
  offers "Search all types" (`all=true`). Warnings of the answer (an index still being built,
  `search.no_default_view`) show as a short note above the hits. Errors (a refused query, no
  right, search unavailable) show in place, in English and German
  ([ui.md](docs/developer/ui.md#search)).
- **`i3cm-server upgrade-012`: check, complete and finish the upgrade to 0.12.** The migration at
  the start stays; the command reports it ([0044](docs/decisions/0044-upgrade-012-checks-and-completes-the-start-migration.md)).
  Without options it only reads (one read-only transaction, no schema change, nothing written):
  what the start still has to do, modules left out and where they are active, per tenant its state
  and what is left (generators waiting for their move among it), `partsWidened`, `frozenSkipped`,
  rows that could not be moved (`credentials_unmoved`, `generators_unmoved`), profiles whose assignments give other rights than before (`dropped`),
  and `ready`. `--apply` numbers transactions written before they were counted (the numbers of
  the others move: take a new full backup afterwards, backup readers start over), fills the
  history index for old versions, syncs tenants not yet synced and moves the generators the start
  left (with the start's own code), repeatable after an abort;
  `--accept-dropped <tenant>` records the operator's consent; `--finish` links every content file
  into its tenant's place after checking it, then removes the files of the shared layout and drops
  the tables kept for one release: `token_moved`, `invitation_moved` and the four renamed generator
  tables by exact name, generator tables renamed with a time stamp by a strict pattern, nothing
  else. **`--finish` cannot be undone**: only a backup taken before
  brings back what it removes. **`--apply`, `--accept-dropped` and `--finish` need every server of
  the instance stopped**; while they run a server does not start (`upgrade.running`). A run that
  did not do everything exits with the new code 7. See the order of steps in
  [docs/operator/README.md](docs/operator/README.md#upgrading-to-012-with-upgrade-012).
  The first start adds `tenant_sync.report`, `server_instance.alive_secs` and the tables
  `profile_replaced` and `upgrade_accept`. The module sync now keeps its `frozenSkipped` and
  `partsWidened` with the tenant, records a profile it replaced whose earlier rows carried a
  condition, a minus right or a block the new version lacks, and servers record the liveness
  they count with.
- **Fixed: unknown paths answer in the error format again.** On a server with the operator routes
  (`I3CM_OPERATOR_TOKEN` set), every unknown path, under `/v1` and elsewhere, answered an empty
  404; it now answers 404 `request.unknown_path` with a hint, as documented.
- **Fixed: reads of many objects no longer ask for the placements of each object on its own.** A
  batch read (`POST /v1/objects/batch`), a page of an end, of a room's objects and of a list with
  `where` read the placements of all their objects in one query; administrators were slower there
  than in 0.11.3. The answers are unchanged.
- **Fixed: a module query with a limit stops at its limit when its condition reads another type
  of the object.** A condition on an attribute of another type the objects carry (a mail query
  testing the document hash, say) first built the set of every object of that type the caller may
  read, then filtered: more than 14 seconds on a tenant with about 100,000 mails and 150,000
  documents, past the module time limit. Whether the caller may read that type, and whether an
  object is current, is now checked for each row as the query walks the objects in id order, so
  it stops after `limit` hits; lookups by attribute values (`find`) do the same. Results are
  unchanged: an attribute of a type the caller cannot read still counts as absent.
- **Fixed: pages of aspect children are fast again.** To give each child its `pathName`, every
  page read every object of the listing one by one, even an empty page and even a listing too long
  to get path names at all (more than 10,000 entries). In a tenant with about 18,000 items one page
  of 100 took about 5.5 seconds; it now takes about 850 ms. An empty page reads nothing for names,
  a listing over the limit is recognised from one query, and the names of a shorter listing come
  from a few queries for all its objects together. Results and paging are unchanged.

## 0.12.4 (2026-12-09)

- **Changed: earlier versions need the right `history`.** `GET /v1/objects/{id}/versions` and
  `?at=<version>` on an object need `history` on the part read, besides reading it now; parts
  without it are left out, and with none left the answer is 404 `rights.denied` with
  `params.art: "history"`. A role without `history` loses the version list and `?at=` (the
  **Versions** tab shows the error). The current state stays readable. `base:admin` and profiles
  with `*` hold it; `write` does not include it. Modules give `history` in their own profiles
  where their users need versions. The version an object was frozen in is read without it, with
  the rooms and placements of now. Rights for an earlier version are those of now, where the
  object lies now ([0034](docs/decisions/0034-earlier-states-need-history-and-frozen-objects-pin-what-they-point-to.md)).
  While a caller lacks `history` on a part it reads, link changes in the version list show as
  `hidden`.
- **Content and texts at a version:** `GET /v1/objects/{id}/content` and
  `GET /v1/objects/{id}/texts/{textType}` take `?at=` (with `history`) and `?at=&via=&end=`; a
  derived text always comes as it is now.
- **Reading through a frozen object:** `GET /v1/objects/{id}/ends/{end}?at=<version>` lists a
  datum end as it was then (`ends.at_unsupported`, 400, for a lookup end; `version.unknown` for a
  version that is not one of the object's). **Changed:** a datum end of a frozen object now lists
  its objects in their state when it was frozen, each entry with `"at": <frozenVersion>`.
  `GET /v1/objects/{id}?at=<v>&via=<F>&end=<end>` reads such an object in that state without
  `history` on it, one step only, for F's `frozenVersion` (other versions of F need `history` on
  F and on the object); the state is the object's last version committed no later than `v`, its
  rooms and placements those of now. Errors: `object.not_found` (also for an object that did not
  hang at F), `rights.denied` (`params.art: "history"`), `version.unknown`, `via.incomplete`.
- **Pinned entries in views:** below a frozen object an aspect shows the objects at its datum ends
  as nodes `p:<F>:<id>` with `"pinned": true`, `at`, `via` and `end`, in their state when it was
  frozen, without children, files or their last change. Objects over lookup ends show as they
  are now.
- **Frozen objects and module updates:** in the order of an `activate` or `upgrade` hook an
  operation that would fail with `object.frozen` is left out with its `before` hooks and counted;
  the module sync and the activation report `frozenSkipped`. Imprinting at activation skips
  frozen objects.
- **Changed:** `purge-object` refuses a frozen object, and an object with a frozen part, with 409
  `object.frozen`.
- **`partsWidened`:** typecat marks a `@partOf` without `@inheritsRights` as
  `"rightsWidened": true` in the catalog; the module sync lists those references
  (`{"part", "end", "whole", "reference"}`) when a new version of the module reaches a tenant
  (not at its first activation).
- **Rust client:** `get_object_via`, `ends_at`, `get_content_at` and `get_text_at`; `Summary.at`.
- **Agent accounts a module makes (WIT `i3cm:module@0.11.0`):** module code acting as its
  carrier makes an agent account for the person who asks (`create-agent-account`; `origin`
  `module:<module>`, the person its `sponsor`, in a room of the module's tree), hands that person a
  redemption code (`issue-redeem-code`, 1–60 minutes, a token of 90 days), switches the account off
  and on, revokes its tokens, reads its state (`account-info`, `sponsor-of`) and passes it to another
  sponsor in a request of the guardian role (`set-sponsor`). Such an account never grants, has no
  guardian role, and gets nothing from profiles that administer, grant, place, remove or block;
  only the module's carrier and its sponsor make its assignments and memberships
  (`grant.agent_reserved`), also through a group. Only a person's own request with a token (not
  the browser session: `agent.token_required`) makes one; a person sponsors at most 20 per module
  (`agent.module_limit`). Deactivating or deleting the sponsor deactivates it; the kernel records
  who switched it off (`deactivatedBy`), the module switches on only what it switched off, and an
  administrator switches on the rest, never while the sponsor is inactive
  (`agent.sponsor_inactive`). Only the kernel sets `origin` and `deactivatedBy`. A failing writing
  function aborts the order. Components built against 0.10.0 keep running
  (`wit/compat/module-0.10.0.wit`); a component built against 0.11.0 needs this kernel.
  `GET /v1/version` lists `module-agents`. See
  [0040](docs/decisions/0040-modules-make-agent-accounts-for-the-person-who-asks.md).
- **`secretResult` on module operations:** the answer of an operation marked so is never kept; a
  repeat with the same `Idempotency-Key` answers `409 idempotency.secret_result`, and a generator or
  schedule run keeps only a marker. The answer goes out with `Cache-Control: no-store`, also through
  a pane. typecat and the server refuse `secretResult` on a data source, an operation for hooks only
  and an operation behind a pane (`typecat.secret_result`).
- **Tests for filters over a list end and placement rules on foreign types:** a filter such as
  `children.empty()` works in queries, named filters and locks by filter (no events: it is a path),
  and a placement rule may file objects of a module it requires into a room of its own; both were
  already possible and are now covered by tests.
- **Breaking for operators: two images, new names, no volumes in the image.** Each release
  publishes `ghcr.io/i3cm-org/i3cm-kernel` (server and command line) and `ghcr.io/i3cm-org/i3cm-ui`
  (nginx without root on port 8080 with the browser UI, passing the API to `I3CM_KERNEL_URL`), each
  for linux/amd64 and linux/arm64 in one index, tagged with the release tag and signed with cosign.
  0.12.4 also publishes the kernel as `ghcr.io/i3cm-org/i3cm-base:v0.12.4` (same digest, signed),
  the last release under that name. The kernel image no longer declares
  `VOLUME /var/lib/i3cm/modules /var/lib/i3cm/data`: a `docker run` that relied on the anonymous
  volumes must mount named ones before upgrading. Labels name version, revision, source, license,
  `org.i3cm.role` and, on the kernel, `org.i3cm.kernel.features` (the list of `GET /v1/version`).
  The compose files run both images with a read-only root file system, no capabilities,
  `no-new-privileges` and a tmpfs on `/tmp`; the web container of `deploy/compose.ui.yaml` is the
  UI image (container port 8080 instead of 80), built from the checkout: upgrade it with
  `up -d --build`, and check overrides that mount files into `web` or write outside the volumes in
  `server`. The UI image refuses to start when `I3CM_KERNEL_URL` is not scheme, host and port; it
  talks HTTP/1.1 to the kernel and waits up to 90 seconds for an answer. Base images are pinned by
  digest. Every push builds both images, and a CI job runs both that way. See [upgrades](docs/operator/README.md#upgrades) and
  [0036](docs/decisions/0036-two-images-and-mandatory-modules-bring-what-they-require.md).
- **Mandatory modules bring what they require:** every module in the `requires` chain of a
  mandatory module is active wherever that module is, without activation. A module that becomes
  mandatory (or a mandatory module that starts to require another one) is activated by the module
  sync in every existing tenant at the next start, with its chain, its `activate` hooks included; a
  tenant where that fails holds the module and does not keep the others waiting. A module of the
  chain whose requirement is held in a tenant is held there too (`module.requirement_held`); the
  sync takes modules in the order of their `requires`. Activating such a module by hand answers
  `module.active`, withdrawing its install `install.mandatory`. A module active only through the
  chain becomes inactive (hidden, not removed) when the chain drops it.
- **`GET /health?format=json`:** counts for monitoring, still 200 and without a token:
  `{"status": "ok", "failed": n}` (tenants whose last sync failed or left a module held) and, while
  the start's module sync runs, `syncing` with the tenants of that pass done, waiting and failed.
  Plain `GET /health` still answers the text `ok`.
- **`I3CM_SYNC_PARALLEL`:** tenants synced at a time per container, by default as many as the pool
  allows, as before; `I3CM_MODULE_SYNC_SLOTS` is still read when it is not set. A value that is not
  a whole number of at least 1 now stops the start instead of being ignored.
- **Breaking: unsigned packages need a second switch.** `I3CM_ALLOW_DEVELOPMENT` now allows
  development tenants only. Module packages (command line, operator routes, loading at the start),
  worker packages and catalog entries of the source `dev` without a trusted signature are accepted
  only when `I3CM_ALLOW_UNSIGNED_PACKAGES=true` is set as well, with a warning. On an existing
  development instance, unsigned (or foreign-signed) modules and workers that are already installed
  stay out from the first start after the upgrade (`module.untrusted` in `GET /v1/modules`,
  `loadError` in `GET /v1/workers`, their browser files no longer served), and new unsigned
  packages are refused, until the second switch is set; every refusal names both switches.
  `I3CM_ALLOW_UNSIGNED_PACKAGES` without `I3CM_ALLOW_DEVELOPMENT` stops the start and every
  command. See [upgrades](docs/operator/README.md#upgrades) and
  [0037](docs/decisions/0037-unsigned-packages-need-a-second-switch-and-module-code-is-precompiled.md).
- **Development mode later, per tenant, one way:** an existing tenant can be switched to a
  development tenant with `i3cm-server set-development <tenant> --confirm <tenant>` or
  `PUT /v1/operator/tenants/{id}/development` (`{"development": true, "confirm": "<name>"}`), only on
  an instance with `I3CM_ALLOW_DEVELOPMENT=true` and never for the operator tenant. It never goes
  back: `--off`, `"development": false` and `DELETE` answer `tenant.development_one_way`, because
  data written under development mode cannot be trusted as production data. The switch is audited
  (`tenant.development_on`, in the tenant and, through the route, in the operator tenant), syncs the
  modules mandatory in development tenants at once, and shows as `development` and
  `developmentSince` in `GET /v1/operator/tenants` and in `_tenant` of `GET /v1/me`. Unsigned
  packages still need `I3CM_ALLOW_UNSIGNED_PACKAGES` as well. See
  [development tenants](docs/operator/tenants-and-modules.md#development-tenants) and
  [0039](docs/decisions/0039-development-mode-later-per-tenant-and-one-way.md).
- **Built-in key of i3cm-org:** `deploy/keys/i3cm-org.pub` now holds the public ed25519 key of
  i3cm-org, `5a83cb3b5329d7769b722e2c5e60c1b462a4cc4b3fa53591cd30431c05fc57d0`, trusted on every
  instance; operator keys add to it.
- **Precompiled module code:** module code is compiled once and kept in `<modules dir>/.cache`
  (named after the code's SHA-256, the wasmtime version and the kernel version; signed with the
  instance's secret like the worker cache, shared by containers of the same user on one volume),
  so later starts skip the compilation (`module loaded` with `precompiled=true`). A damaged file is
  compiled again, never a start error. `I3CM_WASM_CACHE=off` turns off the caches of module code
  and workers (nothing is read, written or cleaned up). `I3CM_WASM_CACHE_MAX_MB` (default 2048)
  bounds each cache directory in all; above it, the oldest files unused for an hour go at the
  start, files in use stay even above the bound. The cache files now take a stable name and a key
  of their own, so every module and worker compiles once more after the upgrade.
- **Upgrade note, trusted key file:** check `I3CM_TRUSTED_KEYS_FILE` before upgrading. A line that
  is not a key (a stray word, a key of the wrong length) now stops the server start and the
  commands, and so does a file whose last line has no newline. A line `<key> <word>` without `#`,
  which earlier gave an unusable key, is now read as a key bound to the prefix `<word>`: turn such
  words into comments (`<key> # word`). Replace the file by renaming a complete copy over it.
- **Command line for scripts and controllers:** `init-tenant`, `create-token`, `invite`, `module
  install` and `worker install` each write an audit line (`function` `cli`, tool `cli:<user>`, never
  the secret; installations in the operator tenant). `init-tenant` and `create-token` take
  `--label`; a label, also one given to `POST /v1/tokens`, has at most 200 characters and no
  control characters (`token.bad_label`). `init-tenant` names the start token's id (`token_id`).
  `--json` answers with one JSON object, errors included, also for a call that cannot be parsed
  (`usage`); `upload-key` and `health` answer JSON with it too. An installation whose audit line
  cannot be written stays done and says so (`auditFailed`). Exit codes are fixed: 2 wrong call or input, 3 exists already
  (`init-tenant` of an existing tenant changes nothing), 4 not found, 5 database not configured or
  not reachable, 6 refused (untrusted package, a package that is both a module and a worker
  package, development not allowed), 1 anything else. Scripts
  that treated every non-zero code alike are not affected; `create-token` without `--out` now also
  prints `id: …` on stderr. Features `cli-audit`, `cli-json`
  ([0038](docs/decisions/0038-command-line-and-controller-contract.md)).
- **`I3CM_DATABASE_URL_FILE`** (`--db-file`): the database URL from a file, so the password is not
  in the container's environment; both set stops the command (exit code 5). Feature `db-url-file`.
- **Transactions name their token:** every transaction of an order, of the operator routes and of a
  host's controller records the token's id and label (`txn.token_id`, `txn.token_label`, new
  columns filled from the next start). Feature `audit-token`.
- **Long poll for controllers:** `GET /v1/operator/hosts/me/events?after=<generation>&wait=60`
  answers as soon as the desired state changes, or with `changed: false` after the wait. Feature
  `events`.
- **Host reports audited for changes of trust:** a report naming other trusted lists, or another
  kind of runtime, mode or development flag than the previous one, writes `host.trust_changed` or
  `host.runtime_changed` in the operator tenant. Feature `host-trust-audit`.
- **Trusted keys bound to a name prefix:** a line `<key> <prefix>` in `I3CM_TRUSTED_KEYS_FILE`
  trusts the key only for module and worker packages whose name is the prefix or continues it after
  a separator (`acme` covers `acme-x`, never `acmeevil`; refused otherwise as `package.untrusted`; an
  instance that allows unsigned packages accepts it with a warning). A malformed line in the file now stops the
  command instead of being taken as a key. The file is read at every check, so installations
  through the operator surface use a changed file without a restart (a file that cannot be read
  there answers 500 `operator.trust_unreadable`); a removed key stops nothing already loaded until
  the next start. Features `keys-by-prefix`, `keys-reload`.
- **Tokens and invitations are objects:** every token (bearer token, device, operator session,
  provisional token of the bridge or of a controller's renewal) is a `base:Token`, every invitation
  (device invitation, agent invitation, claim) a `base:Invitation`, in the park room of `base`.
  Issuing, revoking, redeeming and acknowledging write versions with a commit number; an order that
  writes one answers `base.managed`; `base:admin` reads them through the object API. Each object
  carries the hash of its secret (`hash`), never the secret; the kernel's index of hashes
  (`token_hash`) is derived from the objects, rebuilt at every start and with
  `i3cm-server repair token-hash`, so a tenant restored whole under its id lets its tokens in
  again. The last use and the attempts after an agent invitation was used are not versions
  (`token_use`, `invitation_attempt`). Routes and answers are unchanged, except that issuing,
  revoking and redeeming now wait for the tenant's write turn and can answer `409 tenant.busy` or
  `409 order.retry`. Existing rows move at the first start; no rolling update across this change
  ([0035](docs/decisions/0035-tokens-and-invitations-are-objects.md)).
- **`i3cm-text` as a component:** the crate builds and is tested as `wasm32-wasip2`;
  `make test-text-wasm` (part of `make test` and CI) runs its tests on the kernel's wasm engine
  (`crates/i3cm-wasm/examples/wasi-run.rs` as the cargo runner). The drones' tests for `mdplain`
  and HTML to Markdown are its acceptance set (`crates/i3cm-text/tests/acceptance.rs`).
- **`pack.foreign_dependency`:** `pack.mjs` warns about every git source of a module's code
  (the `Cargo.toml` files and cargo configurations under `ops/`, the repo's workspace manifest)
  that is not `https://github.com/i3cm-org/i3cm-base` pinned to a commit or a tag (file and line
  on stderr, `warnings` in the result); it still packs. typecat now depends on `smol-toml`
  ([0021](docs/decisions/0021-products-depend-only-on-the-kernel.md)).

## 0.12.3 (2026-12-08)

- **Catalog and installs through objects:** the controller of a host writes the catalog of each
  source (`PUT /v1/operator/registry/{source}`, `listVersion`, missing entries become withdrawn,
  older lists `registry.stale_list`, other bytes for a known version `registry.bad_entry`) as
  `base:RegistryEntry` objects in the operator tenant; a person with `base:operator` offers entries
  (`PATCH /v1/operator/registry/{source}/{name}/{version}`, or all at once with
  `I3CM_REGISTRY_OFFER_DEFAULT=all`) and resets a source (`DELETE /v1/operator/registry/{source}`);
  every tenant reads what is offered (`GET /v1/registry`, `nothing_offered` when empty). Tenant
  administrators and accounts holding the new profile `base:installer` at the root (assigned only
  by an administrator) request modules (`POST`, `GET`, `DELETE /v1/installs`), as `base:Install`
  objects the kernel checks (`install.not_offered`, `install.withdrawn`, `install.exists`,
  `install.version_conflict`, `install.requires`, `install.not_installable`). Without a version the
  one on the instance, else the newest release; never a pre-release unless named. A package
  already on the instance is active at once; for a new one the controller fetches at any time, and
  the restart happens only within the host's restart window or within 24 hours after the
  operator's `confirmRestart` (`install.window_closed`), at most 3 new packages per tenant a day
  (`install.rate`), one fetch and one restart for all tenants that asked; the module sync activates
  it after the restart. The host's desired state lists these installs with a `restartAllowed` per
  install; the first host that moves an install serves it (`install.other_host`).
  `GET /v1/operator/installs` lists every tenant's installs for the operator. Active and mandatory
  installs are not taken back (`install.active`, `install.mandatory`). Feature `install-objects`
  ([0033](docs/decisions/0033-catalog-and-installs-through-objects.md)).
- **`i3cm` mount:** `/_registry/<name>/` (a file per offered version and `latest`) and
  `/_installed/<name>`; `mv _registry/<m> _installed/<m>[@<version>]` installs, `rm
  _installed/<m>` takes an install back, refusals go to `/.i3cm-errors`.
- **Operator tenant and `base:operator`:** `i3cm-server init-tenant <name> --operator` creates the
  one operator tenant of an instance (a second one: `operator.exists`); its first person holds
  `base:admin` and `base:operator`. The profile is assigned only there, at the root, to person
  accounts, by a holder (`grant.reserved`), and its last assignment does not end
  (`operator.last`). It gives no rights on objects. Existing instances get the new columns at the
  next start and have no operator tenant until the operator creates one; do not run older servers
  beside the new ones once it exists
  ([0028](docs/decisions/0028-one-operator-tenant-and-operator-sessions.md)). A tenant whose
  creation fails half-way is removed again.
- **Operator routes for people:** `POST` and `DELETE /v1/operator/session`, `GET` and
  `POST /v1/operator/tenants`, `POST /v1/operator/tenants/{id}/claim` and
  `GET /v1/operator/ui/pages` take a person holding `base:operator` with their own token or an
  operator session, and the operator secret where it is set; they work without
  `I3CM_OPERATOR_TOKEN`. A session lasts 30 minutes, never longer than the token it was opened
  with, ends when that token is revoked, and counts only at these routes (401
  `auth.operator_session` elsewhere); at most five are open per person. The device cookie, and
  tokens issued through it, are refused with 401 `operator.session_required`. Opening and ending a
  session, creating a tenant, a new claim and listing the tenants are audited in the operator
  tenant, and in the tenant acted in (`operator:<login>`).
- **Changed:** a tenant token at `GET /v1/operator/ui/pages` now answers 404 `rights.denied`
  instead of 401, and the route exists without `I3CM_OPERATOR_TOKEN`.
- **Tenants with a claim:** `POST /v1/operator/tenants` (`{"name", "adminLogin", "adminClaim",
  "timeZone"?}`) creates a tenant without any secret passing through the operator; the future
  administrator makes the secret with `i3cm claim new --out FILE` and redeems it with
  `POST /v1/invitations/redeem` once within 7 days. Failures answer 409 `claim.invalid`; a bad or
  reused hash 400 `claim.bad_hash`. A tenant nobody claimed gets a new claim with
  `POST /v1/operator/tenants/{id}/claim` or `i3cm-server new-claim <tenant> <hash>`
  (`claim.redeemed` once claimed).
- **Changed:** redeeming a secret that is not an invitation (`inv_…`) answers 409 `claim.invalid`
  instead of 401 `invitation.unknown`.
- **Single-user installation over local HTTP:** with `I3CM_PUBLIC_URL=http://localhost[:port]` (or
  `http://127.0.0.1`) the device cookie goes without `Secure` in every tenant, and a sign-in by the
  cookie, and every redeem, counts only with a local `Host` header and from an allowed peer
  (`I3CM_SOLO_PEERS`; without it loopback outside a container, nothing inside one), else 403
  `signin.not_local`. Token requests are unaffected; the server warns at start that it does not
  bind to loopback itself, and in a container without `I3CM_SOLO_PEERS` that browser sign-in is
  refused.
- **Command line:** `--out FILE` on `init-tenant`, `create-token` and `invite` writes the secret to a
  new file with mode 0600 (through a temporary file beside it) and prints none of it; an existing
  file is never overwritten, and a failed command leaves nothing behind. `module install` and
  `worker install` of the same package (same bytes, signature and version name) with all files in
  place end with 0 and say `unchanged` (`"unchanged": true`).

- **Hosts and deployments:** the operator tenant holds `base:Host` (a machine running drones, with
  its controller's agent account) and `base:Deployment` (one drone of one tenant on one host), in the
  park room of `base`, written only through `/v1/operator/hosts…` and `/v1/operator/deployments…`
  (409 `base.managed` for orders); every change is audited and raises the generation of the
  desired state. Activating a module with drone forms requests a deployment per form, with a drone
  account `drone:<module>:<form>` in the tenant; only a person with `base:operator` approves it
  (`approved`, `stopped`; `running` after the first acknowledged token). The controller's account
  reads its host's desired state (`GET /v1/operator/hosts/me/desired`, format 1), holds its lock
  (`PUT …/me/lock`, 409 `host.locked`), reports (`POST …/me/report`) and renews its own token once
  a day (`POST …/me/token/renew`; the old one ends at the first use of the new one); no profile,
  group or token can be given to it by others (404 `grant.reserved`), and it is not deleted (409
  `host.active`). Each controller step checks under the host's lock that its token and account are
  still current. An approved or running deployment keeps its drone account and tenant, and its drone
  gets no new token from the tenant (409 `deployment.active`); a deployment not running whose drone
  account was deleted gets a new one when approved
  ([0029](docs/decisions/0029-hosts-deployments-and-a-bridge-with-acknowledgement.md)).
- **Bridge for drone tokens:** `POST /v1/operator/hosts/me/deployments/{id}/token` with a reason
  (`start`, `due`, `replace`, `recover`) that must fit the state the kernel keeps (409
  `bridge.reason_mismatch`) issues a provisional token in the drone's tenant; the drone's old tokens
  stay valid until the new one is acknowledged (`…/token/ack` or the drone's first sign-in with it).
  A repeat with the same reason while it is provisional replaces it (at most 5 times, 429
  `bridge.retry_limit`); it lapses unacknowledged after 10 minutes; at most 6 acknowledged tokens per
  deployment in 24 hours (429 `bridge.cap`, `I3CM_BRIDGE_TOKENS_PER_DAY`), and at most twice as many
  issued. Audited on both sides in one transaction, the token
  in neither. `POST /v1/operator/hosts/{id}/account` replaces a host's controller account and ends
  the tokens of its drones.
- **Drone forms of modules:** a package may carry `drones.json` (drone manifest schema, format 2),
  the same section in `module.json` under `drones`; `pack.mjs` takes it from `i3cm/drones.json`. The
  kernel checks it at install and load (`module.drones_invalid`).
- **Features:** `GET /v1/version` names `features` (`agent-invitations`, `agent-panes`, `cli-out`,
  `host-objects`, `install-objects`, `operator-tenant`, `solo-http`, `ui-pages`).
- **View providers for default views:** `@defaultView({ …, provider: "op" })` names a data-source
  operation of the type's module that assembles display values and fields from other attributes
  and linked objects. The kernel calls it once per type with the objects of a request that are not
  cached (`POST /v1/objects/default-views`, `GET /v1/objects/{id}/default-views`, the search hits),
  in the caller's identity and read only, within 2 s for the whole request, at most a quarter of
  the database pool at once, with 64 MiB of memory. Its values fill the name and description
  messages (masked like attributes); its fields come as `fields: [{"key", "label", "value"}]`,
  labelled by `<ns>-<Type>--field-<key>`. When it fails, writes, answers badly or runs out of
  time, the entry is the declared view and `provider.state` says `failed` or `timeout`, with the
  kernel's `error` and, for the module's own error, `moduleError`. Answers are reused per caller
  and rights for at most 60 s (failures 30 s) while nothing is committed in the tenant.
  `views=declared` skips the providers (`skipped`). typecat and the server refuse a provider that
  is no data source of the module (`defaultView.provider_unknown`,
  `defaultView.provider_not_data_source`). No new WIT function; the example module's
  `example:Note` shows the title of the note above it and the number of notes below it
  ([0031](docs/decisions/0031-view-providers-assemble-default-views-with-the-callers-rights.md)).
- **Changed:** every entry of the default views carries `fields` (`[]` without a provider) and
  `provider` (`null` without one).
- **Changed:** every order with `hide` or `unhide` now takes a number of its tenant's sequence,
  also when it changes nothing (hiding a hidden object, showing a visible one). The number is the
  order's `txn`; it is no version of the object (`_version` and `ETag` stay), so versions written
  afterwards may skip it. Answers kept while the tenant is unchanged (view providers) start
  afresh.
- **Changed:** module code that computes without calling the host gives its thread back at every
  10 ms tick until its deadline, instead of holding it until the deadline traps.

- **Operations only a request starts:** an operation declared `directOnly: true` runs only when an
  account starts it with a request of its own (`POST /v1/modules/{m}/ops/{op}`, a function at a
  node); module code calling it (also its own module, also after
  `impersonate`), hooks, schedules and generators get 409 `operation.direct_only`.
  `humanOnly: true` also needs a person: agent accounts, drones and module carriers get 409
  `operation.human_only`. The device cookie and tokens made in a browser session count as the
  person here. typecat refuses such an operation as `hookOnly`, as a hook's or a schedule's operation
  (`typecat.direct_only_hook`, `typecat.direct_only_schedule`); the server checks the same at load
  (`operation.direct_only`)
  ([0030](docs/decisions/0030-direct-operations-and-agent-panes-through-their-module.md)).
- **Panes of agents:** a module declares `export const pane = { type, show, keys }` (a type of
  its own with exactly one reference to `base:AgentAccount`, two `directOnly` or `humanOnly`
  operations; typecat `pane.bad_type`, `pane.agent_ref`, `pane.unknown_operation`,
  `pane.not_direct`). The agent registers its pane: only a link the agent account wrote itself
  counts. `GET /v1/agents/{a}/pane` runs `show` with `read` on the agent's pane object,
  `POST /v1/agents/{a}/pane/keys` (`{"keys", "enter"?}`, at most 1,024 characters,
  `pane.keys_too_long`) runs `keys` with `write` on it, both in the caller's identity and with
  the object looked up again inside the operation's order. Typing refuses the device cookie and
  tokens made in a browser session (403 `pane.token_required`). The two operations run only from
  these routes (409 `operation.pane_only` elsewhere). Every input stands word for word in the
  audit trail (`pane.keys`); a snapshot leaves a line without content (`pane.show`), written
  before it is taken, at most one a minute per caller and agent. Without a readable pane object
  `pane.no_provider` (404), with several `pane.ambiguous` (409). Command line:
  `i3cm showpane <agent-account-id>`, `i3cm sendkeys <agent-account-id> [--enter] [--] <input>|-`
  (`-` reads standard input).
- **Agents a person invites:** a person holding the new profile `base:agentInviter` invites agents
  of their own with `POST /v1/agent-invitations` (`label`, `mode` `own` or `read`, `ttlMinutes`
  1–60, `tokenDays` 1–365, `invitation.ttl` otherwise) and redeems the secret once with
  `POST /v1/invitations/redeem` for a bearer token. The agent gets a copy of the person's rights at
  that moment (`base:Assignment` with `origin` `agentCopy`), never `grant`, a guardian role,
  `base:admin`, `base:operator`, `base:installer`, `base:agentInviter`, `base:backupReader` or a
  profile that carries `grant`; blocks on the person act on it. Read mode puts `mask: "read"` on
  the assignments and allows only data sources. The person lists, shortens, adds to, renews,
  revokes and reactivates (`GET /v1/agent-invitations`, `/{id}/assignments`, `/{id}/renew`,
  `DELETE /{id}`, `/{id}/reactivate`); a tenant administrator lists a person's agents with
  `GET /v1/agent-invitations?person=<id>`; `copyWider` says when the agent holds more than the
  person does now. At most 20 agents per person that are not revoked (`agent.limit`). Delegated
  accounts are refused at every route under tokens, devices, invitations, assignments, drones,
  workers, installations, generators, settings, operator, hosts, deployments and backup, at
  registry writes, module activation and typing into a pane; they never join a group, never break
  someone else's lock, take a lock only with the right it protects, and module code acting for
  them creates no assignment, membership or token. Deactivating or deleting the person deactivates their
  agents (deleting also ends their copied assignments; the record says `personDeleted`).
  New: `base:AgentAccount.sponsor`, the kernel-written `base:Delegation`, `base:Assignment.mask`
  and `.origin`, `read_only` in `room_grant`; the module sync warns about agents whose copied profile gained `grant`; the frame lists the page
  `invite-agent` for holders of the profile. typecat warns with `operation.grants_without_human`
  about an operation that impersonates a granting carrier without `humanOnly`. New errors:
  `agent.bad_label`, `agent.bad_mode`, `assignment.bad_mask`, `agent.read_only`,
  `agent.token_expired`, `agent.inactive`, `agent.sponsor_inactive`, `agent.limit`,
  `invitation.inactive` for agents
  ([0032](docs/decisions/0032-agents-a-person-invites-get-a-copy-of-their-rights.md)).
- **Changed:** an assignment created in an order of module code (also a hook inside a plain
  request's order) carries `origin` `module:<m>`; `origin` is set only by the kernel
  (`base.managed`).
- **Changed:** `POST /v1/assignments` takes `"mask": "read"`, and `GET /v1/assignments` names
  `mask` and `origin`. An assignment of an agent a person invited is made or ended only by that
  person, a tenant administrator or the kernel; anyone else gets `rights.denied`.
- **Changed:** `txn` and `txn_audit` get the column `on_behalf_of` (the person an invited agent
  acts for); a backup that copies `txn` rows should carry it, and a restore must accept rows
  without it.
- **Changed:** an administrator's `GET /v1/invitations` also lists agent invitations.
- **Changed:** deleting a person keeps `base:AgentAccount.sponsor` and `base:Delegation.person`
  pointing at the deleted account.

## 0.12.2 (2026-12-08)

- **Hidden objects:** the right kind `hide` (on types and rooms like `freeze`) lets a caller hide
  an object with the order operation `{"op": "hide", "id", "reason"?}` and show it again with
  `{"op": "unhide", "id"}`, also in the order that creates it, also on frozen objects and as a
  carrier with `impersonate`. Hiding makes no version: `_version` and the `ETag` stay as they
  are. The object carries `hidden: {at, by, onBehalfOf, reason}` and each change writes an audit
  line. Parts take the hidden state of their whole (computed, so also parts added later, up to
  sixteen levels down); showing such a part alone is 409 `hide.inherited`. A caller who may not
  hide the object meets it as if it could not read it, on the read and write paths of the API
  and module code (objects, content, texts, versions, lists, queries, named filters, counts,
  ends, rooms, search, default views, views and FUSE, `grep`, locks, writes in orders, events,
  `may`). A caller who may hide it reads it by id (also by its path in a view) and in lists only
  with `?hidden=true`; `_hidden` is a query attribute for callers with `hide`. Showing an object
  again writes `enter` events; hiding writes no `leave`. Hooks `on: "hide"` and `on: "unhide"`.
  New errors `hide.structural`, `hide.inherited`, `query.hidden_needs_right`,
  `path.hidden_in_catalog`. Tenants without hidden objects pay no extra query; the schema gets
  the table `object_hidden`.
- **Behaviour change: `*` includes `hide`.** Existing profiles with `*` (and `base:admin`) gain
  `hide`, so their holders may hide objects and see hidden ones by id and with `?hidden=true`.

- **Settings per person and module:** a module declares one subtype of `base:PersonSettings`; each
  person's settings are an object of it in the person's personal room, a room outside the tree
  made by the first `PUT /v1/settings/{module}`, where the kernel assigns `base:self`.
  `GET /v1/settings`, `GET`/`PUT /v1/settings/{module}` are shorthands (`PUT` updates the named
  values, `null` clears one, in one transaction that leaves nothing behind when refused; writes of
  one person take turns); the object API, lists, views and the mount work as for any object, for
  tenant administrators too. Nobody else reaches the room: not the tenant administrator, the
  guardian role, rights at the root or the park routes; a block at the root does not cover it.
  Module code sees a person's settings only of its own module, and hooks of a module do not run
  on other modules' settings. Only settings lie there, one per module
  (`personal.type_not_allowed`, `settings.exists`); assignments there are reserved; nothing is
  placed or linked as a part across its boundary (`room.park_boundary`); others writing there get
  `rights.denied`. A module profile or carrier does not hold `base:self` (`profile.reserved`).
  Agents and drones have none (`settings.not_person`). The room and the settings end with the
  account, also when it goes as a part of another object; `purge-object` on the account removes
  them for good.
- **Deleting an object whose part is an account** ends that account's assignments as well (they
  were left without their holder).
- **Configuration of a module:** a module declares one subtype of `base:ModuleConfig`; the tenant
  holds at most one live object of it (`config.exists`, also for two orders at once), read with
  `GET /v1/modules/{module}/config`. `colorScheme` links the chosen color scheme; deleting the
  target ends the link. typecat and the server refuse a second subtype in one module
  (`settings.multiple`, `config.multiple`). Where a tenant already holds two configurations of a
  type, the server starts, does not enforce one per tenant for that type, and warns at every start
  with the tenant and the type until all but one are deleted.
- **Start color:** `export const color = { start: 7 }` in `module.ts` (an integer from 0,
  `color.bad_start`); the catalog carries it, `GET /v1/modules` reports `color.start` (0 when not
  given) with `settingsType` and `configType`.
- **Profiles say who they are for:** `assign` (`person` by default, `account`, `data`) in
  `module.ts`, checked (`profile.bad_assign`), reported by `GET /v1/profiles`.
- **Example module:** a settings type, a configuration type with a hook on its color scheme, the
  profile `configurator`, `color.start` 7 and the operations `peekSettings` and `mySettings` (0.10
  build).
- **Placement rules and assurances:** a module declares `placements` (put objects into rooms, or
  hang a room under another one, while an attribute has given values or a data end is linked) and
  `assurances` (`requires`: a room end lies inside the object's room; `profile` with `excludes`:
  nobody who holds the profile in the object's room or below it holds a profile of the module at
  the excluded room, below it or above it up to the module's room) in `module.ts`. A module with
  rules needs a carrier. The kernel evaluates the rules at the end of every order, as the module's
  first carrier, after the hooks and before the `commit` hooks, and re-evaluates the objects
  reaching a far object whose second end (`end.end2`) the order changed; then it checks the
  assurances of what the order touched, under the tenant's room tree lock. Errors
  `placement.denied`, `placement.no_target`, `placement.last_room`, `placement.owned` (`remove` on
  a rule's placement), `assurance.violated`; they leave out ids the caller may not read. The
  object view names a rule's placement with `origin` `rule`; `sameRoomsAs` does not copy it. The
  order's result counts placements of rules and parts in `movements`; `GET /v1/metrics` in
  `placementMovements`.
- **Room ends belong to the module:** the ends a rule or assurance reads rooms from are linked,
  unlinked, or their room deleted, only by the declaring module's code acting as its carrier
  (`impersonate`); everyone else, a tenant administrator and a token of the carrier's account
  included, gets `placement.end_reserved`. `POST /v1/tokens` issues no token for a module's
  carrier (`token.carrier_account`). Operators repair a wrong end with
  `i3cm-server repair room-end` (an order with `function` `repair` and an audit line; it checks
  the room, the park boundary and the room tree itself).
- **Changed rules are applied to the stock:** each tenant records a hash of the rules, assurances
  and rooms it applied (`base:Module.rulesHash`, written only by a completed rules run). On activation, and in the module sync after an update (also one that drops
  all rules), the kernel runs a module's rules over the tenant's objects in batches of 1,000 (each
  its own order, each under the sync lock): placements of old rules first, then the new ones, then
  the assurances. Until then the module's operations and writers of its types and of the types its
  rules look at answer `module.upgrade_pending`, and the tenant's sync record stays incomplete, so
  an interrupted run starts over at the next start or retry; while a tenant's stock breaks an
  assurance, the module stays held there (`module.assurance_failed`) without holding up other
  tenants.
- **Lifecycle hooks in sections:** an `activate` or `upgrade` hook may answer
  `{"more": true, "state": …}`; the kernel commits and calls it again in an order of its own with
  `state` (at most 1 MiB) and `section` (1 for the second call), until it ends (at most 10,000
  calls). A restart continues from the last state; a hook no longer declared fails with
  `module.section_hook_gone`, a newer version starts its hooks afresh.
- **typecat** checks placement rules and assurances (`placement.bad_name`,
  `placement.trigger_not_datum`, `placement.bad_target`, `placement.no_fallback`,
  `assurance.bad_reference`, `assurance.broken_by_profile`, `assurance.broken_by_rule`) and warns
  about `placement.into_block`, `placement.no_carrier_right` and `profile.user_moves`.
- **Operators:** a module version that adds or changes rules runs them over each tenant's stock at
  its first sync; until then the module answers `module.upgrade_pending` in that tenant. Schema:
  a new column `sections` on `module_version`, migrated at start.
- **QR codes:** `POST /v1/qr` answers a QR code as SVG for a text (`{"text", "ecLevel"?}`) or a
  SEPA credit transfer (`{"girocode": {...}}`, the payload of the EPC guidelines EPC069-12
  version 002, known as EPC QR code or GiroCode): IBAN and RF creditor reference with checked check digits, amount
  in euros with at most two decimals, at most 331 bytes, level M; bad fields answer `qr.bad_iban`,
  `qr.bad_amount`, `qr.bad_reference`, … Any signed-in account, no side effects. Module code calls
  `qr(request)` in WIT `i3cm:module@0.10.0`; components built against 0.9.0 and older keep running
  (`wit/compat/module-0.9.0.wit`). The QR symbol is drawn by the crate `qrcode`
  ([0027](docs/decisions/0027-qr-codes-from-a-library-with-our-own-epc-payload.md)).
- **Create like another object:** `create` (in orders, module code and `POST /v1/objects`) takes
  `sameRoomsAs` (`"<id>"` or `{"of", "fallback"}`) and `sameWholeAs`: the new object lies in the
  rooms the model object lies in of its own (`create` checked in each, else the fallback room,
  else 409 `create.no_rooms`) and becomes a part of its whole (or each whole), with the caller's
  rights; `sameWholeAs` alone creates where a create without `room` does. Errors never name those
  rooms or the whole: end-state violations at them are left out and counted in `params.unnamed`.
  New errors (400) `create.room_and_same_rooms`, `create.no_part_reference`, `create.one_room`.
- **WIT `i3cm:module@0.10.0`:** `may` takes a third parameter, a fallback room (an id or a room
  path of the module). Components built against 0.9.0 and older keep running, with the meaning of
  `may` they were built for.
- **`person-settings` in WIT `i3cm:module@0.10.0`:** module code reads the settings of the person
  who made the request, for its own module only (version 0 and `{}` before the first write);
  `settings.not_person` for agents, drones and carriers after `impersonate`,
  `settings.not_requested` in schedules and generators.
- **Changed meaning of `may(id, "create@ns:Type")` in WIT 0.10.0** (also `create@A+B`): on an object
  that is not a room it answers whether a `create` with `sameRoomsAs` and `sameWholeAs` of that
  object would succeed: create in each room the object lies in of its own (else the fallback room;
  without one, `false`), and write on each whole, which is not frozen and stays within the depth
  limit. Before, it asked whether the type may be created in all rooms the object lies in, those
  through a whole included. On a room it now also answers when the identity cannot read the room,
  as an order does. Components built against 0.9.0 and older keep the old meaning; rebuild against
  0.10.0 for the new one.
- **Parts of the same type** (a task in a task) nest at most four levels below the topmost whole
  of that type (the depth to which rights are inherited); a deeper link is refused with 409
  `partOf.too_deep`. Existing deeper chains stay; only new links are checked.
- **Named filters with paths from module code:** a `query` whose `where` is one named filter of
  the catalog alone may follow references as the catalog declares it; other expressions keep the
  restriction (`query.path_not_allowed`).
- **Placements in the view:** `GET /v1/objects/{id}` (and `get` in module code) names per readable
  room the origin of the placement in `placements: [{room, origin}]` (`own` or `whole`); `rooms`
  stays.
- **`pathName` in the aspect API:** `children`, `entry` and the index (`_pathName` in the front
  matter) name the entry as the file system shows it, collisions resolved (`Plan ~2`); an index
  read without `name` links from that name.
- **`GET /v1/rooms/{id}/objects`** pages with `I3cm-Next` like the other lists.
- **Operators:** the server creates the database functions `i3cm_placements` and
  `i3cm_placements_at` at the start; the older `i3cm_state` functions stay for servers of the
  previous version.

- **Modules as objects:** every active module (`base` and the mandatory ones included) is an object
  `base:Module` (`name`, `version`, `packageSha256`, `mandatory`, `rulesHash`, link `park` to its
  park room), every profile a `base:Profile` (`name`, `guardian`, `includes`, `rights`, link
  `module`), both in the park room of `base`; the declared rooms and the carriers of a module carry
  `base:Registered` (`key` `<module>:<path>` or the carrier's name `<module>:<name>`, link
  `module`; the park room carries none). Activation,
  tenant setup and the module sync write them in the same transaction as the kernel's own records,
  which stay what the kernel works from; an upgrade updates the same objects. Only the module sync
  writes these types (`base.managed`, 409), and only it deletes, places, removes or moves a
  registered room or carrier. A carrier named like a declared room path (`carrier.name_taken`) and
  a module type that brings one of these types (`type.brings_managed`) are refused at load.
  `base:admin` reads them through the object API (a right on the three types in the park room of
  `base`). Existing tenants get them at the first sync after the upgrade. Modules cannot derive
  from them.
- **Activation** assigns the carriers' profiles as the kernel, like the module sync: a carrier
  profile with rights in the module's park room no longer refuses the activation with
  `grant.beyond_own`.

- **Modules mandatory in development tenants:** `mandatory: "development"` in `module.ts` makes a
  module active in every development tenant (from its creation, or after the next module sync for
  an existing one) and in no other tenant; it needs `developmentOnly: true` as well
  (`typecat.mandatory`). `typecat` writes the word into the catalog, and `GET /v1/modules` gives
  `mandatory` as `true`, `false` or `"development"`. Kernels before 0.12.2 refuse to install such a
  package.
- **Smallest kernel version:** `minKernel: "0.12.2"` in `module.ts` names the oldest kernel a module
  runs on (`typecat.min_kernel` unless `MAJOR.MINOR.PATCH`). An older kernel refuses to install the
  package (`module.kernel_too_old`) and leaves the module out at start, with the modules that
  require it, instead of stopping. A module part the kernel can parse but not read
  (`module.bad_part`, for instance one made for a later kernel) is left out the same way; a damaged
  file still stops the start. Before going back to an earlier kernel, remove modules with
  `mandatory: "development"` from the modules directory.
- **Bundled modules from published packages:** `deploy/modules.lock.json` names published packages
  with version, SHA-256 and URL; the image build fetches them, checks them and unpacks them next to
  the modules still kept in `deploy/modules` (`tasks`, `dms` and `office` until they have published
  packages; the lock is empty for now). A wrong checksum stops the build. `pack` writes the
  package's version into `module.json` when `module.ts` declares none.
- **A bundled module replaces a lower version the operator installed:** at start, a module the
  operator installed is replaced by the image's when the image brings a higher version (semantic
  versioning, `0.3.1` < `0.4.0-pre.2` < `0.4.0`); the log warns with both versions. The same or a
  higher version stays; a lower one cannot be kept against the image. Bundling and installing take
  a lock on the modules directory (`.lock`). `GET /v1/modules` gives a module loaded from the image the version it
  declares, not that of a package installed earlier.
- **Source checks at the same time:** at most 2 checks (`POST /v1/catalog/check`) run at once per
  tenant and 4 per instance; one more is answered with `429 check.busy`.
- **`@i3cm/ui` for tool pages:** module code imports `packages`, `fromCheckApi`, `positionOf`,
  `modeOf`, `languageOf` and `referenceSnippet` from `@i3cm/ui`, and the declarations type the
  frame's `<base-code-editor>`, `<base-diagram>` and `<base-issue-list>`. The editor's background is
  the CSS variable `--ce-bg`, part of its contract.

- **Default views:** a type declares how its objects show in mixed lists: `@defaultView({ icon,
  iconRule?, views? })` and `@iconWeight(n)` in the type, the description as the Markdown message
  `<ns>-<Type>--view-description`, icons as SVG files in `i3cm/ui/icons/` (checked by `typecat`
  against an allowlist: `icon.*`; carried in the catalog and the package; served without a token
  under `/v1/ui/modules/<ns>/icons/`). An aspect may give its own icon per type (`icons`) and its
  own description. `GET /v1/objects/{id}/default-views` and `POST /v1/objects/default-views` (at
  most 200 ids) return per readable type an entry with icon, display name, description (attribute
  values masked, so only the message carries mark-up) and the views that would show the object;
  `all=true` adds the other readable types in the general view. The number of queries does not grow
  with the number of objects. The base brings default views for rooms, persons, companies, groups,
  accounts and memberships. `i3cm default-views` and `i3cm search` on the command line;
  `renderDescription` in the UI library.
- **Behaviour change of `GET /v1/search`:** without `all=true` the search counts only the index
  rows of types with a default view (or of their supertype parts carried by such a type). A word
  found only in a type without a default view is no longer found, `total` drops accordingly, and
  `types=` naming only types without one finds nothing, with the warning
  `search.no_default_view`. Pass `all=true` for the earlier behaviour. Module code (`search` in the
  host interface) keeps it: there `all` defaults to `true`. Module authors: give every type whose
  content should be found a default view. Hits now carry `defaultViews`.
- **SVG files of the modules' UI** are served with `Content-Security-Policy: default-src 'none';
  sandbox`; icons only from the catalog, checked by the server too, with an `ETag`.

## 0.12.1 (2026-12-08)

- **Published image:** a release tag builds the server image and publishes it as
  `ghcr.io/i3cm-org/i3cm-base:<version>`, signed with cosign (`cosign.pub` in the repository),
  with a GitHub release.
- **Generators no longer rest over passing conflicts:** a run that meets `lock.held`,
  `lock.expired`, `version.changed`, `order.retry` or `tenant.busy` is logged as `conflict` and
  does not count toward the three failures that put a generator to rest. Occurrences of a module that
  is not installed or not active in the tenant are logged as `skipped` instead of failed (no
  notice), and the module's schedules are kept until it is back.
- **`i3cm studio load`** creates new source files in the module's room instead of the root room, so
  a developer with rights only in the room `studio` can load new files.
- **Pages per level:** a module declares its browser pages in `module.ts` (`pages`: name, level,
  title, optional `titleKey` and `requires`), checked by `typecat` and the server.
  `GET /v1/ui/pages` lists the pages a caller may see (with `ETag`), `GET /v1/operator/ui/pages`
  the modules' operator pages. A page names profiles and
  types only of its own module, of `base` or of a module it requires; a module whose pages fail the
  server's check is left out at the start, the others load.
- **Full-text search:** `GET /v1/search` searches the display names, the attributes marked
  `@searchable` and the texts (not those marked `@noSearch`) of every object the caller may read,
  ranked, with snippets, a filter on one type (`where`, only where the caller may read that type
  part), a room filter (the room and the rooms below) and paging (`I3cm-Next`). Counts include only
  what the caller may read. Queries are limited to 1 KiB and 32 words (`where` to 4 KiB). The index
  is written with each order and rebuilt in the background at the first start (`"complete": false`
  until then; `"rebuilding": true` during later rebuilds). A rebuild whose batches fail waits and
  retries without holding up the others. Configuration names PostgreSQL does not know are left out
  with the warning `config.unknown` instead of failing writes.
  Configurations per tenant (`PUT /v1/tenant/search-configs`, default `I3CM_SEARCH_CONFIGS`,
  `simple,german_compound`); `german_compound` needs a German Hunspell dictionary on the database
  server, without it `german` stands in with the warning `config.fallback`.
  `i3cm-server reindex-search` rebuilds the index.
- **Operators:** the search needs the PostgreSQL extension `btree_gin` (created at the start).
  `deploy/compose.yaml` builds the database from `deploy/postgres/Dockerfile` (postgres:17 with
  the dictionary). Dumps may leave out the data of `search_doc`; run `reindex-search` after a
  restore without it.
- **`grep -w`** with one word takes its files from the full-text index (it splits words wherever
  `-w` sees a boundary, `m²` included); the answer of `POST /v1/tools/grep` names the prefilter
  taken (`prefilter`).
- **WIT `i3cm:module@0.9.0`:** `search` for module code, with the rights of the handle; components
  built against 0.8.0 and older keep running.
- **Assignments are objects** (`base:Assignment`, linked to its holder, lying in its room): created
  and deleted through orders, so a module's carrier assigns profiles with `impersonate`;
  `POST`/`DELETE /v1/assignments` remain as shorthands. Granting is limited to rights the actor
  holds (`grant.beyond_own`); guardian profiles, `profileRooms` and profiles with `place`,
  `remove`, `grant` or a block are reserved (`grant.reserved`); an assignment never changes
  (`assignment.fixed`). Groups and memberships need `grant`; adding a member to a group or taking
  one out is held to the same limits for every assignment of the group and of the groups above it,
  and group and member of a membership never change (`membership.fixed`). Modules cannot derive
  from `base:Assignment`. Deleting a room, group or account ends the groups, memberships and
  assignments that depend on it. `GET /v1/assignments` reports `room` and `profileRooms`.
  Existing assignments are converted at the first start: stop every server first, and there is
  no way back without the backup (operator upgrade notes).
- **Rights without a fixed room** act only where their profile is assigned.
- **Room paths:** `rooms` in `module.ts` declares paths (`desk/archive`); `rooms()` in module code
  resolves them by path (`rooms.bad_path` for an undeclared parent).
- **Park rooms:** every module has a room outside the tree, written only by the module
  (`park.write_reserved`, `park.type_not_allowed`, `room.park_boundary`), with types declared in
  `park.types` (`park.bad_type`); neither the guardian role nor rights at the root reach it.
  Tenant administrators read it through `GET /v1/park/{module}/objects`, recorded and limited
  (`park.rate`, 429, counted per server process).

## 0.12.0 (2026-12-07)

Breaking. Details in the documentation and in decisions 0014 to 0021.

- **Rooms and placements:** rights act at rooms; an object lies in one or more equal rooms
  (`place`, `remove`, `move`). Rights with conditions or minus signs are refused when a catalog is
  loaded; rights paths are gone.
- **Directed references:** each end is data or a lookup; linking needs `write` at data ends and
  `read` at lookup ends.
- **Contents:** stored per tenant by hash and size; uploads with tokens and single-use pickup
  tickets replace upload ids. Writing content directly is deprecated.
- **Object protection:** delete locks, freezing (`freeze`, `@autoFreeze`), derived texts (`derive`);
  parts take the rights of their whole.
- **Upgrading with old packages:** an installed module package whose profiles still have a
  condition or a minus sign is left out at the start (`module.conditions_unsupported` in
  `GET /v1/modules`); the server starts with the other modules. Install a version without them.
- **`room` of an object** is `null` when the reader may read none of its rooms (before, it named
  the first placement).
- **Example module** 1.1.0: the condition on labels is gone.
- **`POST /v1/catalog/check`** is open to every signed-in account of a development tenant (before:
  guardians and whoever could write studio source files at the root).
- **Security:** stored contents, texts, view files and view indexes are served with `nosniff` and a
  `sandbox` content security policy.
- **Drones' client (`i3cm-core-client`):** a token swapped in from the token file is held as
  pending until `confirm_token` (new, returns `TokenCheck`: `Confirmed`, `RolledBack`,
  `Superseded`) had a good answer; a token the core refuses sends the client back to the previous
  one and is not taken again. New: `token_pending`, `is_token_refusal`, the enum `Reload`.
  Changed: `reload_token_file` and `set_token` return `Reload` (`Taken`, `Unchanged`, `Refused`)
  instead of `bool` and `()`; the file need not be replaced atomically.

## 0.11.3 (2026-12-03)

### Online office (operators)

- **ONLYOFFICE is healthy only when it is ready.** The image reported itself healthy while it
  still generated its fonts and then restarted its document service, about 2 minutes after the
  start; an editor opened in that window lost what was typed. The overlay now has a health check
  of its own that turns healthy only when the start script is done, and `offers enable onlyoffice`
  prints the start line with `up -d --wait`, which returns only then. On a test host ONLYOFFICE
  10.0.0.1 turned healthy after about 3 minutes. This replaces the advice to wait about 2 minutes.
- **`i3cm-server offers check [collabora|onlyoffice|external] [--dir .] [--strict]`** checks the
  files on the host, without database and network: the offer `offers/office.env` was written for
  (the default offer), the generated files against what this version writes, mode and settings of
  `offers/office.env`, the image (`ok` only for the checked version; `warn` for another tag, for
  `I3CM_OFFICE_IMAGE` and for an `image:` line in `offers/office.local.yaml`; `FAIL` for `latest`,
  an empty tag or an image without tag and digest), `I3CM_OFFICE_EXTRA` set with ONLYOFFICE
  (`warn`: Collabora switches, ignored), the office port on the loopback address,
  the URLs, Collabora's key directory and proof key (owner, mode, form), overlay values replaced
  in `offers/office.local.yaml`, and a leftover overlay of the other office offer.
- **`offers check --live`**, run inside the server container
  (`docker compose … exec -T server i3cm-server offers check --live`), checks the running office
  as the server sees it: the discovery, the proof key it announces, its actions on the office
  origin, and `I3CM_WOPI_PROOF`.
- Both print one line per check (`ok`, `warn`, `FAIL`) and end with status 1 on a `FAIL`, with
  `--strict` also on a `warn`. They replace the manual checks of tag and port, discovery and key,
  and origin; the container state, editing in the browser, the outer proxy and the logs stay
  manual ([docs/operator/office.md](docs/operator/office.md#checks)).
- **Switching offers is recoverable in either order.** `offers/office.env` keeps the ONLYOFFICE
  secret `I3CM_OFFICE_JWT` for every offer (and the tag for `offers external`), so the old offer's
  Compose line keeps working, and records the offer in `I3CM_OFFICE_OFFER`. `offers enable` prints,
  once per switch and before it writes any file, the command that removes the old office's
  container (`… -f offers/office/<old>.yaml … rm -s -v office`). When the offer changes,
  `offers enable` and `offers external` also print a note for each of `I3CM_OFFICE_IMAGE`,
  `I3CM_OFFICE_EXTRA` and `I3CM_OFFICE_TAG` set in `offers/office.local.env`: check that it fits
  the new offer. Removing the old office first stays the recommended order.
- **New variables in `offers/office.local.env`:** `I3CM_OFFICE_IMAGE` (the whole image reference
  with tag or digest, instead of the pinned image), `I3CM_OFFICE_EXTRA` (further Collabora `--o:`
  switches, separated by spaces; the kernel's own switches come after them and win) and
  `I3CM_OFFICE_CPUS` (processor limit of the office container, both offers; `0` or unset: no
  limit). `offers/office.local.yaml` remains for what has no variable.
- **`offers enable collabora --key-uid <n>`** names the owner of a new proof key (as root only,
  at creation only; default 1001). Creating the key falls back to `openssl genrsa 2048` where
  `-traditional` is unknown (OpenSSL before version 3).
- **`i3cm-server offers rotate-key collabora [--dir .] [--key-uid <n>]`** replaces Collabora's
  proof key: it needs an existing key, writes the new one with the old owner and mode (or
  `--key-uid`), renames it over the old one and keeps no copy. Without root it refuses when the
  key belongs to another uid. Afterwards restart the office and run `offers check --live`. This
  replaces the manual procedure.
- **New office keys need no restart of the server.** When a call of the office is refused for its
  proof and the server last read the discovery more than a minute ago, it reads the discovery at
  once (waiting at most 12 seconds) and checks the proof once more with what it finds. So after
  `offers rotate-key collabora` and the office's restart, the first call signed with the new key
  makes the server read it; `rotate-key` prints that. The same helps when ONLYOFFICE comes back
  as a new container without its data (new keys) and after switching offers without restarting
  the server, as far as the office's calls reach the server. Within a minute of the last read a
  refused call is refused at once; the server reads again after that minute, as before.
- **The autosave at the end of an office session is not left behind.** At Unlock the autosave
  buffer becomes a version. When a save or another autosave arrived in exactly that moment, the
  buffer stayed; the server now tries once more and takes what the buffer then holds.

### Modules

- **Operations for hooks only.** An operation declared `hookOnly: true` in `module.ts` runs only
  as a hook of its module. A request (`POST /v1/modules/{m}/ops/{op}`), a schedule and a call from
  module code (`call`, `call-data`) are refused with `module.hook_only` (400). Before, anyone who
  might call the module could run a hook handler and pass hook parameters such as `phase` of
  their own. Mark hook handlers this way, those of lifecycle hooks included. typecat refuses such
  an operation without a hook that runs it (`typecat.hook_only_unused`), as the target of a
  schedule (`typecat.hook_only_schedule`) and together with `dataSource`
  (`typecat.hook_only_data_source`). The server checks the same when it loads the catalog
  (`operation.hook_only`), a generator cannot name such an operation (`module.hook_only`), and
  the module list (`GET /v1/modules`) leaves it out of `operations`.
- **Commit hooks see every event.** `triggers` lists every event of the order in its sequence,
  the same event twice when it happened twice: two updates of one object give two `update`
  triggers. Before, equal events were merged into one.
- **Conditional rights of carriers work inside orders of others.** A conditional right (`create`
  or `place` with a condition) that a module's carrier uses inside someone else's order (module
  code after `impersonate`, a hook acting as the carrier) is checked for the carrier on the
  order's end state, no longer for the identity of the whole order. Before, such orders were
  refused. Lifecycle hooks already worked this way.
  Details: [docs/developer/modules.md](docs/developer/modules.md#module-code-webassembly).

### Module tooling

- **The WIT interfaces as one package per kernel version.** `make wit-package` (or
  `node tools/typecat/pack.mjs wit . --out dist`) writes `dist/i3cm-wit-<version>.tar.gz` and its
  `.sha256`: the kernel's `wit/` tree as it is (`i3cm:module`, `i3cm:worker`, the older module
  versions under `wit/compat/`), a `PACKAGES` file (package id and file) and `SHA256SUMS`. The
  archive is reproducible, so anyone can build it from the tag and compare the checksum. Module
  and drone repos pin it by version and SHA-256 and fetch it over HTTPS instead of copying the
  WIT files. A release publishes it with the tag; until then build it from the tag.
- **Required modules from their packages.** typecat and `pack` read a module another module
  depends on from its published package (`--module dms-0.4.2.tar.gz`) or its registry entry
  (`--module dms-0.4.2.json`), no checkout of its repo needed. Every file is checked against the
  package's `SHA256SUMS`, the package against the SHA-256 of the registry entry
  (`typecat.package_checksum`, `typecat.bad_package`). `@i3cm/<name>` imports work if the package
  holds an `index.ts`. Packages written by earlier versions of `pack` without `src/` cannot be
  used this way.
  Details: [docs/developer/modules.md](docs/developer/modules.md#building-against-the-kernel) and
  [the WIT package](docs/developer/modules.md#the-wit-interfaces-as-a-package).

### API

- **Aspect functions the kernel runs.** A function of an aspect node may name `op: "ns:op"`, an
  operation of the aspect's own module that is not `hookOnly`, instead of `url`; exactly one of
  both (typecat: `aspect.bad_function`, `aspect.foreign_function`; the server checks the same
  when it loads the catalog, `aspect.bad_function`). `GET /v1/aspects/{aspect}/node` lists each
  function with `op` or `url`. `POST /v1/aspects/{aspect}/function?node=&name=` runs such a
  function: the node is resolved with the caller's rights, the operation runs in the caller's
  identity with the JSON body as parameters and `_context` (`aspect`, `node`, `object`, `type`)
  set by the kernel (`object` is `null` at a group node), and the answer carries `_written`. An
  `Idempotency-Key` is honoured as for module operations. New error ids: `aspect.unknown_function`
  (404), `aspect.bad_params` (400).
- **`_context` is the kernel's.** `POST /v1/modules/{m}/ops/{op}` drops a `_context` the caller
  sends; the key is set only for a function run at its node.
- **`POST /v1/aspects/{aspect}/locate`** (`{"ids": [...]}`, at most 100, `aspect.too_many_ids`)
  answers per object the chain of nodes from the top of the view down to its node, `null` for an
  object that cannot be shown (not found, not readable). A client loads again the nodes above
  changed objects without knowing the tree. Known limit: the view's filter (`where`) is not
  applied when locating, and functions run at any node of an object the caller can read.
- **`_written` names the ends of links.** `linkEnds` holds, per link of `linked` and `unlinked`,
  `{id, reference, from, to}` (`from` is the end that declares the reference; an end the caller
  cannot read is `null`, and `reference` is `null` when `from` is) and `ended: true` for a link ended in the order. `linked` and `unlinked`
  stay as they were.
  Details: [docs/developer/api.md](docs/developer/api.md#functions-of-a-node).
- **Parts no longer count against the limit of locked objects.** The limit of 1000 locked
  objects per account (`lock.too_many`) counts the objects a lock names or a filter lock picks,
  not the parts (`@partOf`) locked with them. A document with many pages counts once, so filter
  locks over documents with many parts (archives, scanned files) no longer fail early with
  `lock.too_many`. The parts are still locked and guarded. The office's locks count the same way
  ([docs/developer/api.md](docs/developer/api.md#locks)). Objects with their parts have a cap of
  their own (100 000 per account). Releasing an object out of a lock releases its parts with it,
  unless another object of the lock has them too; an order that releases what it wrote drops
  parts left without any object of their lock.

### Operators
- **`GET /v1/operator/packages`** (operator token) lists the installed module packages: name,
  version, SHA-256 and time of installation, every package installed (`history`, the current one included, newest
  first) and whether this server's catalog holds the module (`inCatalog`)
  ([docs/operator/tenants-and-modules.md](docs/operator/tenants-and-modules.md#the-operator-surface-over-http)).

### Kernel

- New crate i3cm-text (Markdown to mdplain via pulldown-cmark, HTML to Markdown via htmd,
  rendition verdict). HTML is parsed with html5ever (a direct dependency) within limits: the
  nesting depth is measured while parsing, at most 400 000 tags are read, and the elements created
  are capped; larger or deeper input is cut, not read.
- Tests: a load test now checks that API locks and the office's locks on the same documents do
  not block each other forever.

### Upgrade notes

- **Run `offers enable <offer>` again** after upgrading (an office run elsewhere:
  `offers external`), with the same URLs: the overlays are new, and `offers/office.env` gains
  `I3CM_OFFICE_OFFER`. `offers check` reports `FAIL` until then.
- **An existing `image:` line in `offers/office.local.yaml` still wins** over the pinned version,
  `I3CM_OFFICE_TAG` and `I3CM_OFFICE_IMAGE` (Compose override files win). `offers check` reports
  it as `warn` and does not check that image; move it into `I3CM_OFFICE_IMAGE` and delete the
  line. An image of your own stays a `warn` there too (not the image this version was checked
  with): check editing and saving by hand.
- Start ONLYOFFICE with `up -d --wait`, as `offers enable` prints it
  ([docs/operator/office.md](docs/operator/office.md#upgrading-to-0113)).
- **Callers of module operations: `_context` in the parameters is dropped.** A client that sent
  `_context` itself to `POST /v1/modules/{m}/ops/{op}` loses it; pass such values under another
  key.
- **Module authors: `triggers` of a commit hook may hold equal entries now.** A handler that
  counted on one entry per kind of event (the length of `triggers`, say) must count or merge them
  itself.
- **Module authors: declare hook handlers `hookOnly: true`** unless something else calls them on
  purpose. typecat refuses a `hookOnly` operation that no hook runs or that a schedule targets.
- **Module authors: carriers no longer need unconditional rights** for what they create or place
  inside orders of others. Profiles that were widened for that reason can carry their conditions
  again.
- **Locks taken before the upgrade still count their parts** against the limit of locked
  objects until they end. Nothing needs to be done.
- **i3cm-text is new in this release** (its second revision, with the limits for HTML). It
  carries the kernel's version (0.11.3) and parses HTML with html5ever 0.35 as a direct
  dependency; repos that use the crate pin it by the tag `v0.11.3`. HTML beyond its limits
  (nesting depth, 400 000 tags, created elements) is cut, not read.
- **After switching offers without restarting the server**, `offers check --live` reads the new
  office's discovery itself and can report `ok` while the running server still holds the old one
  (it takes the new one within 5 minutes). Restart the server with `--force-recreate server` as
  `offers enable` prints it, then check.
- No statement on rolling deploys is made for this release: it was not tested beside 0.11.2
  containers. Replace all containers of an instance together.

## 0.11.2 (2026-12-03)

### Security and correctness

- Moving a room (relinking `base:Room.parent`) needs `remove` on rooms in the old parent and
  `place` on rooms in the new one; write on the room no longer moves it. A room created in the
  same order needs `create` on rooms in the new parent.
- Linking or unlinking a room over a rights-relevant reference (one a rights path runs over, such
  as a project's room) needs `remove` on rooms in that room and write on the other end; a room
  created in the same order needs `create` on rooms. Before, write on one end and read on the
  other was enough, so whoever could write a project and read a foreign room could tie the room to
  the project and reach what lies in it.
- A parent that would close a cycle in the room tree is refused (`room.cycle`); before, a room
  could be hung under its own child or grandchild. Changes of the room tree run one at a time per
  tenant and read the tree inside the transaction, so two orders cannot close a cycle crosswise.
- A room that has a parent gets no second one in the same order (`room.has_parent`); before, an
  order could hang a room under another, act on it there and unlink that link again. The root never
  gets a parent (`room.root_fixed`). An existing room without parent is hung in only with
  `remove` on rooms in it (rights at the root count).
- `room.has_parent` and `room.root_fixed` are reported only after the rights held. A room
  created under a conditional `create` may be hung in on that right. The room tree is read once
  per order and kept up to date from then on.
- Deleting an object ends its links to rooms with the right to delete alone (a deliberate
  exception: deleting withdraws, it hands on nothing).
- Refusals are `rights.denied` with `art` (`remove`, `place` or `create`), the `room` where it was
  named in the order, and a hint naming the missing right.
- Transitional: a module's carrier holds `place` and `remove` on rooms wherever one of its
  profiles (its own or a group's) gives it unconditional write on rooms (on `base:Room` or `*`),
  in the same room, until modules name these rights. Persons holding the same profile do not.

### Upgrade notes

- **New rights for module carriers.** A carrier whose profile writes rooms (`base:Room` or `*`,
  without a condition) gets `place` and `remove` on rooms in the same room, so the module keeps
  moving and linking its rooms. Nothing is written to the database; the profiles stay as they are.
  The administrator profile `base:admin` holds both rights everywhere already.
- **Rights that people lose.** A person (or a group, an agent or a drone) whose profile writes
  rooms but holds no `place` and `remove` on rooms can no longer move rooms or tie rooms to
  objects over rights paths. Let the module do it through its operations, or, by exception, give
  that profile `remove` and `place` on `base:Room` in the rooms concerned.
- Modules that closed this gap themselves (refusing foreign rooms in their own checks) keep
  working; their checks can go once they have been checked against this release.
- Rooms an earlier version let into a cycle are not repaired on their own; their path does not
  reach the root. Whoever holds `remove` and `place` on rooms at the root (the administrator)
  unlinks `parent` of one of them and links it to a room outside the cycle, in one order.
- **New error ids.** Orders that linked a second parent to a room and unlinked the first one
  later in the same order are refused now (`room.has_parent`): unlink first, then link. Linking a
  parent to the root room is refused (`room.root_fixed`). Clients that show error ids should know
  both.
- **Deleting stays possible.** Deleting a project (or any object at the other end of a link to a
  room) ends that link with the right to delete alone; this is deliberate, deleting withdraws and
  hands on nothing. Do not rely on `remove` to protect such links against deletion.
- **Put room operations at the end of an order.** Moving rooms takes a lock on the tenant's room
  tree until the order commits; other orders that move rooms wait meanwhile. An order that locked
  the same objects earlier may end as `order.retry` (safe to repeat).
- The schema does not change. During a rolling deploy a 0.11.1 container still applies the old
  rules to the orders it serves until it is replaced, so replace all containers promptly.

## 0.11.1 (2026-12-02)

### Security and correctness

- Online office: when a lock ends (Unlock, or its lease expires), an autosave written under it that
  differs from the stored content becomes the new version, by the account that wrote the buffer
  (if it may still write). A save or a new lock that comes first wins. Before, Collabora's idle
  save (an autosave) followed by a close without changes left the edits only in the buffer.
- Online office: the discovery is checked every 5 minutes and taken over when it changed; after
  switching offers the server no longer keeps the old office for up to 12 hours.
- A container whose modules volume keeps an earlier installed package of a module no longer leaves
  it out as `module.untrusted`: every package installed on the instance is recorded, and its
  signature is still checked under the current trust at every start.
- `GET /v1/modules` reports the version and checksum of the package the container loaded, and the
  latest installed one under `latest` when it differs.
- Module templates and browser files are served from the modules directory given with
  `--modules-dir` also when `I3CM_MODULES_DIR` is not set.
- Office discovery: origins with user information, a backslash, another scheme than http(s) or a
  port outside 1–65535 match nothing; without a known origin no action is kept. IPv6 office hosts
  are supported in brackets and compared exactly; a bare IPv6 address is refused.
- `attach` runs the `create` hooks of the attached type (the hook sees `op` in the shape of
  `create`, with `op.op = "attach"`), and `detach` runs its `delete` hooks; before, attaching a type
  bypassed its checking hooks. `move` still runs no hook.
- Only the module `base` brings guardian profiles: a package with one, with a profile that includes
  one or a carrier that holds one is refused (`profile.guardian_not_allowed`), also when marked
  `mandatory`; rows of earlier versions lose the mark at start, and a module's carrier never acts
  as a guardian.
- Module packages and their signatures are kept beside the module and checked at every start
  against the trusted keys of that moment and against the files in use; an untrusted module is left
  out on a production instance (`module.untrusted`) while the server and the other modules run.
- Module code is read once, compared with the checksum of the checked package and compiled from
  those bytes; a file changed after the check is refused (`module.code_changed`).
- Browser files of modules are served only for loaded modules and, for a checked module, only
  while they match the package; a production instance serves none for unchecked modules.
- Modules that may not load no longer stop the start: they are listed in `GET /v1/modules` with
  `"loaded": false` and `loadError`.
- A right on `*` with a `_room` condition reads rooms, groups, memberships and accounts in the room
  but no longer writes, creates or deletes them; modules may not derive types from these
  (`type.structural_subtype`).
- `I3CM_REGISTRY_TOKEN` is sent only to the registry's host and to `I3CM_REGISTRY_TOKEN_HOSTS`.
- Worker packages: the signature is checked before unpacking and compiling.
- `query` from module code: `where`, `after`, `limit` and `references` are reserved keys; without
  `where` it pages through all readable objects instead of looking for an attribute named `limit`;
  `equals` compares attributes; an unknown key next to them answers `query.bad_filter`.
- List attributes in filters and rights conditions: `list = value` (contains), `!=`, `in (…)`,
  `count()`, `empty()`, `exists()`.
- `_room` as a path step in rights paths and filters (the object's direct room; counts against the
  three steps), `<path>._createdBy` at the end of a path, and `may(room, "create@A+B")` for
  creating one object with several types.
- `today()` is the calendar day in the tenant's time zone (`timeZone`, an IANA name;
  `PUT /v1/tenant/time-zone`, `init-tenant --time-zone`), else in `I3CM_TIMEZONE` (now also an IANA
  name), else UTC; the database session's zone no longer matters. `I3CM_TIMEZONE` is checked at
  start (`config.bad_value`).
- `@uniqueIn`: `order()` from module code reports existing duplicates under `conflicts` without
  failing; the end state of the order still decides (`integrity.not_unique`).
- Hooks may impersonate the carrier their handler operation lists, also inside another operation.
- Group nodes that do not exist or hold nothing readable answer `404 aspect.no_group` on every
  aspect route.
- Precompiled workers on the modules volume are bound to their package and engine by an HMAC under
  a secret of the instance and are read without following links.
- `filename*` (RFC 5987) in `Content-Disposition` for names outside ASCII, with format characters
  removed.
- A schema check no longer reports system columns as `attribute.type_changed`.

### Module interfaces

- WIT world `i3cm:module@0.7.0` adds three host functions: `call-data` (calls an operation marked
  as a data source, `module.not_data_source` otherwise), `run-worker` (runs an installed worker
  without tools inside the order; its output files become uploads the order assigns) and
  `aspect-data` (the raw values of an aspect node, with the rights of the view).
- Modules built against `i3cm:module@0.6` keep running unchanged.
- Operations may be declared `dataSource: true`: they and everything they call run read-only
  (`module.read_only`, with the reason in `params.reason`).
- Lifecycle hooks `on: "activate"` and `on: "upgrade"` run as the module's carrier inside the
  activation or the module sync, all or nothing; `upgrade` only for a higher version. Modules with
  such hooks declare a SemVer `module.version`.
- `GET /v1/aspects/{a}/data` answers the raw values of an aspect node.
- `POST /v1/modules/{name}/activate?dry_run=true` runs the checks and answers what an activation
  would create, then rolls back (lifecycle hooks do not run).
- `GET /v1/modules` names `version`, `sha256` and `bundled` per module.
- Answers of orders and operations carry `_written` (ids created, updated, deleted, linked,
  unlinked, as far as the caller may read them).
- `GET /v1/objects/{id}/versions` lists every change of an object (references, content, texts and
  detached types included), paged; changes the reader may not see appear as `hidden`.
- `POST /v1/objects/batch` with `references: true`; lists by `attr`, `from`, `to` combined with
  `where`; paging of reference ends with the header `I3cm-Next`.
- `POST /v1/modules/{m}/schedules/{op}/run` runs a schedule once, in development tenants and for
  tenant administrators only.
- Uploads: a carrier handle may assign an upload of the caller when its handle stands in the
  parameters of the operation the request started (not in hooks or called operations);
  `DELETE /v1/uploads/{id}` lets the owner delete a completed, unassigned upload (the hint of
  `upload.too_many_open` names it).
- Browser UI library: `open(id)`, `objectHref(id)` with a stable address form, and
  `data-title-key` for translated page titles.
- The `note` of `POST /v1/operator/modules/install` follows `Accept-Language`.

### Operations and the sync gate

- The module sync of tenants runs in the background after the server began serving; a tenant not
  yet synced for the running catalog answers `503 tenant.syncing` with `Retry-After` (the browser
  UI, the Rust client and the command line repeat on their own).
- Serving containers register with a generation and a heartbeat; among containers with different
  module states the live one started last decides, so older containers of a rolling deploy do not
  sync tenants back (`I3CM_INSTANCE_HEARTBEAT`, `I3CM_INSTANCE_ALIVE`, `I3CM_INSTANCE_GRACE`).
- Syncs run in slots through one queue under a per-tenant lock (`I3CM_MODULE_SYNC_SLOTS`,
  `I3CM_MODULE_SYNC_LOCK_TIMEOUT`).
- A module whose sync fails is held for that tenant (`module.upgrade_pending`) while the tenant
  and the other modules go on; faults of the database keep the tenant closed and are retried.
- `GET /v1/operator/modules/sync` shows the sync state of a container;
  `POST /v1/operator/modules/sync` forces a sync and `GET /v1/operator/modules/sync/{job}`
  answers its result.
- `GET /v1/modules` carries `stale` (`module.stale`) while the answering container runs an older
  module state than a live container started later.
- Workers (previews and `run-worker`) compute on threads of their own in `I3CM_WORKER_SLOTS` slots
  (default 4) instead of on the request threads; a preview without a free slot answers
  `503 worker.busy` after 30 seconds.
- Workers are compiled once and kept precompiled on the modules volume (`I3CM_WORKER_CACHE=off`
  turns this off).
- Tool calls that walk the tree (`find`, `grep -r`, `ls -R`, `tree`) stop at 20,000 entries or
  30 seconds with `tools.too_large` instead of a timeout.

### Office offers

- Both office proxies deny by default and pass only what the editor needs; everything else answers
  403 with `X-I3cm-Proxy: denied`.
- The proxies accept as WOPISrc only a file of this instance and refuse unusual or repeated
  parameter names; the Collabora proxy also refuses `..` in document paths.
- The proxies log neither query strings nor Collabora's document paths, and send the configured
  office host (ONLYOFFICE: also the scheme) instead of the client's.
- The discovery is closed from outside; the kernel reads it on an unpublished port of the proxy
  and keeps only its pages on the office origin (`I3CM_OFFICE_ORIGIN`, set by the offers); a
  discovery without a page on that origin counts as failed and is read again.
- The Collabora proxy passes the editing WebSocket of Collabora 26.04 (`/cool/ws`,
  `/cool/collab/ws`) only with the WOPISrc of a file of this instance.
- `offers enable` pins the office version (`I3CM_OFFICE_TAG`: ONLYOFFICE `10.0.0.1`, Collabora
  `26.04.6.2.1`); the overlays no longer fall back to `latest`.
- `offers enable` and `offers external` create `offers/office.local.env` and
  `offers/office.local.yaml` once and never change them, and write `offers/office.env` with mode
  0600; the ONLYOFFICE secret survives a new `offers enable`.
- ONLYOFFICE 10 opens files again: the office network has a fixed subnet and the proxy a fixed
  address that ONLYOFFICE's IP filter names; `frame-ancestors` allows the office's own frame.
- ONLYOFFICE's periodic save (forcesave every 5 minutes) is turned on. ONLYOFFICE marks these
  saves as autosaves, so the kernel keeps them in the object's recovery buffer
  (`GET /v1/objects/{id}/wopi-buffer`) and writes no version; a version is created when the
  document is closed.
- The Collabora proof key is created in a directory of mode 0700; run as root, `offers enable`
  gives it to the office's user (uid 1001) with mode 0600, otherwise it has mode 0644.
  `offers enable collabora` needs `openssl` where it runs.
- `GET /v1/modules` names `template` per module (whether it brings a template file
  `modules/<name>.html`); the web interface asks for the file only then, so a module without one
  no longer causes a 404 in the browser console.
- `tools/office-proxy-check.sh` checks the generated overlays live with Docker, with the given
  server binary as the kernel, up to `GET /v1/office` reporting the office configured.
- New operator page [docs/operator/office.md](docs/operator/office.md): editions, hardening,
  updates, limits and checks.

### Upgrade notes

- **No rolling upgrade from 0.11.0.** Stop every 0.11.0 container before the first 0.11.1
  container starts: 0.11.0 knows nothing of the sync records and sets tenants to its own module
  state whenever it starts. From 0.11.1 on, rolling deploys work. The whole order of the upgrade
  is in [docs/operator/README.md](docs/operator/README.md#upgrades).
- After the start, tenants answer `503 tenant.syncing` until their module sync ran; online offices
  do not repeat such calls, so deploy outside editing hours.
- Modules installed from a registry with 0.11.0 have no kept package: a production instance
  leaves them out, fetches the packages in the background from `I3CM_REGISTRY` and loads them
  after the next start. Install them again beforehand to avoid the second start.
- Modules that bring guardian profiles, or derive from room, group, membership or account types,
  no longer install or load.
- Profiles that relied on a conditional right on `*` to write rooms, groups or accounts must name
  those types.
- The first start runs the `activate` hooks of active modules that declare them, once per tenant.
- `I3CM_TIMEZONE` must be an IANA name or `±HH:MM`; anything else stops the start.
- A private registry that serves packages from another host needs it in
  `I3CM_REGISTRY_TOKEN_HOSTS`.
- Office offers, in this order (details:
  [docs/operator/office.md](docs/operator/office.md#upgrading-from-0110)):
  1. note the office image that runs: 0.11.0 took `latest` unless a tag was set, 0.11.1 pins a
     version that may be older;
  2. stop everything with `docker compose … down` (never with `-v`), which also removes the old
     office network: it has no fixed subnet, and Compose refuses to start the office proxy on it;
  3. run `offers enable` of 0.11.1 again with the same URLs (an office run elsewhere:
     `offers external`); it regenerates the overlays, the proxy configuration and
     `offers/office.env`. In a one-shot container, use the project name (`-p`) and the `-f` files
     of the running instance, or Compose builds or uses another image;
  4. move your own changes (tag, memory, bind address) into `offers/office.local.env` and
     `offers/office.local.yaml`, and set `I3CM_OFFICE_TAG` there if your office is newer than the
     pin;
  5. start with all four files on the Compose command line
     (`-f offers/office/<name>.yaml -f offers/office.local.yaml --env-file offers/office.env
     --env-file offers/office.local.env`).
- Every database dump now contains the secret that signs precompiled workers: protect dumps like
  the server.
- Keep the modules directory writable by the server's user only.
- All containers of an instance should share one modules volume; back up and restore the
  database and the modules volume together. The database keeps every package installed per module
  (`module_install_history`): a container whose volume keeps an earlier installed package still
  loads it (signature checked under the current trust). Rolling a module back means installing the
  old package again.
  Whoever can write the modules volume can bring back any earlier installed version whose key is
  still trusted; withdraw a version through its key or by deleting its history row
  ([docs/operator/README.md](docs/operator/README.md#upgrades)).
- After switching office offers, restart the server (`offers enable` says so) or wait up to 5
  minutes. After starting ONLYOFFICE, wait about 2 minutes before users open documents.
- Modules with `activate` or `upgrade` hooks need `module.version` as `MAJOR.MINOR.PATCH`
  (semantic versioning); typecat refuses them otherwise.

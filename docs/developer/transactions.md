# Explicit transactions

Every write runs in a transaction. A direct write (`PATCH`, a file in FUSE) and an order
(`POST /v1/orders`) are transactions the kernel opens and closes within one request: one database
transaction, as before. An **explicit transaction** spans several requests: the caller opens it,
sends orders that carry its id, and ends it. What it writes is **pending**: only the transaction
itself sees it, everyone else reads the last valid state, until `end` makes all of it valid at
once or `rollback` (or the kernel) throws it away.

Typical callers: unpacking an archive with thousands of files, a series run, a migration. A drone
that stops in the middle leaves nothing behind: at the deadline the kernel rolls the work back and
the work item stays as it was.

## What can join

Orders join a transaction: `POST /v1/orders` with `"transaction": "<id>"` in the body, and module
operations called by route with `?transaction=<id>` (`POST /v1/modules/{name}/ops/{op}?transaction=<id>`):
the whole operation is then a request of the transaction, with every order its module code makes
in it. Within such an order everything it sets off runs in the transaction as well: the hooks of every module
the operations reach (also hooks of a foreign type attached in it) and the orders and operations
module code makes from those hooks. Without `transaction` (or with `null`) an order is what it
always was.

The single-object shortcuts (`PATCH`, `DELETE`, types, `move`, content and text writes), uploads
and FUSE do not join a transaction.

Module code has its own entry through its interface (WIT 0.13.0, see
[modules.md](modules.md#explicit-transactions-in-module-code)): `begin-transaction`,
`order` with `"transaction"`, `transaction-lock`, `end-transaction`, `rollback-transaction` and
`transactions`. A
transaction it opens belongs to the module and the handle's account (the person, or the carrier
after `impersonate`) and stays open across calls: later requests, schedules and workers of the same
module acting as the same account go on with it. Its requests and its end run in database
transactions of their own beside the open order of the call; one that would use an object the open
order wrote is refused (`tx.written_in_order`), and any other row lock of the open order ends its
wait after 5 s (`order.retry`). Their errors come back to module code
as errors it may catch and do not abort the open order; the transaction itself is aborted by them
as below. A run that fails afterwards (an error, a trap, its deadline) leaves the transactions
it touched as they are: ended ones stay committed, open ones stay open for the next run of the
module as that account, until their deadline.

Only the account that opened the transaction uses it; for module code that is the same module
acting as the same account. For anyone else the transaction does not exist (`tx.not_found`): a
person does not reach through the routes what module code opened on the person's handle, and
module code does not reach what the person opened. A module operation the person calls by route
with `?transaction=` runs in the person's transaction, but its code cannot end, roll back or lock
for it (`tx.in_use`, an error the code may catch; the operation goes on).

## Routes

| Route | What it does | Answer |
|---|---|---|
| `POST /v1/transactions` | Open one: `{"ttl": seconds, "expect": {id: version}}` (both optional). | the transaction |
| `GET /v1/transactions` | The caller's transactions (module code: those of the handle's account, the person or the carrier after `impersonate`, and the module); `?state=open` (or another state) narrows them. A tenant administrator (`grant` in the root room) sees all of the tenant with `?all=true` (anyone else: `rights.denied`). | `{"items": [transaction, …]}` |
| `GET /v1/transactions/{id}` | One transaction (the caller's; any of the tenant for an administrator). | the transaction |
| `POST /v1/transactions/{id}/resume` | Check that it is still open and the caller's; changes nothing. | the transaction |
| `POST /v1/transactions/{id}/locks` | Lock objects for the transaction: `{"objects": [...], "mode": "read"\|"write"}`, as `POST /v1/locks`. | `{"lock", "mode", "objects", "expires"}` |
| `GET /v1/transactions/{id}/objects` | The objects the transaction wrote, as it sees them. Pages of 200: `?after=<id>`, the answer names `next`. Only its owner. | `{"items": [{"id", "created", "readable", "object"}], "next"}` |
| `POST /v1/transactions/{id}/end` | Make it valid: `{"expect": {id: version}, "dry_run": false}` (both optional). | the order result of the end (`txn`, `dry_run`, `created`, `_written`, …) |
| `POST /v1/transactions/{id}/rollback` | Throw it away (state `rolledBack`). | the transaction |
| `DELETE /v1/transactions/{id}` | An administrator aborts someone else's transaction (state `aborted`, cause `broken`); anyone else: `rights.denied`. | the transaction |

In `objects`, `created` tells an object the transaction created; `object` is the object as
`GET /v1/objects/{id}` shows it in the pending state, `null` for one the transaction deleted;
`readable: false` (without `object`) marks one the caller may not read.

The transaction as answered:

```json
{"id": "…", "state": "open", "owner": "…", "module": "…", "deadline": "2026-12-24T10:00:00Z",
 "objects": 12, "created": "…", "ended": null, "cause": null, "txn": null, "seq": null}
```

- `owner`: the account that opened it; `module`: the module whose code opened it (absent for a
  person or client).
- `objects`: how many objects it has written so far.
- `state`: `open`, `ending`, `committed`, `rolledBack` or `aborted`. While the end runs the state
  is `ending`: the transaction takes no further orders and keeps its locks, and the state leads
  to `committed` or `aborted`, or back to `open` when the end ran into a lock (`order.retry`, see
  [End](#end)). A caller that lost the answer of `end` reads the transaction until it is one of
  them: `open` again means repeat the end. An end over HTTP runs on when its client closes the
  connection (a client that stops waiting for a long end): it still reaches its outcome.
- `cause` of an aborted one: `expired`, `rejected` (with the error in `error`: `error_id`,
  `description`, `params`) or `broken`.
- `txn`: the number of the end (the version of what it wrote); `seq`: the place of the end in the
  tenant's order of commits (below). Both are set once it is `committed`.

Ended transactions stay readable for 7 days.

### Order of ends

A long transaction may become valid after one begun later. The number that follows the order in
which transactions became valid is `seq`: every committed writing order and every end takes the
next `seq` of its tenant right before its commit (gap-free, strictly growing, in commit order).
The orders of a transaction take none; only its end does. A reader that follows the changes in
order (backup, an export) takes `seq`: `GET /v1/transactions/{id}` answers it, the backup lists the
rows under it. `txn` (the version of the objects) is taken when the end's request begins and is
not in commit order across transactions; it orders the versions of one object only.

### Several writes of one object

Orders of one transaction that write the same object one after the other leave one version: the
state after the last of them, under the end's `txn`. The states in between are never valid and
never readable; `GET /v1/objects/{id}/versions` lists the transaction once. A transaction is one
step. This holds for attributes, the content and texts alike, for objects the transaction
created and existing ones, also when the same bytes are written again. Within one order (with or
without a transaction) a second `content` or `text` operation on the same object replaces the
first: the order makes one version with the last content and text. A `text` operation with
`"content": null` after one that set the text in the same order or transaction removes the
pending text: a text that did not exist before is not there afterwards, and no error.

### Tickets

A pickup ticket an order of the transaction attaches (`content` with `ticket`) is held by the
transaction. Until its end any other use is 409 `ticket.invalid`: another order, module code
reading it (`upload`), a worker input, and a later order of the same transaction, which aborts
the transaction like any other error. Writing the content again in the transaction therefore
needs a fresh ticket. `POST /v1/tickets/release` answers `released: false` for a held ticket.
A committed end uses it up; a rollback or abort makes it valid again (unless it expired
meanwhile; the 24 hours run on while it is held). A held ticket does not count against
`upload.staging_full` (account and tenant) or `ticket.too_many`; after a rollback or abort it
counts again.

A ticket module code creates in a call (`content-ticket`, `put-upload`, a file of `run-worker`)
belongs to the open order of that call until the order commits. A transaction request in the same
call (`order` naming another transaction than the one the call runs in) runs on its own connection
and does not see it yet: 409 `ticket.invalid`. Get the ticket in one call and use it in a later
one.

### Expected versions

Expected versions given at `begin`, with an order of the transaction (`expectVersions`) and at
`end` are collected and checked at the end against the valid versions, also for objects the
transaction does not write. This includes the `expectVersions` of `order` in module code that runs
inside the transaction: an operation called with `?transaction=`, or an order naming the
transaction with `"transaction"`. Inside the transaction they are not checked when the order runs,
only at the end (an object that another order changes in the meantime refuses the end with
`version.changed`, and the transaction is aborted). For each object the first expected version
given counts; a later one for the same object does not replace it. Module code running inside the
end itself (transaction hooks) has its expected versions checked right away against the valid
versions.

### Dry runs

An order with `dry_run` in an open transaction runs against its pending state (it sees what the
transaction wrote) and changes nothing: neither the transaction nor its objects, counters or
locks. A failing dry run only answers; it does not abort the transaction. `end` with `dry_run`
runs the end below with all its hooks and checks, then rolls back: the transaction stays open,
and a failure only answers.

## Hooks

- Hooks of the phases `before` and `after` run within each order of the transaction, as in any
  order, and see its pending state.
- Filter hooks and filter events wait for the end: a drone must not find work in a state that is
  still pending.
- The deprecated phase `commit` runs at the end of each order of the transaction, as for an
  order of its own.
- **Transaction hooks** (phase `transaction`) run once, at the end of the transaction, on its end
  state: per type, with every object the orders of the transaction changed and the kinds of
  change of all of them together (an object created in one order and changed in a later one has
  `create` and `update`). A transaction hook that refuses aborts the transaction.
- `changed` lists what the operations themselves change. When a delete ends a weak link (see
  [References, rights and deletion](api.md#references-rights-and-deletion)), no transaction hook
  sees the link's holder for it: it has no `unlink` or other kind there, as no `link` or `unlink`
  hook runs for that end. A module that must react registers a `delete` hook on the target's
  type (a hook may name any type the catalog knows) or a `leave` hook of a filter the target is
  in.
- Parts a delete takes along with their whole are in `changed` as deleted, and the links the
  kernel makes for a new object (`sameWholeAs`, clone) count like explicit links. A transaction
  hook that refuses over a part the caller cannot read is answered with the generic 409
  `delete.part_refused`, also at the end; its refusal never names a whole taken from a model
  object or a clone's source.
- An end with a maximum is checked at each link within an order of the transaction as well,
  against the pending state of the transaction: a link past the maximum is refused at once
  (`integrity.violated`, `cardinality.violated`) and aborts the transaction. To replace a link,
  end the old one first or link with `"replace": true`.

## Locks

Writing an existing object takes the transaction's write lock on it. Nobody else writes it until
the transaction ends (`lock.held`). New objects need no lock: nobody else sees them.

An existing object the transaction does not write, but links to (the target of a lookup link it
creates or ends, an object it holds with `hold`), gets a delete lock of the transaction instead
(mode `delete`, see [Delete locks](api.md#delete-locks)). Others still write it: its attributes, its
content, its other links, and may take a write lock on it. Until the transaction ends or rolls back,
nobody else (the owner outside the transaction included) deletes it, or a whole it is a part of: a
pending reference of the transaction to it counts as a live reference (409 `object.referenced`, its
entry naming the `transaction`), a lock without such a reference refuses with `lock.held` and
`holders`. A pending link of a reference marked `@weak` holds its target by that lock alone: a
weak reference protects no target, so a delete by someone else is refused with `lock.held`, not
with `object.referenced`. `holders` names the accounts that hold the lock, for every caller;
the refusal names no object, so it does not tell which object holds the link. Nor does anyone
detach a type that a link pending in the transaction needs (`lock.held` with `reference` and
`type`); a purge waits as for every object of an open transaction
(`purge.in_transaction`). A person who may only read a shared object (a color scheme picked in their
settings) thus blocks nobody's writes to it. Once the transaction writes the object as well, the
lock becomes a write lock. Conversely, nobody else can link to an object that an open transaction
deletes until that transaction ends (`lock.held`). The end checks the targets of the transaction's
links once more: one that is gone or lacks the type its reference needs refuses the end
(`integrity.violated` with `reference.target_deleted` or `reference.type_lost`). What the
transaction deletes is checked at its end like the deletes of any order: a live reference from
outside that points at it refuses the end with `object.referenced` (see
[Deleting](api.md#references-rights-and-deletion)). The request that deletes it is not refused for
such a reference: a later request may still unlink it. Module code asks `blockers` inside the
transaction to learn beforehand what the end will refuse. An object the transaction only holds, without a
link, is protected by its delete lock alone; the end does not check it again. `GET /v1/locks` names
the transaction's lock once, with the strongest mode it holds on any object.

| Object | Lock of the transaction |
|---|---|
| created by it | none (nobody else sees it) |
| written by it (attributes, content, types, placement, freezing, deleting, a link whose end is data of the object) | `write` |
| only linked to as a lookup target, or held | `delete` |
| locked with `POST /v1/transactions/{id}/locks` | as asked (`read` or `write`) |

`POST /v1/transactions/{id}/locks` locks what the transaction only reads (or writes later); asking
for `write` on an object it holds for `read` raises the lock, a write lock stays one, and the
answer names the mode held. All of its locks end with it; locks the caller held before stay.
Locks the same account holds outside the transaction count as anyone else's: asking for an object
that the caller's own lock from `POST /v1/locks` (for example a work lock by filter) holds for
`write`, or asking for `write` on one it holds for `read`, is refused with `lock.held`. Present
such a lock with the orders of the transaction instead (see below).

The lock is one lease with the id `tx_` followed by the transaction's id as 32 hex digits without
hyphens (`tx_6f1c…`), holder the owner (for module code the handle's account: the person, or the carrier after `impersonate`), expiring at the deadline.
`GET /v1/locks` lists it, and `POST /v1/transactions/{id}/locks` answers it as `lock`. It works
only through the transaction:

- An order of the transaction writes past it, whichever other locks it presents: a drone's lock on
  its work item and the transaction's lock do not collide.
- An order that presents it without `transaction` is refused (`tx.lock_needs_transaction`).
- Writing **outside** the transaction an object it has written is refused (`lock.held`), also for
  its owner: the pending version would otherwise sit beside a newer valid one.
- Refreshing it is refused (`tx.unsupported`): the deadline does not move.
- Releasing it, or breaking it (`DELETE /v1/locks/tx_…?break=true` with `grant`), aborts the
  transaction (`cause` `broken`).

The operation `hold` in an order of the transaction keeps the object from changing only until that
order ends; until the transaction ends it keeps only the delete lock above: to keep an object
unchanged for the transaction, lock it with `POST /v1/transactions/{id}/locks`. A lock taken by
filter (a work lock of a processing type) cannot be taken for or moved into a transaction
(`tx.unsupported`): take it with `POST /v1/locks` and present it with the orders of the
transaction.

A lock of the transaction on a whole: whoever writes a part of the whole writes the whole, so a long
transaction on a busy whole blocks it for everyone. Lock what you will write right after opening.

## Questions and answers

- **Can work outside the transaction be written while it runs (progress, portion markers)?** Yes,
  on objects the transaction has not written: put such data on an object of its own, or write it
  in the transaction. An object the transaction has not written stays writable outside until it
  does.
- **How does a caller find out whether a step it repeats is already done?**
  `GET /v1/transactions/{id}/objects` shows what the transaction wrote as it sees it.
- **How are orphans found?** `GET /v1/transactions?state=open` names the caller's open
  transactions (for module code those of the handle's account, the person or the carrier after
  `impersonate`, and the module), so an orphan is found and rolled
  back; otherwise its deadline ends it.
- **May the id of a transaction be stored as a value?** Yes: the id of an open transaction may be
  written as an attribute value of any object outside the transaction (for example on a work
  item). The kernel never resolves such values.

## Failures

- **Temporary conflicts refuse only the order:** `lock.held` (another holds a lock on an object
  the order writes, deletes or links to), `value.reserved` (another open transaction wrote the same unique value),
  `order.retry` and `tenant.busy`, as well as a lost connection, a serialization failure, too many
  connections or a shutdown of the database (a lack of resources such as SQLSTATE 53200 is an
  error like any other and aborts). Nothing of
  the order stays; the transaction stays open and the caller tries again or rolls back. The kernel
  does not wait and does not move the deadline. At `end` these errors abort the transaction like
  any other, except a lock the end runs into (see [End](#end)): then nothing of the end has
  happened, the end answers the error (usually `order.retry`) and the transaction stays open.
- **Any other error of an order of the transaction aborts it**: rights, hooks, integrity,
  uniqueness against a valid value, the limits below, and every error of `end`. The state becomes
  `aborted` with the error as cause, all pending versions go, all its locks end.
- An error found before the order reached the transaction as its owner (a malformed order, an
  unknown or foreign transaction) answers and leaves the transaction alone.
- A module operation called by route with `?transaction=` is one request: when it fails (an error
  of the module, of an order of its code, of a hook) the transaction is aborted like after a failed
  order, unless the error is a temporary conflict.
- In module code an error of a request or of the end of a transaction is the transaction's alone:
  it comes back to the code, which may catch it and go on; the operation, schedule run or worker
  that made the call is not aborted by it (a schedule run that catches it and returns normally
  succeeds).
- A temporary conflict that module code catches is not temporary for the order the code runs in:
  a lock wait that ran out (`order.retry`) or any other failure in the database aborts that
  order's database transaction, and its end answers `order.aborted` (400) instead of committing;
  repeating it does not help while the code goes on after such an error. Let the error end the
  operation, so the caller sees `order.retry` and repeats it.
- A request module code makes (an `order` naming the transaction, `transaction-lock`, `fail`) ends
  with the deadline of that code: a statement still running then is cancelled (`module.timeout`);
  a cancelled `order` aborts the transaction, as any failed `order` does. `end-transaction` and `rollback-transaction` are the kernel's own
  work and are not bounded by it (see [modules.md](modules.md#module-code-webassembly)).

| Error | Status | When | Params | Aborts |
|---|---|---|---|---|
| `tx.not_found` | 404 | no such transaction, or not the caller's | | no |
| `tx.bad_id` | 400 | `transaction` is not an id | | no |
| `tx.not_open` | 409 | the transaction is not open (any more) | `state` | no |
| `tx.expired` | 409 | an order or `end` after the deadline, or an `end` whose kernel work passes it | at the end: `transaction`, `phase`, `kernelMs`, `elapsedMs` | yes (`expired`; a dry run: no) |
| `tx.bad_ttl` | 400 | `ttl` out of range at `begin` | `min`, `max` | – |
| `tx.too_many` | 409 | the account has too many open transactions at `begin` | `max` | – |
| `tx.too_large` | 409 | the transaction wrote more objects than allowed | `max`, `objects` | yes |
| `tx.unsupported` | 400 | a change that cannot be made in a transaction (below), or refreshing its lock | `detail` | yes (refresh: no) |
| `tx.in_use` | 409 | module code ends, rolls back or locks for the transaction its operation runs in | `transaction` | no (module code may catch it; the operation goes on) |
| `tx.written_in_order` | 409 | a request, lock, end or rollback of module code would use an object the open order wrote | `id` | no (module code may catch it) |
| `tx.nested_end` | 409 | module code that runs inside the end of a transaction ends a transaction | `transaction` | no (module code may catch it) |
| `tx.bad_request` | 400 | module code passes a request that is not a JSON object | `function`, `detail` | no |
| `lock.held` | 409 | another holds a lock on an object the order writes, deletes or links to, or an open transaction holds a type the order detaches | `id`, `holder`, `expires`, `mode`; `holders` (delete locks); `reference`, `type` (detach) | no (at `end`: yes) |
| `tx.lock_needs_transaction` | 400 | an order presents the transaction's lock without `transaction` | `lock` | no |
| `value.reserved` | 409 | another open transaction holds the unique value | `attribute`, `until` | no (at `end`: yes) |
| `order.bad_expect` | 400 | `expect` or `expectVersions` names something that is not an object id | `id` | no |
| `version.changed` | 409 | an expected version differs at the end | as for orders | yes |
| `order.retry` | 409 | an object is busy; at `end`: a lock the end runs into (its locks not free within 5 s, a deadlock, an object committed meanwhile) | `id` (where known) | no (at `end`: no, unless module code made a side request during the end) |
| `order.aborted` | 400 | an earlier statement of the order failed in the database and module code went on; at the order's end or any further statement of it | `sqlstate` | as any other error |
| `rights.denied` | 404 | `?all=true` or `DELETE` without `grant` in the root room | `art` | no |

## Data model

- Table `tx`: one row per transaction: `tenant_id`, `id` (uuid), `owner` (account), `module`,
  `state`, `deadline`, `objects` (objects written so far), `expect` (expected versions, jsonb),
  `lease` (its lock id), `cause`, `error`, `created_at`, `ended_at`, `txn` (number of the end).
  Not in the backup (volatile), not an object (it would itself be written in a transaction).
- Table `tx_object`: per transaction the objects it wrote, with what the end needs: the kinds of
  change rows, flags (created, changed, link end, type attached or detached, search index,
  freeze), and the version the object had before the transaction.
- Table `tx_call`: the numbers of the orders of a transaction and, only while an active module
  declares a transaction hook, what each changed (one entry per object), cleared at the end or the
  rollback. At the end the audit lines of these orders move to the end's number.
- Columns `pending_tx` and `closing_tx` (uuid, NULL by default) on every versioned table: the
  type tables `t_*`, the reference tables `r_*`, `object_state`, `object_type`, `object_room`,
  `content`, `text_part`. Without a mark a row is what it always was; no data is rewritten.
  - A **pending version** carries `pending_tx = T`. Between orders it is parked with
    `valid_to = valid_from`: an empty span of validity.
  - A valid version the transaction ends carries `closing_tx = T` and stays open (`valid_to`
    NULL) for everyone else until the end.

## How reads hide pending versions

Every read of the kernel takes the current state with `valid_to IS NULL` and a state at a version
with `valid_from <= v AND (valid_to IS NULL OR valid_to > v)`. A parked pending version matches
neither, and a version the transaction ends is still current. So reads, lists, searches, views,
FUSE, the history, the backup and the drones' conditions see the last valid state without a
change at each of them. The only reads that list rows regardless of their validity (the history
of an object) leave out rows with `pending_tx`. An object the transaction created has its row in
`object` from its first order on, without any state, type or placement anyone else can read: for
everyone else it does not exist (`object.not_found`, as for an id that was never used).

Inside an order of the transaction, the kernel first **applies** it within the order's database
transaction: pending versions become current from the order's own number on, versions it ends
are closed at that number. The order then runs as any order and sees its own work. At the end of
the order the kernel **parks** it again:

1. pending versions closed in the order (written over within the transaction) are deleted;
2. pending versions still current get `valid_to = valid_from` again;
3. versions the order closed get `closing_tx = T` and are reopened.

The database commits only the parked state, so no other session ever sees the applied state. Rows
written in the order get `pending_tx` from a row trigger (`i3cm_tx_row`, active only while the
setting `i3cm.tx` names a transaction); the same trigger marks closed versions with `closing_tx`
and refuses what cannot be parked (deleting or changing a valid version in place:
`tx.unsupported`). Derived tables without versions (`room_anc`, `room_grant`, `person_room`,
`token_hash`, `object_hidden`, `room_protect`, the module tables) refuse writes inside a
transaction (`tx.unsupported`): creating or moving rooms, assignments, memberships, tokens,
hiding and protecting rooms are not possible in a transaction yet.

The rest of what an order writes beside versions is held back as well:

- change rows (`object_change`) of the order go into `tx_object` and are written at the end;
- `object.last_txn` gets back the version before the transaction;
- the full-text index is not touched (the end indexes the end state);
- filter hooks and filter events wait for the end;
- the order's number gets no `seq`: nothing of it is in the backup.

## Unique values

A pending value counts as taken at once: a write of the same `@unique` value by anyone else (an
order or another transaction) is refused with `value.reserved` (with the deadline of the holding
transaction); a change of a valid value to a pending one's value counts as well. While a
transaction of the tenant is open, writes of one unique value run one after the other, so two
transactions cannot both take it; while none is open, writes take no extra lock. If the transaction rolls back, the value is free again. A pending value that meets an already
valid one fails as before (`value.not_unique`) and aborts the transaction. `@uniqueIn` is checked
at the end only (see "Open").

## End

`end` is a request of its own, in this order:

1. the end locks the objects it depends on, in id order, until it commits: for update the
   objects the transaction wrote; shared both ends of the links it creates or removes, the
   objects it only links to or holds, and the objects of its expected versions. An order or
   another end that writes one of them, or links to one the end writes, waits for it, and the
   later of two checks the state the earlier one left. So two transactions that end at the same
   time cannot both pass their checks against a state the other one changes (one links to an
   object, the other detaches the type the link needs: one of them is refused with
   `integrity.violated`). The locks do not cover the ends of links of a written object that were
   valid before the transaction and that it leaves alone, nor the rooms above an object (the room
   tree): what an order changes there meanwhile is checked as in any order, not against the end;
2. the expected versions are compared with the valid versions (`version.changed`);
3. the transaction is applied; filter hooks and placement rules run on the end state (the filter
   transitions against the state before the transaction). An object a request deleted also leaves
   the filters it was in just before that request, with `deleted` and `old` as at the end of an
   order, also when an earlier request created it (the hook removes what module code recorded
   for the object within the transaction): a `leave` hook releases what points at it before the
   reference check. Within one request, as within an order, out and back is nothing. The
   requests keep `old` for at most 1,000 deleted objects each and 10,000 together; the hooks of
   further ones get `deleted` without `old`;
4. the hooks of the phase `commit` for what the end itself changed; then the objects the
   transaction marked are frozen, and the **transaction hooks** run once over all orders of the
   transaction, on the end state with those objects frozen;
5. the kernel's checks of the end state (integrity, the references to what it deleted,
   `@requires`, cardinalities, `@uniqueIn`); a link the transaction made whose holder it deleted too
   is no longer checked;
6. switching to valid: in one database transaction all pending versions get `valid_from` and all
   ended versions `valid_to` = the number of the end, the marks go, change rows, `created_txn` and
   `last_txn` are written with that number, the full-text index is written, the locks end, the
   state becomes `committed`, and the end gets its `seq` as the last step. The backup lists all of
   it under that `seq`; nothing is rewritten later.

Any failure in 2 to 5 aborts the transaction (in a dry run it only answers), with one exception:
when the end runs into a lock, anywhere before it commits (its locks are not free within the lock
wait of 5 seconds, two ends wait for each other and the database ends one of them, or an object it
depends on was committed meanwhile), the end answers `order.retry`, all of it is rolled back and
the transaction stays `open`. Repeat `POST /v1/transactions/{id}/end` with the same body
(`expect` is not kept from the refused end); `end` takes no `Idempotency-Key`; the deadline is not
moved. Only if module code made a side request during the end (a request of another transaction,
`fail`, which commit on their own) does `order.retry` abort the transaction like any other error.
The database faults of the first step (a lost connection, a shutdown) answer the same way: the
error, and the transaction stays open.

## Deadlines and rollback

The deadline is set at `begin` (`ttl`, default 15 minutes, at most the tenant's limit). The kernel
does not extend it. An order after the deadline aborts the transaction (`tx.expired`); a sweep
that runs every minute aborts the others, so a transaction past its deadline may stay `open` (or
`ending`) for up to a minute and keep its locks and reserved values that long. A transaction
whose end is still running is left to the next round.

The deadline also bounds the end itself: the kernel's own work of the end (applying the
transaction, filter memberships, settling, the placement rules; `phase` `memberships`, `apply`,
`settle`, `placement rules`, `hooks`, `transaction hooks`) may take the time that was left until
the deadline when the end started; the time module code runs in hooks of the end does not count
against it, it has a budget of its own (each
hook 10 s from its start, all of them together at most 5 min of running module code,
`END_TIMEOUT`). So an end can commit after the deadline by up to the time its hooks ran plus
the kernel's final checks and commit. When the kernel's work passes the deadline, the end stops
at its next step (a running step is not interrupted), the
transaction is aborted as `expired` (`tx.expired`, with `phase`, `kernelMs` and `elapsedMs`) and
an error is logged with the transaction, the tenant, the phase and the times; it never stays in
`ending`. A dry run answers the same error (logged as well) and leaves the transaction open.

Rollback and abort delete the pending versions, clear `closing_tx`, remove the objects the
transaction created with everything keyed on them (as a purge does), end its locks and give
back the tickets it held, in one database transaction. Uploaded contents stay in the blob store
until the cleanup finds them without a reference.

## Limits

Per tenant, kept in columns of `tenant` (NULL: the default). They cannot be set through the API
yet.

| Limit | Default | Bounds | Error |
|---|---|---|---|
| deadline (`tx_ttl_max`, seconds) | `ttl` 15 minutes if not given, at most 1 hour | 1 s to 24 hours | `tx.bad_ttl` |
| objects written per transaction (`tx_objects_max`) | 100 000 | 1 to 1 000 000 | `tx.too_large` (aborts) |
| open transactions per account (`tx_open_max`) | 16 | 1 to 256 | `tx.too_many` |

The open transactions of an account count together, whichever client or module opened them: those
module code opens on a person's handle count for the person, those it opens as a carrier for the
carrier, across all operations, schedules and workers that act as it. A transaction module code
opened on a person's handle counts against that person's limit (`tx.too_many`), but the person's
own routes do not reach it (`tx.not_found`): only the module acting as the person does.

## Open

- `@uniqueIn` and configuration indexes reserve pending values only at the end.
- Rooms, assignments, memberships, tokens, hiding inside a transaction (`tx.unsupported`).
- The end runs within its request: the state `ending` is visible to others while it runs, but the
  request answers only when it is done.
- Settings of the limits through the API.
- Orders are tracked over all versioned tables (one statement per table and step); to be measured
  with many types.

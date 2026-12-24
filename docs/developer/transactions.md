# Explicit transactions (way B)

Every write runs in a transaction. A direct write (`PATCH`, a file in FUSE) and an order
(`POST /v1/orders`) are transactions the kernel opens and closes within one request: one database
transaction, as before. An **explicit transaction** spans several requests: the caller opens it,
sends orders that carry its id, and ends it. What it writes is **pending**: only the transaction
itself sees it, everyone else reads the last valid state, until `end` makes all of it valid at
once or `rollback` (or the kernel) throws it away.

Typical callers: unpacking an archive with thousands of files, a series run, a migration. A drone
that stops in the middle leaves nothing behind: at the deadline the kernel rolls the work back and
the work item stays as it was.

## Routes

| Route | What it does |
|---|---|
| `POST /v1/transactions` | Open one: `{"ttl": seconds, "expect": {id: version}}` (both optional). Answer: the transaction (below). |
| `GET /v1/transactions` | The caller's transactions (module code: those of its carrier and module), `?state=open` narrows them; a tenant administrator (`grant` in the root room) sees all of the tenant with `?all=true`. |
| `GET /v1/transactions/{id}` | One transaction: state, deadline, objects written, cause of an abort. |
| `POST /v1/transactions/{id}/resume` | Check that it is still open and the caller's (no change); answers the transaction. |
| `POST /v1/transactions/{id}/locks` | Lock objects for the transaction: `{"objects": [...], "mode": "read"\|"write"}`; the lock ends with it. |
| `GET /v1/transactions/{id}/objects` | The objects the transaction wrote, as it sees them (pending state, `null` for one it deleted), with `created`; pages of 200 (`?after=<id>`, answer `next`). Only its owner. |
| `POST /v1/transactions/{id}/end` | Make it valid: `{"expect": {id: version}, "dry_run": false}` (both optional). Answer: the order result of the end (`txn`, `_written`). With `dry_run` the end runs with its hooks and checks against the pending state and is rolled back: the transaction stays open, a failure only answers. |
| `POST /v1/transactions/{id}/rollback` | Throw it away (state `rolledBack`). |
| `DELETE /v1/transactions/{id}` | An administrator aborts someone else's transaction (state `aborted`, cause `broken`). |

An order joins a transaction with `"transaction": "<id>"` in its body. Without it (or with
`null`), an order is what it always was (way A). Only the account that opened the transaction
uses it; for module code that is the same module acting as the same carrier.

The transaction as answered:

```json
{"id": "…", "state": "open", "owner": "…", "deadline": "2026-12-24T10:00:00Z",
 "objects": 12, "created": "…", "ended": null, "cause": null, "txn": null, "seq": null}
```

`state` is one of `open`, `ending`, `committed`, `rolledBack`, `aborted`. `ending`: the end runs
(it takes no further requests and keeps its locks); it leads only to `committed` or `aborted`. `txn` is the transaction number
of the end (versions written by it carry it). `cause` of an aborted one: `expired`, `rejected`
(with the error in `error`), `broken`. `seq`: the place of the end in the tenant's order of
commits (below), set when it is `committed`.

### Order of ends

A long transaction may become valid after one begun later. The number that follows the order in
which transactions became valid is `seq`: every committed writing order and every end takes the
next `seq` of its tenant right before its commit (gap-free, strictly growing, in commit order).
The requests of a transaction take none; only its end does. A reader that follows the changes in
order (backup, a git export) takes `seq`: `GET /v1/transactions/{id}` answers it, the backup lists
the rows under it. `txn` (the version of the objects) comes from the begin of the end's request
and is not in commit order across transactions; it orders the versions of one object only.

### Several writes of one object

Orders of one transaction that write the same object one after the other leave one version: the
state after the last of them, under the end's `txn`. The states in between are never valid and
never readable; `GET /v1/objects/{id}/versions` lists the transaction once. A transaction is one
step.

### Dry runs

An order with `dry_run` in an open transaction runs against its pending state (it sees what the
transaction wrote) and changes nothing: neither the transaction nor its objects, counters or
locks. A failing dry run only answers; it does not abort the transaction. `end` with `dry_run`
runs steps 0 to 4 below with all hooks (filter, placement, transaction hooks once there are any)
and the kernel's checks, then rolls back: the transaction stays open.

## Answers to the module builders

- **Other modules in a transaction (K-a).** Everything a request of the transaction does runs in
  it: the operations of the order, the hooks of every module they trigger (also hooks of foreign
  types attached in it), and operations of other modules the module code calls within the request.
  What they write is pending as well. For module code the entry through WIT
  (`conn.beginTransaction`, `tx`) is still open; until then an order with `transaction` is the way.
- **Who holds the locks (K-b).** The transaction owns them: a lock with the id `tx_<id>`, holder
  the owner (for module code its carrier), until the deadline. A request of the transaction writes
  past this lock whoever presents the other locks: a drone's lock on the work item, presented with
  the request, and the transaction's lock do not collide. Writing **outside** the transaction an
  object it has written is refused (`lock.held`), also for its owner: the pending version would
  otherwise sit beside a newer valid one. Data that must be written outside (progress, portion
  markers) belong on an object the transaction does not write, or are written in it. An object
  the transaction has not written yet stays writable outside until it does.
- **A broken lock (K-c).** Breaking the lock of a transaction (`DELETE /v1/locks/tx_<id>?break=true`
  with `grant`), or releasing it, aborts the transaction (`cause` `broken`). Refreshing it is
  refused: the deadline is not moved.
- **Lost answers and orphans (K-d).** `GET /v1/transactions/{id}/objects` shows what the
  transaction wrote as it sees it, so a repeated step can tell its work is there.
  `GET /v1/transactions?state=open` names the caller's open transactions (for module code those of
  its carrier and module), so an orphan is found and rolled back; otherwise the deadline ends it.
- **Limits and long ends (K-i).** See [Limits](#limits). While the end runs the state is `ending`;
  a caller that lost the answer reads `GET /v1/transactions/{id}` until it is `committed` or
  `aborted` (a step answers `more: true` meanwhile).
- **The id as a value (contract question 4).** The id of an open transaction may be written as an
  attribute value of any object outside the transaction (for example on the work item): the kernel
  never resolves such values. Only an object the transaction itself has written is refused
  outside it (above).

## Failures

- **Temporary conflicts refuse only the request:** `lock.held` (another holds a lock on an object
  the order writes), `value.reserved` (another open transaction wrote the same unique value),
  `order.retry` and `tenant.busy`. Nothing of the request stays; the transaction stays open and
  the caller tries again or rolls back. The kernel does not wait and does not move the deadline.
- **Any other error aborts the whole transaction**: rights, hooks, integrity, uniqueness against a
  valid value, the limits below, and errors of `end`. The state becomes `aborted` with the error
  as cause, all pending versions go, all its locks end.
- An order naming a transaction that is not open fails with `tx.not_open` (with its state);
  past its deadline with `tx.expired` (and the transaction is aborted).

## Data model

- Table `tx`: one row per transaction: `tenant_id`, `id` (uuid), `owner` (account), `module`,
  `state`, `deadline`, `objects` (objects written so far), `expect` (expected versions, jsonb),
  `lease` (its lock id), `cause`, `error`, `created_at`, `ended_at`, `txn` (number of the end).
  Not in the backup (volatile), not an object (it would itself be written in a transaction).
- Table `tx_object`: per transaction the objects it wrote, with what the end needs: the kinds of
  change rows, flags (created, changed, link end, type attached or detached, search index,
  freeze), and the version the object had before the transaction.
- Columns `pending_tx` and `closing_tx` (uuid, NULL by default) on every versioned table: the
  type tables `t_*`, the reference tables `r_*`, `object_state`, `object_type`, `object_room`,
  `content`, `text_part`. An empty mark means "as always" (way A); no data is rewritten.
  - A **pending version** carries `pending_tx = T`. Between requests it is parked with
    `valid_to = valid_from`: an empty span of validity.
  - A valid version the transaction ends carries `closing_tx = T` and stays open (`valid_to`
    NULL) for everyone else until the end.

## How reads hide pending versions

Every read of the kernel takes the current state with `valid_to IS NULL` and a state at a version
with `valid_from <= v AND (valid_to IS NULL OR valid_to > v)`. A parked pending version matches
neither, and a version the transaction ends is still current. So reads, lists, searches, views,
FUSE, the history, the backup and the drones' conditions see the last valid state without a
change at each of them. The only reads that list rows regardless of their validity (the history
of an object) leave out rows with `pending_tx`.

Inside a request of the transaction, the kernel first **applies** it within the request's database
transaction: pending versions become current, versions it ends are closed. The request then runs
as any order and sees its own work. At the end of the request the kernel **parks** it again:

1. pending versions closed in the request (written over within the transaction) are deleted;
2. pending versions still current get `valid_to = valid_from` again;
3. versions the request closed get `closing_tx = T` and are reopened.

The database commits only the parked state, so no other session ever sees the applied state. Rows
written in the request get `pending_tx` from a row trigger (`i3cm_tx_row`, active only while the
setting `i3cm.tx` names a transaction); the same trigger marks closed versions with `closing_tx`
and refuses what cannot be parked (deleting or changing a valid version in place:
`tx.unsupported`). Derived tables without versions (`room_anc`, `room_grant`, `person_room`,
`token_hash`, `object_hidden`, the module tables) refuse writes inside a transaction
(`tx.unsupported`): creating or moving rooms, assignments, memberships, tokens and hiding are not
possible in a transaction yet.

The rest of what a request writes beside versions is held back as well:

- change rows (`object_change`) of the request go into `tx_object` and are written at the end;
- `object.last_txn` gets back the version before the transaction;
- the full-text index is not touched (the end indexes the end state);
- filter hooks and filter events wait for the end (a drone must not find work it cannot read);
- the request's transaction number gets no `seq`: nothing of it is in the backup.

## Locks

Writing an existing object takes the transaction's write lock on it (a lease with the id of the
transaction, until its deadline). Nobody else writes it until the transaction ends (`lock.held`).
New objects need no lock: nobody else sees them. `POST /v1/transactions/{id}/locks` locks what the
transaction only reads (or writes later). All of its locks end with it; locks the caller held
before stay.

A lock of the transaction on a whole: whoever writes a part of the whole writes the whole, so a long
transaction on a busy whole blocks it for everyone. Lock what you will write right after opening.

## Unique values

A pending value counts as taken at once: a write of the same `@unique` value by anyone else (an
order or another transaction) is refused with `value.reserved` (with the deadline of the holding
transaction). If the transaction rolls back, the value is free again. A pending value that meets an
already valid one fails as before (`value.not_unique`) and aborts the transaction. `@uniqueIn` is
checked at the end only (see "Open").

## End

`end` is a request of its own, in this order:

0. the expected versions (from `begin`, the orders and `end`) are compared with the valid versions:
   an object the transaction did not write is checked as well (`version.changed`);
1. the transaction is applied; filter hooks and placement rules run on the end state (the filter
   transitions against the state before the transaction);
2. marked objects are frozen;
3. **transaction hooks** run (`run_transaction_hooks`, the place the hook phase `transaction`
   takes);
4. the kernel's checks of the end state (integrity, `@requires`, cardinalities, `@uniqueIn`);
5. switching to valid: in one database transaction all pending versions get `valid_from` and all
   ended versions `valid_to` = the number of the end, the marks go, change rows, `created_txn` and
   `last_txn` are written with that number, the full-text index is written, the locks end, the
   state becomes `committed`, and the end gets its `seq` as the last step. The backup lists all of
   it under that `seq`; nothing is rewritten later.

Any failure in 0 to 4 aborts the transaction (not in a dry run, see above).

## Deadlines and rollback

The deadline is set at `begin` (`ttl`, default 15 minutes, at most the tenant's limit). The kernel
does not extend it. A request after the deadline aborts the transaction; a sweep (every minute)
aborts the expired ones. Rollback and abort delete the pending versions, clear `closing_tx`,
delete the objects the transaction created and end its locks, in one database transaction.
Uploaded contents stay in the blob store until the cleanup finds them without a reference.
Finished transactions are kept for 7 days for `GET`.

## Limits

Per tenant (columns of `tenant`, NULL: the default):

| Limit | Default | Error |
|---|---|---|
| deadline (`tx_ttl_max`, seconds) | `ttl` 15 minutes if not given; at most 1 hour, a tenant may set up to 24 hours | `tx.bad_ttl` |
| objects written per transaction (`tx_objects_max`) | 100 000 | `tx.too_large` (aborts) |
| open transactions per account (`tx_open_max`) | 16 | `tx.too_many` |

## Open

- Module code (`conn.beginTransaction`, `tx.keepOpen`) through WIT.
- `@uniqueIn` and configuration indexes reserve pending values only at the end.
- Rooms, assignments, memberships, tokens, hiding inside a transaction (`tx.unsupported`).
- The end runs within its request: the state `ending` is visible to other requests while it
  runs, but the request answers only when it is done (no polling answer yet).
- Writes per request are tracked over all versioned tables (one statement per table and step);
  to be measured with many types.
- `commit` hooks run per request of the transaction (as for an order); the phase `transaction`
  takes over at the end.

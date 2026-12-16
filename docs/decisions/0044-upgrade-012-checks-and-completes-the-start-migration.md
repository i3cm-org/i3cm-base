# 0044 — `upgrade-012` checks and completes the migration the start makes

- Status: proposed
- Date: 2026-12-09

## Context

A server of 0.12 brings a 0.11 database up to date when it starts: the schema, placements instead
of one room per object, blobs counted per tenant, assignments, tokens and invitations as objects,
and the module sync brings every tenant to the installed modules. This migration at start ships in
the 0.12 releases. A separate conversion command that would replace it had been considered: run
with the server stopped, converting each tenant on its own with a state per tenant, refusing to
start a server on a 0.11 database and closing tenants until they are converted.

What the start does not do, and what an operator cannot see from it:

- transactions written before the kernel counted them per tenant (`txn.seq`) keep no number, so a
  backup reader that reads by number does not see them;
- the history index `object_change` names versions written before 0.12 only where an object was
  locked; a backup reader finds the objects of a transaction through it;
- which parts are now reached by their whole's rights (every `@partOf` passes rights since 0.12);
- which writes of `upgrade` hooks were left out because the object is frozen;
- which rows could not be moved into objects (`credentials_unmoved`);
- which profiles give other rights than before: a profile with a condition or a minus right gives
  nothing until its module's new package is synced and then gives its rights without the
  condition; a new package may drop a block a profile had; a profile of a module left out gives
  nothing, and the blocks it carried are gone;
- the tables and blob files kept for one release, and when they can go.

## Decision

1. The migration stays at the start. `i3cm-server upgrade-012` does not replace it; it checks and
   reports it, and completes what it leaves out.
2. Without an option (or with `--check`) the command only reads: a connection of its own, one
   read-only transaction, no schema change, no file written. It loads the modules as a serving
   instance would and prints JSON on stdout and a short summary on stderr: what the start still
   has to do, modules left out and where they are active, per tenant its state (`done`,
   `pending`, `attention`), what is outstanding, how many transaction numbers would move,
   `partsWidened`, `frozenSkipped`, rows not moved, profiles whose assignments act otherwise
   (`dropped`), the time the check took, what one release kept (tables, blob files), and
   `ready` with what it lacks.
3. `--apply` runs the start migration (it opens the store) and then, per tenant, in transactions
   of their own:
   - numbers for the transactions without one: those first, by commit time where PostgreSQL kept
     it, otherwise by id (the order they were opened in); then the others in their order, whose
     numbers move by that many; the tenant's counter to the last. The gap-free numbering per
     tenant leaves no other way. The check and `--apply` say how many numbers move;
   - the missing rows of the history index for transactions written before 0.12 first started on
     the database (from the creation and every versioned row opened or closed, placements as
     their own kind);
   - the module sync where the tenant is not synced for the running catalog, with the module code
     loaded.

   Every step finds what an earlier run wrote; a run cut off is simply run again. A step that
   fails in one tenant is reported with it, the run goes on with the next tenant and ends with
   exit code 7. It refuses before writing when a module active in a tenant is not loaded
   (`upgrade.modules_not_ready`, unless `--allow-not-loaded`).
4. The writing runs (`--apply`, `--accept-dropped`, `--finish`) hold an advisory lock for their
   whole run. A server does not start while it is held (`upgrade.running`): it checks the lock
   before it opens the store, and again after it recorded its heartbeat, so a run that took the
   lock earlier sees the server and one that takes it later is seen by it. A run refuses while a
   server is live (`upgrade.server_running`), judging each server by the liveness that server
   recorded with its heartbeat. A database without heartbeats (0.11.0) cannot show its servers:
   the check says so and the writing runs need `--servers-stopped`.
5. The module sync keeps what it reported beyond its changes (`frozenSkipped`, `partsWidened`) with
   the tenant's record for the catalog, so the check names it also when the server's start did the
   sync. When a sync replaces a profile whose rows carried a condition, a minus right or a block
   the new package lacks, it records that (`profile_replaced`); the check keeps listing such a
   profile until the operator accepts it.
6. A tenant whose assignments reach a profile that blocked and gives nothing now, that lost a
   block, or that acts or will act without its condition, is in `attention` until the operator
   accepts it with `--accept-dropped <tenant>` (recorded with who and when, and in the audit
   trail). The tenant is not closed: the start serves it as before; the command only says so and
   makes `--finish` wait. Ending such assignments, or building new ones from the data, is the
   operator's or the module's (`upgrade` hook). A module that is held, or active but not loaded,
   cannot be accepted away: `--finish` refuses with `upgrade.module_unresolved` until it loads or
   is deactivated or removed.
7. `--finish` runs `--apply` and then, only when the instance is ready (start done, every tenant
   done, no unmoved row, no blob without a file, no live server) and with the data directory:
   moves content still held in the database to files (an existing file with other bytes is
   written again first), gives every blob a tenant names the file of its tenant (a link to the
   shared file), checks each by SHA-256 and size and makes the link durable. Only when every blob
   checks, and after looking for live servers again, it removes the files of the shared layout
   and drops the tables one release kept, by exact name (`token_moved`, `invitation_moved`, the
   former `assignment`, the empty `credentials_unmoved`), never a table the catalog maps. What
   rows of such a table counted in the tenants' blobs is taken out of the counters first. A blob
   without a file or with other bytes stops it before anything is removed (exit code 7). It
   cannot be undone; a backup taken before is the only way back.

## Alternatives considered

**A separate conversion command instead of the migration at start**, run with the server stopped,
with a state per tenant and tenants closed until converted. It would duplicate a migration that
ships and works, add a second way into the database and a closed state for tenants that every
route would have to know. What it was meant to make visible — the state per tenant, what widens,
what could not be moved, the time it takes — the check gives without it, and the steps the start
cannot take on a running server are the ones `--apply` and `--finish` add.

**Closing a tenant while profiles with conditions are dropped.** Safer for rights, but it would
again need a closed state in every route; the consent before `--finish` makes the case visible
without taking a tenant away from its users.

**Giving old transactions numbers without moving the others** (numbers below 1, or after the
last). Numbers below 1 break the counting from 1; numbers after the last put old transactions
after new ones. Moving the numbers once, with a new full backup afterwards, keeps the numbering
gap-free and in order.

## Consequences

- A server of 0.12 still starts on a 0.11 database without asking; the check is the way to look
  first, also on a copy of the database, the data directory and the modules volume.
- The numbers of transactions move once where some had none. A backup taken before `--apply` is no
  base for later changes; a new full backup is needed afterwards and backup readers start over.
  Telling the backup readers of the instance this by themselves is open until backups that ship
  changes by number are part of the kernel.
- The rights of profiles that had a condition are not taken back by the kernel; the report and the
  consent make them visible, nothing more.
- The rate per million objects is measured by the tests and given in the operator documentation.
  It covers the numbering and the history index on an instance migrated at start; the start
  migration itself, the module sync and the file work of `--finish` are not in the figure.
- A stock with the product's own modules, restoring a backup and comparing the rights of every
  account before and after are not tested by this change.

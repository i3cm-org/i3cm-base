# 0044 — `upgrade-012` checks and completes the migration the start makes

- Status: proposed
- Date: 2026-12-09

## Context

A server of 0.12 brings a 0.11 database up to date when it starts: the schema, placements instead
of one room per object, blobs counted per tenant, assignments, tokens and invitations as objects
(generators and settings follow the same way), and the module sync brings every tenant to the
installed modules. The plan for 0.12 had foreseen a separate command, run with the server stopped,
that converts each tenant on its own, keeps a state per tenant, refuses to start a server on a
0.11 database and closes tenants until they are converted. By the time it was due, the migration
at start had been built, released in the 0.12 previews and used on test and demo instances.

What the start does not do, and what an operator cannot see from it:

- transactions written before the kernel counted them per tenant (`txn.seq`) keep no number, so a
  backup reader that reads by number does not see them;
- the history index `object_change` names versions written before 0.12 only where an object was
  locked; a backup reader finds the objects of a transaction through it;
- which parts are now reached by their whole's rights (every `@partOf` passes rights since 0.12);
- which writes of `upgrade` hooks were left out because the object is frozen;
- which rows could not be moved into objects (`credentials_unmoved`, and so on);
- which profiles give other rights than before: a profile with a condition or a minus right gives
  nothing until its module's new package is synced and then gives its rights without the
  condition; a profile of a module left out gives nothing, and the blocks it carried are gone;
- the tables and blob files kept for one release, and when they can go.

## Decision

1. The migration stays at the start. `i3cm-server upgrade-012` does not replace it; it checks and
   reports it, and completes what it leaves out.
2. Without an option (or with `--check`) the command only reads: a connection of its own, one
   read-only transaction, no schema change, no file written. It loads the modules as a serving
   instance would and prints JSON on stdout and a short summary on stderr: what the start still
   has to do, modules left out and where they are active, per tenant its state (`done`,
   `pending`, `attention`), what is outstanding, `partsWidened`, `frozenSkipped`, rows not moved,
   profiles whose assignments act otherwise (`dropped`), the time the check took, and what one
   release kept (tables, blob files).
3. `--apply` runs the start migration (it opens the store) and then, per tenant, in transactions of
   their own: numbers for the transactions without one (those first, in the order of their id,
   then the others in their order; the tenant's counter to the last), the missing rows of the
   history index for transactions written before 0.12 first started on the database (from the creation and every versioned row opened or closed, placements as their
   own kind), and the module sync where the tenant is not synced for the running catalog, with the
   module code loaded. Every step finds what an earlier run wrote; a run cut off is simply run
   again. It refuses before writing when a module active in a tenant is not loaded
   (`upgrade.modules_not_ready`, unless `--allow-not-loaded`) and while a serving instance of the
   database is live (`upgrade.server_running`).
4. The module sync keeps what it reported beyond its changes (`frozenSkipped`, `partsWidened`) with
   the tenant's record for the catalog, so the check names it also when the server's start did the
   sync. When a sync replaces a profile whose rows carried a condition or a minus right, it records
   that (`profile_replaced`); the check keeps listing such a profile until the operator accepts it.
5. A tenant whose assignments reach a profile that blocked and gives nothing now, or that acts or
   will act without its condition, is in `attention` until the operator accepts it with
   `--accept-dropped <tenant>` (recorded with who and when, and in the audit trail). The tenant is
   not closed: the start serves it as before; the command only says so and makes `--finish` wait.
   Ending such assignments, or building new ones from the data, is the operator's or the module's
   (`upgrade` hook).
6. `--finish` runs `--apply` and then, when every tenant is `done` and no server runs: moves
   content still held in the database to files, gives every blob a tenant names the file of its
   tenant (a link to the shared file), removes the files of the shared layout, and drops the
   tables one release kept (`*_moved`, the former `assignment`). What rows of such a table counted
   in the tenants' blobs is taken out of the counters first. The backup taken before the upgrade
   is the only way back, before and after `--finish`.

## Alternatives considered

**A separate conversion command instead of the migration at start**, run with the server stopped,
with a state per tenant and tenants closed until converted. It would duplicate a migration that works and is in use, add a second way into the database and a
closed state for tenants that every route would have to know, and the instances it was meant for
are test and demo instances. What it was meant to make visible — the state per tenant, what
widens, what could not be moved, the time it takes — the check gives without it, and the steps the
start cannot take on a running server are the ones `--apply` and `--finish` add.

**Closing a tenant while profiles with conditions are dropped.** Safer for rights, but it would
again need a closed state in every route; the consent before `--finish` makes the case visible
without taking a tenant away from its users.

## Consequences

- A server of 0.12 still starts on a 0.11 database without asking; the check is the way to look
  first, on a copy of the database and the data directory if wanted.
- The numbers of old transactions change once; a backup reader starts over after the upgrade.
- The rights of profiles that had a condition are not taken back by the kernel; the report and the
  consent make them visible, nothing more.
- The rate per million objects is measured by the tests and given in the operator documentation.

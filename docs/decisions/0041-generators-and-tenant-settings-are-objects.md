# 0041 — Generators, their templates and the settings of a tenant are objects; each run is a version

- Status: proposed
- Date: 2026-12-09

## Context

[0035](0035-tokens-and-invitations-are-objects.md) made tokens and invitations objects so that the
history of a tenant and an incremental backup can follow its objects. Two more parts of a tenant's
state were still kernel rows changed in place: generators (`generator`, with `generator_template`,
`generator_run` and `generator_notice`) and four columns of `tenant`: the time zone and the search
configurations a tenant administrator sets, and development mode with the time it was switched on,
which the operator sets ([0039](0039-development-mode-later-per-tenant-and-one-way.md)). Creating,
changing or resuming a generator, a run and a change of the time zone left no version and no commit
number, and a backup of the objects would have left them out.

A generator's run log was a row per occurrence, claimed with `FOR UPDATE SKIP LOCKED`, with the
container that ran it. A template kept the hash of the content it was given, which the blob
collector had to cross-check.

## Decision

1. Every generator is an object `base:Generator`, every template an object
   `base:GeneratorTemplate`, and every tenant has one object `base:TenantSettings`, all in the park
   room of `base`, `@noFreeze`. Ids of accounts, generators and objects are id-valued text
   attributes, as in [0035](0035-tokens-and-invitations-are-objects.md); the JSON of a generator's
   target and rules and of a template's types, texts and links is kept as text (the type system
   has no free JSON attribute). A template is no part (`@partOf`) of its generator: it ends with it
   by the kernel's code, so it needs no rooms of a whole and no freeze cascade.
2. Only the kernel writes the three types: the routes `/v1/generators…`, the host function
   `generator` of module code, the scheduler, `PUT /v1/tenant/time-zone`,
   `PUT /v1/tenant/search-configs` and the switch to development mode. Every order that creates,
   changes, places, removes, deletes or links one is `base.managed`. No profile reads generators
   and templates through the object API: users reach them only through their routes, which check
   the origin as before. `base:admin` reads `base:TenantSettings`.
3. Each run is a version of its generator: `lastRun` (`due`, `doneAt`, `result`, `error`,
   `created`), `runs`, `failures` and `notice` change with it. The run that succeeds writes that
   version in its own order, under the order's transaction, after locking the generator's object
   (`SKIP LOCKED`), comparing `lastRun.due` with the occurrence and reading the generator again;
   it runs with what it reads then (a changed identity or operation leaves the occurrence for the
   next pass). An occurrence runs exactly once with several main containers, as before. What the
   run created (the clones' ids by their local names, or the operation's answer) goes into that
   version before the order commits.
4. A run that does not happen because of a real failure, or is skipped because its module is
   missing or inactive, is written as a version in a short transaction of its own, unless another
   container holds the generator. A passing conflict (`lock.held`, `lock.expired`,
   `version.changed`, `order.retry`, `tenant.busy`) writes nothing: the occurrence stays open and a
   later pass runs it while it is still due. The due occurrence is the latest one at or before
   now; one still waiting when the next is due gives way to it, as missed occurrences were never
   made up.
5. A run holds its generator until it commits. A change through the routes waits for it at most
   5 seconds and then answers `409 generator.running`.
6. A template names the object it takes its content from (`contentFrom`), not a hash: a run reads
   that object's content as it is then (`content.none` if it has none, `template.source_gone` if
   it was deleted). Creating or replacing a template checks that the account the generator runs
   as can read that object; the routes show the content's details only to a caller who may read
   it. A template no longer holds a blob, so the blob collector no longer cross-checks templates.
7. The columns of `tenant` the kernel reads on every request stay, derived from
   `base:TenantSettings`: each write of the object sets them in the same transaction, and every
   start and module sync derives them again where they differ, each tenant under the lock of its
   row, which every writer of the settings takes first, so a derivation never writes an older
   value than the row holds. Development mode is never switched off by a derivation: an object
   that says `false` for a development tenant (an earlier state restored, say) is logged and left.
   A new tenant gets its object in the order that sets it up.
8. At start the kernel moves the rows of the former generator tables into objects with the same
   ids, one tenant per transaction, recorded in `kern_migration`. The latest finished run, with
   what it created, becomes `lastRun`, the notice `notice`. A template's content becomes the
   object it was taken from where that object still holds it; where it changed or went, the
   content the template was given (its blob still the tenant's) is kept for the template as an
   object `base:TemplateContent` of the kernel, and logged, so that no run takes other content than
   before. A row that cannot be moved (no id or identity, an object has its id, a template whose
   generator was not moved) is copied to `generators_unmoved` and logged; it is not tried again.
   The rows stay in their tables; when every existing tenant is moved, the tables are renamed
   `*_moved` for one release with all their rows, the earlier runs among them. A tenant without
   the park room of `base` yet waits for its module sync. Every tenant without a settings object
   gets one from its columns.
9. Kernel tables that stay tables, and why:
   - fleeting or derived: `token_hash`, `token_use`, `invitation_attempt`, leases, upload
     sessions, pickups, idempotency keys, WOPI state, filter events, drone errors, sync state
     (`tenant_sync`, `module_held`), `server_instance`;
   - instance-wide, not a tenant's: `tenant` (id, name, root room, operator flag), module installs,
     `schema_state`, `instance_secret`, host state, registry sources, install requests;
   - mirrored by objects already ([0026](0026-modules-and-profiles-are-objects.md)):
     `module_active`, `module_version`, `module_room`, `module_carrier`, the profile tables;
   - bookkeeping without a secret ([0035](0035-tokens-and-invitations-are-objects.md)):
     `bridge_token`, `host_renewal`; mappings and records with their own audit: `person_room`,
     `object_hidden`;
   - `generators_unmoved` (rows kept for the operator); `schedule_run` was never used and is no
     longer created.

## Alternatives considered

- **References instead of id attributes** (`identity`, `owner`, `generator`, `contentFrom`): every
  account and every object a template takes its content from would show generators as an end, and
  rights paths would run over them. Nothing reads them along those ends; 0035 set the precedent.
  The price: deleting or purging the object a template takes its content from leaves the template
  pointing at it, and its next run fails with `template.source_gone`.
- **The run log as rows of its own, as before, or a side table for the latest run:** a backup and
  the history would miss the runs, and exactly once would need a second record beside the
  object's. A version per run costs about 2.4 KB with its indexes, its line in `object_change`
  and its transaction in `txn` and `txn_audit`, measured once with the test
  `the_versions_of_runs_are_measured`: some 3.5 MB a day for a module schedule that runs every
  minute, about 58 KB a day for an hourly generator. Versions are never trimmed.
- **Deriving what a run created from its transaction** (the objects created under the
  transaction of the run's version): for an operation the run keeps the operation's answer, which
  is no object; for clones it keeps the ids by the templates' local names, which the objects do not
  carry; and the hooks of the run create objects under the same transaction. So the run writes it
  into its version instead, as `lastRun.created` (capped at 16 KiB).
- **Closing an occurrence on a passing conflict, as before:** one busy moment at the due time of a
  monthly generator would lose the month.
- **Keeping the content's hash in the template (a snapshot):** a template would name a blob the
  object no longer has, and the collector would keep cross-checking a second place. Templates are
  edited through their routes; a series that needs fixed content names an object that keeps it.
  Only the move of templates of an earlier version keeps their content, where it would otherwise
  change, as kernel objects.
- **Readable by `base:admin`, like tokens:** generators of users would show to administrators and
  in module code that reads the park room, beside the routes that decide by origin. The routes
  stay the only way.
- **Reading the time zone and the other settings from the object on every request:** the columns
  are read on every request with the context; derived, they cost nothing more, and every start
  rebuilds them.
- **Deleting the rows of the former tables as they move, or dropping the tables after the move:**
  the earlier runs would be lost, and nothing would be left to compare with after a failed
  upgrade. The rows stay and the tables are renamed for one release.

## Consequences

- Every change of a generator, every run, every change of the time zone, the search
  configurations or development mode is a version with a commit number in its tenant: the
  incremental backup and the history see them, with what each run created.
- Generator state is reachable only through the routes and in a backup, not through the object
  API. A tenant administrator does not see the runs of other users' generators.
- A template's clones take the content its object has at the run, not the content it had when
  the template was made.
- After a restore of the objects the columns of the tenant are derived again at the next start;
  a restore into a running server must rebuild them too. A restore of an earlier state does not
  switch development mode off. `generators_unmoved` is not part of a backup.
- Purging an account purges the generators it owns or runs as, with their templates and the
  content kept for them.
- An older server neither sees nor runs the moved generators: no rolling update across this
  change, and going back means restoring the dump taken before.

# 0041 — Generators, their templates and the settings of a tenant are objects; each run is a version

- Status: proposed
- Date: 2026-12-09

## Context

[0035](0035-tokens-and-invitations-are-objects.md) made tokens and invitations objects so that the
history of a tenant and an incremental backup can follow its objects. Two more parts of a tenant's
state were still kernel rows changed in place: generators (`generator`, with `generator_template`,
`generator_run` and `generator_notice`) and four columns of `tenant` that a tenant administrator
sets (`time_zone`, `development`, `development_since`, `search_configs`). Creating, changing or
resuming a generator, a run and a change of the time zone left no version and no commit number,
and a backup of the objects would have left them out.

A generator's run log was a row per occurrence, claimed with `FOR UPDATE SKIP LOCKED`, with the
container that ran it. A template kept the hash of the content it was given, which the blob
collector had to cross-check.

## Decision

1. Every generator is an object `base:Generator`, every template an object
   `base:GeneratorTemplate`, and every tenant has one object `base:TenantSettings`, all in the park
   room of `base`, `@noFreeze`. Ids of accounts, generators and objects are id-valued text
   attributes, as in [0035](0035-tokens-and-invitations-are-objects.md); the JSON of a generator's
   target and rules and of a template's types, texts and links is kept as text (the type system
   has no free JSON attribute).
2. Only the kernel writes the three types: the routes `/v1/generators…`, the host function
   `generator` of module code, the scheduler, `PUT /v1/tenant/time-zone`,
   `PUT /v1/tenant/search-configs` and the switch to development mode. Every order that creates or
   changes one is `base.managed`. No profile reads generators and templates through the object
   API: users reach them only through their routes, which check the origin as before. `base:admin`
   reads `base:TenantSettings`.
3. Each run is a version of its generator: `lastRun` (`due`, `doneAt`, `result`, `error`), `runs`,
   `failures` and `notice` change with it. The run that succeeds writes that version in its own
   order, under the order's transaction, after locking the generator's object (`SKIP LOCKED`) and
   comparing `lastRun.due` with the occurrence: an occurrence runs exactly once with several main
   containers, as before. A run that does not happen (skipped, a passing conflict, a failure) is
   written as a version in a short transaction of its own. The list of recent runs is read from
   the versions. The due occurrence is the latest one at or before now; one still waiting when
   the next is due gives way to it, as missed occurrences were never made up.
4. What a successful run created is fleeting and stays out of the object: `generator_created`
   (the last 100 per generator). Which container ran a run is no longer kept.
5. A template names the object it takes its content from (`contentFrom`), not a hash: a run reads
   that object's content as it is then (`content.none` if it has none). A template no longer holds
   a blob, so the blob collector no longer cross-checks templates.
6. The columns of `tenant` the kernel reads on every request stay, derived from
   `base:TenantSettings`: each write of the object sets them in the same transaction, and every
   start rebuilds them from the object (a restore of the objects included).
7. At start the kernel moves the rows of the former generator tables into objects with the same
   ids, one tenant per transaction: the latest finished run becomes `lastRun`, the notice
   `notice`, what earlier runs created `generator_created`, a template's content the object it was
   taken from. A row that cannot be moved (no id or identity, an object has its id, a template
   whose generator was not moved) is kept in `generators_unmoved` and logged. When no row of an
   existing tenant is left, the former tables are renamed `*_moved` for one release. A tenant
   without the park room of `base` yet waits for its module sync. Every tenant without a settings
   object gets one from its columns.
8. Kernel tables that stay tables, and why:
   - fleeting or derived: `generator_created`, `token_hash`, `token_use`, `invitation_attempt`,
     leases, upload sessions, pickups, idempotency keys, WOPI state, filter events, drone errors,
     sync state (`tenant_sync`, `module_held`), `server_instance`;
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
- **The run log as rows of its own, as before:** a backup and the history would miss the runs,
  and exactly once would need a second lock beside the object's. A version per run costs about
  600 bytes of rows: some 0.8 MB a day for a schedule that runs every minute, measured with the
  test `generators_and_settings_are_objects_with_versions`.
- **Keeping the content's hash in the template (a snapshot):** a template would name a blob the
  object no longer has, and the collector would keep cross-checking a second place. Templates are
  edited through their routes; a series that needs fixed content names an object that keeps it.
- **Readable by `base:admin`, like tokens:** generators of users would show to administrators and
  in module code that reads the park room, beside the routes that decide by origin. The routes
  stay the only way.
- **Reading the time zone and the other settings from the object on every request:** the columns
  are read on every request with the context; derived, they cost nothing more and cannot drift.
- **Dropping the former tables right after the move:** nothing would be left to compare with
  after a failed upgrade, and earlier runs would be lost. They are renamed for one release.

## Consequences

- Every change of a generator, every run, every change of the time zone, the search
  configurations or development mode is a version with a commit number in its tenant: the
  incremental backup and the history see them.
- A template's clones take the content its object has at the run, not the content it had when
  the template was made.
- Purging an account purges the generators it owns or runs as, with their templates.
- An older server neither sees nor runs the moved generators: no rolling update across this
  change, and going back means restoring the dump taken before.

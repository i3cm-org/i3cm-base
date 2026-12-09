# 0042 — Backup reads the tenant's numbered transactions; restore writes rows, then contents

- Status: proposed
- Date: 2026-12-07

## Context

A dump of the database and a copy of the data directory save the whole instance at one point in
time. Operators also need to save tenants one by one while the instance runs, copy only what changed
since the last run, keep the history, and restore a single tenant into another instance, also as it
was at an earlier transaction. Each tenant already numbers its transactions without gaps, and every
row of history names the transaction that opened and closed it. Contents are large files stored by
hash; a tenant should not stay closed while gigabytes of them are copied back.

## Decision

1. A backup reader reads the rows of a tenant per transaction, after a given transaction number,
   in whole transactions, as lines of NDJSON: a head per transaction, then its rows with an `op`
   (`object`, `opened`, `closed`, `state`, `purged`, `redacted`). Rows are named by table and camel-case
   columns; one table list fixes which tables are in the backup and their order, and names every
   table that is left out with its reason. Reading writes nothing and streams: a transaction of
   any size is sent whole without being held in memory.
2. Reading is a right of its own, `backup`, checked in one place and counting only at the backup
   routes; the joker `*` does not include it. It is given only through the profile
   `base:backupReader`, only in the operator tenant, at its root, by a holder of `base:operator`,
   only to drone accounts, only with tokens of at most 90 days (the bridge's included, so a
   deployment's drone renews as any drone). Its scope, the tenants it reads, is an object
   `base:BackupScope` of the operator tenant, written only through operator routes and audited in
   the operator tenant and in each tenant gained or lost; an ended scope keeps its object without
   tenants. A running answer checks the reader again before a piece once 60 seconds have passed
   since its last check and breaks off once the right or the tenant is gone, so nothing leaves
   more than 60 seconds after the last check that passed.
3. Contents are fetched separately by their link and checked against their hash.
4. Removing an object for good is a numbered transaction as well; a restore applies the removals up
   to the transaction it restores to and lists later ones.
5. A restore runs in two phases. `rows` writes every row with the history, derives what the rows
   imply and runs the ordinary module sync: the tenant is usable at once. `contents` puts the files
   in place afterwards, current versions first, writes no rows and runs no module code, and finds
   its tenants by the export they came from. Between both, reading a content answers
   `503 content.not_restored` with `Retry-After`. A missing file never stops it; after the last
   (complete) run a content still missing answers `404 content.lost`.
6. A restore refuses a tenant whose id or name exists; `--as` restores it under a new name and id.
7. What the instance derives (the index of token hashes, the grants of assignments, own rooms,
   hidden objects) is not in the backup; a restore derives it from the rows. The reason given for
   hiding an object is not in the audit trail and is lost.

## Alternatives considered

- **A dump per tenant (`pg_dump` with filters):** no incremental runs, no earlier transaction, and
  restoring into an instance with other tenants would collide on shared sequences.
- **Reading the log of the database (logical replication):** ties the backup to the database
  server and its configuration, and sees rows, not the tenant's transactions.
- **Restoring rows and contents in one step only:** a large tenant would stay closed until every
  file is copied.
- **A flag that closes the tenant during the restore, or gaps in the numbers:** the restore writes
  rows in one database transaction, so the tenant's rows appear complete or not at all (the module
  sync and the contents come after); no extra state is needed.
- **Backup readers in every tenant, with the scope in a table of the kernel:** a tenant
  administrator could make a reader of other tenants' data, and the scope would be neither
  versioned nor in the backup. Readers in the operator tenant, with their scope as objects there,
  keep the decision with the operator and the record with the instance.

## Consequences

- A backup reader reads every row of its tenants, also what no person may read: its token is as
  sensitive as a dump. The short token life, the scope and the check of running answers bound the
  damage of a leak. A restore revokes the tokens of backup readers (their scopes come back as
  objects), so a restored operator tenant is not read by an old reader until it gets new tokens.
- A backup directory is as trusted as a dump of the database. A restore writes rows past every
  check of an order, so whoever can change the directory can make themselves operator or
  administrator of a restored tenant and bring tokens of their own. It has to be stored with the
  same protection as dumps. A restore refuses content rows whose hash could name a path, and
  `--revoke-credentials` revokes every token and invitation; its report names who holds the
  ruling profiles. An authenticity check of the directory is left for later.
- Tokens, devices and invitations are in the backup, so issuing and revoking them are numbered
  transactions too. A restore under the same id brings them back working; under a new name or to
  an earlier transaction, or from a directory that ends before the backup did, they are revoked. Profiles and generators are not in the backup; profiles
  come back through the module sync.
- Every writer of the kernel must leave rows that name their transaction; a table without one has
  to be listed as left out, which a test checks against the schema.
- Redactions are part of the row format and a restore applies them, but this version of the kernel
  does not write them yet; the format has to be kept when redaction is built.

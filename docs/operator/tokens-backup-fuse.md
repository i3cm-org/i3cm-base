# Tokens, backups, FUSE

## Tokens from the command line

```sh
i3cm-server create-token <tenant> <login> [--ttl <days>]
```

prints a token and its expiry (default 90 days, at most 365). Tenant administrators issue and revoke
tokens over the API ([../tenant-admin/](../tenant-admin/README.md)). Only hashes are stored. A token unused
for 90 days lapses (`auth.unused_token`); expired and revoked tokens answer `auth.expired_token` and
`auth.revoked_token`.

## Backups

Objects, versions and texts live in the database; binary contents live in the file store of the data
directory (`I3CM_DATA_DIR`, files per tenant, named by SHA-256 and size; older contents can still be in the database
table `blob` until `i3cm-server migrate-blobs` has moved them). A complete backup of the instance is a
consistent `pg_dump` of the database, a copy of the data directory's content files (one directory per
tenant, plus the shared `blobs/` files written before 0.12; taken right after the dump, with the collector `gc-blobs` not running in between: it removes
only files no row names, so a copy taken then contains every file the dump refers to) and a copy of the
modules directory (installed packages and their sources). The staging area (`staging/`, `tmp/`) holds
unfinished upload sessions and need not be saved; tickets not yet attached may point to blobs a
later collector run removes after a restore, so clients upload again. Restore the modules directory and `blobs/` first, then the
database, then start the server with the same catalog and modules.

Back up and restore the database and the modules volume together, from the same point in time. A
modules volume restored apart from the database still loads packages the database records as
installed at some point (their signatures checked under the current trust); a package the restored
database never saw installed stays out (`module.untrusted`) until it is installed again.

The database holds the instance's secrets (table `instance_secret`), among them the key that
signs precompiled workers on the modules volume (`workers/.cache`). Every database dump contains
it: whoever has a dump and write access to the modules volume can make cache files the server
loads as native code. Keep dumps as protected as the server itself. If the key is missing after a
restore (a dump without it, a new database), the server creates a new one at the start; every cache
file then fails its check, is removed and its worker compiled again once.
`I3CM_WORKER_CACHE=off` runs without the cache.

## Application backup

Beside the dump of the whole instance, a backup reader copies the tenants one by one, as rows and
contents, while the instance runs. It reads what changed since its last run and can restore a single
tenant, also into another instance, also up to an earlier transaction. The reader is a drone account
with the profile `base:backupReader`; the API it uses is described in
[the API reference](../developer/api.md#backup-readers).

### Setting up a reader

1. A tenant administrator creates a drone account with the profile and a token of at most 90 days:
   `POST /v1/drones` with `{"name": "shipper", "profiles": ["base:backupReader"], "ttl": 90}`. The
   profile is refused for any account that is not a drone (`grant.reserved`) and for a drone with a
   token that lives longer (`token.ttl_required`). Rotate the token before it expires.
2. The operator sets the reader's scope, the tenants it reads:

   ```sh
   i3cm-server backup-scope <tenant of the drone> <drone id> --tenants <id>,<id>
   i3cm-server backup-scope <tenant of the drone> <drone id> --all-tenants
   i3cm-server backup-scope <tenant of the drone> <drone id>            # show
   i3cm-server backup-scope <tenant of the drone> <drone id> --end
   ```

   or over HTTP with the operator token: `GET`, `PUT` (`{"tenants": [...], "allTenants": false}`)
   and `DELETE /v1/operator/backup-scopes/{drone}?tenant=<name>`. Each change is audited in the
   drone's tenant and in every tenant it adds or removes. A tenant id the instance does not have is
   refused (`backup.tenant_unknown`); an audit line that cannot be written is a warning in the
   answer, the scope is changed.

A reader in scope reads every row and every content of its tenants, also of objects nobody else may
read, and the history up to the last transaction. Treat its token and what it writes like a dump of
those tenants: keep both as protected as the server. Revoke the token, deactivate the drone or end
the scope to stop it; the next request is refused.

### What a backup holds and what it does not

The directory a reader writes, and `restore` reads:

```
export.json                          {"exportId": "<uuid>", "createdAt": "…"}, written by the reader
tenants.json                         the answer of GET /v1/backup/tenants
changes/<tenant id>/<seq>.ndjson     the rows of changes, the first seq of the file in 20 digits
blobs/<aa>/<bb>/<sha256>             contents, by the first two pairs of hex digits of the hash
```

It holds every transaction with its audit lines, every object, every version of attributes, types,
placements, references, contents and texts, assignments of profiles, the tenant's module records,
and its tokens, devices and invitations (as hashes of their secrets, as the instance stores them).
It does not hold profiles (the module sync writes them again), generators, leases, uploads in
flight and the instance's own secrets. Keep the directory as protected as the server: with it, a
restore under the same id brings back working tokens.

### Restoring

```sh
i3cm-server restore --from <dir> [--tenant <id or name>]... [--as <old>=<new name>]...
                    [--until <seq>] [--phase rows|contents|all] [--complete] [--report <file>]
                    [--export-id <uuid>]
```

A directory without `export.json` is refused (`restore.export_missing`).

The report (JSON) names every tenant with its result, the `exportId` it came from and, per tenant,
`lost`: the contents that became `content.lost`. On standard output a missing content is named by
object id and version; `--report <file>` writes the full report, with the hash of each missing
content, to a file readable by its owner only (mode 0600): keep it like the directory. The report
is printed first; a report file that cannot be written does not undo the restore. Exit codes: 0
when every tenant was restored and no content was lost; 1 when a tenant failed (a tenant whose
module sync or contents run failed after its rows were written counts as failed); 3 when every
tenant was restored but contents were lost; 4 when the `--report` file could not be written.
Options of another phase are refused (`restore.option_invalid`): `--complete` and `--export-id`
belong to `--phase contents`, `--until` to `rows` and `all`.

- `--tenant` picks tenants of `tenants.json` by id or name (repeatable; none: every tenant). A
  name that matches more than one entry is refused (`restore.tenant_ambiguous`); give the id.
- `--as OLD=NEW` restores the tenant `OLD` under the name `NEW` with a new id; the rows keep their
  object ids. Without `--as` the tenant keeps its id and name. A tenant named twice by `--as` is
  refused.
- A tenant whose id (without `--as`) or name already exists in the instance is refused with
  `restore.tenant_exists`; nothing is written for it, the others go on. The report (JSON) names
  every tenant with its result.
- `--until <seq>` restores up to that transaction, for one tenant: with more than one selected it is
  refused. Objects removed for good up to it stay removed;
  removals after it are listed in the report (`purges.later`), not applied. Remove them again with
  `i3cm-server purge-object` if they must stay removed.
- **A restore to a state before a redaction brings the redacted values back.** Redactions up to
  `--until` are applied; one after it is listed in the report, not applied. Redact again after
  such a restore, or restore up to a transaction after the redaction.
- Tokens, devices and invitations are restored with the rows. Under the same id they work as
  before, with two exceptions. The tokens of backup readers (accounts with
  `base:backupReader`) are revoked on every restore, and the readers' scopes come back ended: set
  them again with `backup-scope` and issue new tokens. Every token and open invitation of the
  restored tenant is revoked with `--as` (the copy's get new ids and unusable secrets, so the
  original's keep working), with `--until`, and when the directory ends before the backup did
  (its last transaction is below the tenant's `seq` in `tenants.json`, or that `seq` is missing).
  This happens in a transaction of its own with audit lines (`restore.tokens_revoked`,
  `restore.scopes_ended`); the report counts them (`tokens.revoked`,
  `tokens.invitationsRevoked`, `tokens.reason`, `scopesEnded`).
- Rows that meet rows of the instance (ids or token secrets that exist already) refuse the tenant
  (`restore.rows_conflict`); nothing is written for it. A tenant removed for good and restored
  under the same id is listed as living again.
- Module records are `state` rows: a module whose version was recorded again after `--until` (or
  after the end of a directory that stops early) has no version up to there. The restore records
  its version as unknown (`moduleVersionsUnknown` in the report); the module sync then runs the
  module's upgrade hooks, not its first activation.

The restore runs in two phases:

- **rows** writes every row up to `--until` with the history, applies the removals and redactions, derives what
  the rows imply (room ancestors, the tenant's clock) and runs the ordinary module sync. The tenant is
  usable afterwards. Until its contents are in place, reading a content answers
  `503 content.not_restored` with `Retry-After` (the contents are loaded after the rows have been
  restored), and `GET /v1/backup/tenants` shows `contentsPending: true`. Every restore gives the
  tenant a new `lifeId`, also without `--as`.
- **contents** puts the files in place, current versions first, then older ones, each checked
  against its hash. It writes no rows, starts no module code and may run while the tenant is in
  use. It needs no `--tenant` or `--as`: phase rows recorded the `exportId` of the directory with
  each tenant, and contents serves the tenants restored from this export that still wait. Given,
  `--tenant` and `--as` narrow the choice; when nothing matches, the run is refused
  (`restore.not_pending`). A directory that replaces a lost one (its `export.json` names another
  id) is accepted with `--export-id <the id phase rows reported>`; every file is still checked
  against its hash. A tenant whose contents are all gone meanwhile (its objects removed for good)
  stops waiting at any run. Each file is copied into the data directory and checked against its
  hash and size while it is copied; the instance never shares a file with the directory. A file
  missing in the directory or not matching its hash is reported (as a count and by object and
  version; the hashes only in the `--report` file), never a reason to stop. Without `--complete` the tenants keep
  waiting, so the run can be repeated while the reader is still downloading; it skips files
  already there. With `--complete` the run is the last: the missing files are written to the
  tenant's audit (`restore.contents_missing`, with count, object ids and versions, no hashes),
  the tenant no longer waits, and a content still missing answers `404 content.lost`.
- **all** (the default) does both, the contents run as a complete one. If it stops between the two
  (a crash, an interrupted run, a failed contents run: the report keeps what the rows phase did),
  the tenant's rows are in: continue with `--phase contents --complete`. A contents run with no
  tenant waiting is refused (`restore.not_pending`).

Finish the contents promptly. While a tenant waits, its users get `503 content.not_restored` for
every content not yet in place. After the complete run, a content that was not in the directory
answers `404 content.lost`; uploading the file again does not heal the old version. The loss ends
when the object is redacted with a replacement content or removed for good
(`i3cm-server purge-object`).

The modules the tenant used must be installed in the same or a newer version
(`restore.module_missing`, `restore.module_older`). Redactions up to `--until` are applied: their
values replace those of the earlier versions, and a replaced content points to its replacement, so
only that is loaded. Later redactions are listed in the report, not applied.

## FUSE and containers

The program `i3cm` mounts the data as a file system (`i3cm-mount <dir>`). That needs `/dev/fuse`:

* on a normal host or VM: install `fuse3`;
* in Docker: `--device /dev/fuse --cap-add SYS_ADMIN`;
* in an unprivileged Proxmox LXC container: enable the feature `fuse=1` for the container, then restart it.

Without FUSE, the same tools work on tree paths with the `i3cm-` prefix (`i3cm-ls /dms:filing`,
`i3cm-grep -rn …`), with `i3cm-cd` or `I3CM_PWD` as the working path. Agents can also use the tools over
HTTP without installing anything (`POST /v1/tools/exec`, see [../developer/tools.md](../developer/tools.md)).

A tool call the server runs that walks the tree (`find`, `grep -r`, `ls -R`, `tree`, and what
`find -exec` runs) lists at most 20,000 entries and takes at most 30 seconds. Beyond either it
answers `tools.too_large` (`params.limit` says `nodes` or `time`) and no partial result: on a
large tenant, a `find` from the root of a big view fails with this error instead of running into
a timeout. The limits are fixed (no setting). Users narrow the call:
`-maxdepth N`, a deeper working directory or path (a group of a view), or a more specific view.

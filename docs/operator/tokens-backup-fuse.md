# Tokens, backups, FUSE

## Tokens from the command line

```sh
i3cm-server create-token <tenant> <login> [--ttl <days>] [--label <label>] [--out <file>] [--json]
```

prints a token on stdout and its expiry and id (`id: …`) on stderr (default lifetime 90 days, at
most 365). `--label` names the token (at most 200 characters, default `command line`). With `--out`
the token goes into a new file with mode 0600 and the output names only its id, expiry and the
file; an existing file is never overwritten (exit code 2, `out.exists`). With `--json` the answer is
one object (`id`, `expiresAt`, `label`, and `token` or `tokenFile`). The command writes a line in
the tenant's audit trail (`cli.create_token`, never the token); see
[tenants-and-modules.md](tenants-and-modules.md#commands-for-scripts-and-controllers) for exit codes. A token from the command line also opens the operator routes for
a person holding `base:operator` ([tenants-and-modules.md](tenants-and-modules.md#the-operator-surface-over-http));
one issued through a browser session never does. Tenant administrators issue and revoke
tokens over the API ([../tenant-admin/](../tenant-admin/README.md)). Only hashes are stored. A token unused
for 90 days lapses (`auth.unused_token`); expired and revoked tokens answer `auth.expired_token` and
`auth.revoked_token`. Tokens, devices and invitations are objects of their tenant carrying the hash
of their secret, never the secret: a dump or a backup of the objects holds the hashes, and a tenant
restored whole under its id lets its tokens in again (the server rebuilds its index of hashes at
start; `i3cm-server repair token-hash` does so on demand).

`create-token --label` and `init-tenant --label` refuse a label that starts with `personal tool`
(compared without regard to case, leading blanks ignored; `token.bad_label`, exit code 2): that
name is kept for personal tool tokens, which a person issues over the API for a tool of their own
([api.md](../developer/api.md#tokens)). A transaction whose `token_label` reads `personal tool` or
`personal tool: <label>` was written with such a token, on behalf of the person in `account`.
Such a token issues no credential: among the operator routes it is refused (`token.tool_cannot_issue`)
at `POST /v1/operator/session`, `POST /v1/operator/tenants`, `POST /v1/operator/tenants/{id}/claim`,
`POST /v1/operator/hosts` and `POST /v1/operator/hosts/{id}/account`.

The account a module acts as (its carrier) gets no token: `create-token` and `invite` for it
answer `token.carrier_refused`. The sign-in refuses any token of such an account (as an unknown
token, `auth.invalid_token`, logged as `a token of a module's carrier was refused`). Tokens it
holds from an earlier version are revoked whenever the server, or a command that opens the
database, starts: per tenant the log has `tokens of modules' carriers revoked` (with `tenant` and
`revoked`) or `tokens of modules' carriers could not be revoked` (with the error; that tenant is
tried again at the next start), then `tokens of modules' carriers revoked at start` with the total
(`revoked`). A restore revokes them too.

## Backups

Objects, versions and texts live in the database; binary contents live in the file store of the data
directory (`I3CM_DATA_DIR`, files per tenant, named by SHA-256 and size; older contents can still be in the database
table `blob` until `i3cm-server migrate-blobs` has moved them). A complete backup of the instance is a
consistent `pg_dump` of the database, a copy of the data directory's content files (one directory per
tenant, plus the shared `blobs/` files written before 0.12 (until `upgrade-012 --finish` removes them); taken right after the dump, with the collector `gc-blobs` not running in between: it removes
only files no row names, so a copy taken then contains every file the dump refers to) and a copy of the
modules directory (installed packages and their sources). The staging area (`staging/`, `tmp/`) holds
unfinished upload sessions and need not be saved; tickets not yet attached may point to blobs a
later collector run removes after a restore, so clients upload again. Restore the modules directory and `blobs/` first, then the
database, then start the server with the same catalog and modules.

People's settings per module are ordinary objects in the database (in rooms recorded in
`person_room`), with their history and their entries in the full-text index: the kernel shows
them to nobody but the person, but every dump and anyone with access to the database reads them,
as everything else. A restore brings them back with their versions. Deleting a person's account
ends the room and the settings at the API but keeps their versions in the database until you
purge the account (`purge-object` on the account removes its personal room and everything that
ever lay there), and in every backup taken before.

A redaction (`i3cm-server redact`, [README.md](README.md#redacting-an-object)) replaces values in
the database and, with `deleteBlob`, removes the replaced files; it does not reach backups taken
before it. Restoring such a backup brings the old values back and the redaction's log entry goes.
Keep each redaction file outside the instance and redact again after a restore, and let backups
that hold redacted values expire by your retention. An application backup (a backup reader) that
runs on receives the redaction as a `redacted` line with the replacements, and for a replaced
content a link to the replacement's bytes; a restore from it applies the redaction
([api.md](../developer/api.md#the-rows-of-changes)). The reader's directory still holds the lines
and files it fetched before the redaction, with the old values, until you remove them there.

Every input typed into an agent's pane (`i3cm sendkeys`, `POST /v1/agents/{a}/pane/keys`) leaves a
line in the audit trail (action `pane.keys`) with who typed, when and how many characters, not the
text. Lines written before 0.13 hold the input word for word, and so does every dump and backup
taken while they exist: a password or token typed into a pane before 0.13 lies there; treat it as
disclosed and rotate it. What the module behind the pane keeps of an input is its own. A snapshot
(`pane.show`) records who looked, not what they saw.

A module operation marked `secretResult` answers its secret once: the kernel does not keep the
answer, and its idempotency store holds only a marker. For a redemption code of an agent account,
the audit line names the account and not the code, and the database and backups hold only the
code's hash.
`i3cm op`, which people use to run such operations with their own token, prints the answer on
standard output only and never writes it to a file or a log.

The full-text index (table `search_doc`) is derived from the objects. A dump may leave it out
(`pg_dump --exclude-table-data=search_doc`); after a restore without it run
`i3cm-server reindex-search` once (or let the server rebuild it in the background: start it after
deleting the rows of `search_state` as well). Comparisons of a restored database table by table
leave `search_doc` and `search_state` out.

Back up and restore the database and the modules volume together, from the same point in time. A
modules volume restored apart from the database still loads packages the database records as
installed at some point (their signatures checked under the current trust); a package the restored
database never saw installed stays out (`module.untrusted`) until it is installed again.
A development tenant stays one in a restored database (the flag is part of the tenant), with the
modules that are active there by themselves; do not restore a development instance's database
into a production instance.

The database holds the instance's secrets (table `instance_secret`), among them the key that
signs precompiled workers and module code on the modules volume (`workers/.cache`, `.cache`).
Every database dump contains
it: whoever has a dump and write access to the modules volume can make cache files the server
loads as native code. Keep dumps as protected as the server itself. If the key is missing after a
restore (a dump without it, a new database), the server creates a new one at the start; every cache
file then fails its check, is removed and its worker or module compiled again once.
`I3CM_WASM_CACHE=off` runs without the caches (`I3CM_WORKER_CACHE=off`: without the workers' only).

## Application backup

Beside the dump of the whole instance, a backup reader copies the tenants one by one, as rows and
contents, while the instance runs. It reads what changed since its last run and can restore a single
tenant, also into another instance, also up to an earlier transaction. The reader is a drone account
of the operator tenant with the profile `base:backupReader`; the API it uses is described in
[the API reference](../developer/api.md#backup-readers).

### Setting up a reader

1. A person with `base:operator` creates a drone account in the operator tenant and gives it the
   profile at the root: `POST /v1/drones` with `{"name": "shipper", "profiles":
   ["base:backupReader"], "ttl": 90}`, or `POST /v1/assignments` for a drone that exists (a
   drone of a deployment, whose tokens then come through the bridge). The profile is refused
   (`grant.reserved`, `params.reason`) in any other tenant (`tenant`), away from the root
   (`root`), from anyone without `base:operator` (`operator`) and for an account that is no drone
   (`holder`); and for a drone with a token that lives longer than 90 days
   (`token.ttl_required`). Every new token of such an account expires within 90 days. A drone
   may hold other profiles beside it (`f:writer`, say); `backup` counts only at the backup routes.
2. The operator sets the reader's scope, the tenants it reads, with the operator secret or as a
   person with `base:operator`:

   ```sh
   curl -X PUT -H "Authorization: Bearer $I3CM_OPERATOR_TOKEN" -H "Content-Type: application/json" \
        -d '{"tenants": ["<tenant id>", "<tenant id>"]}' $URL/v1/operator/backup-scopes/<drone id>
   curl -X PUT ... -H "Content-Type: application/json" -d '{"allTenants": true}' \
        $URL/v1/operator/backup-scopes/<drone id>
   curl ... $URL/v1/operator/backup-scopes/<drone id>              # show
   curl ... $URL/v1/operator/backup-scopes                         # every scope
   curl -X DELETE ... $URL/v1/operator/backup-scopes/<drone id>    # end
   ```

   The scope is an object `base:BackupScope` of the operator tenant, written only through these
   routes (`base.managed` for orders). `allTenants` takes in tenants made later, each with an audit
   line. Each change is audited in the operator tenant and in every tenant the drone gains or
   loses. A tenant id the instance does not have is refused (`backup.tenant_unknown`), a body
   with no tenants and without `allTenants`, or with tenants beside `allTenants: true`, too
   (`backup.bad_scope`), an account that is
   no drone of the operator tenant too (`backup.not_a_drone`); an audit line that cannot be
   written in a tenant is a warning in the answer, the scope is changed. An ended scope stays as
   an object without tenants; setting a new one changes it. A tenant restored under its id
   rejoins every scope that still names it (and the scopes with `allTenants`), with an audit
   line. These lines are written after the change, the creation or the restore has been
   committed: a reader may read the tenant before its line exists, and the line comes as a later
   transaction than the ones it read then; a crash in between leaves the change without its
   line.

A reader in scope reads every row and every content of its tenants, also of objects nobody else may
read, persons' settings and the hashes of tokens and invitations, and the history up to the last
transaction. Giving a reader a tenant is trust in the operator, which the tenant sees in its audit
(the lines of the scope). Treat its token and what it writes like a dump of those tenants: keep the
token in a file only the reader's process can read, and both as protected as the server. The right
comes only from `base:backupReader` itself: a module profile that names the art `backup`, or one
that includes the profile, gives nothing. Revoke the token, deactivate the drone, end
its assignment or end the scope to stop it: the next request is refused, and a download or a
`changes` answer that is running sends nothing more than 60 seconds after its last check that
passed (it checks the reader again before a piece once that interval is over, and breaks off).
Minus and `block` rights on the art `backup` have no effect. A reader runs at most 8 downloads
and 8 `changes` answers at once per server process (`I3CM_BACKUP_DOWNLOADS`); beyond, `429
backup.too_many` with `Retry-After`.

**The backup directory is as trusted as a dump of the database.** A restore writes its rows as
they are, past every check an order would make: whoever can change the directory can give
themselves any profile, `base:operator` included, and bring their own tokens. Store and move it
with the same protection as database dumps, not with the lesser protection of the reader's
process. When in doubt, restore with `--revoke-credentials` (every token and open invitation of
the restored tenants is revoked) and compare the summary the restore prints (tokens that work,
holders of `base:operator`, `base:admin`, `base:backupReader`) with what you expect.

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
It does not hold profiles (the module sync writes them again), generators and their templates
(their definitions and state are lost on a restore and are written again by hand), the counter of
attempts at a used agent invitation (it starts at zero), the rows of tokens and invitations the
move to objects could not take (`credentials_unmoved`), what the instance derives (the index
of token hashes, the grants of assignments, own rooms, hidden objects: a restore derives them
again; the reason given for hiding is lost), leases, uploads in flight and the instance's own
secrets. Keep the directory as protected as the server: with it, a
restore under the same id brings back working tokens, also a token revoked after the last
transaction the directory holds. Revoke such tokens again after the restore.

### Restoring

```sh
i3cm-server restore --from <dir> [--tenant <id or name>]... [--as <old>=<new name>]...
                    [--until <seq>] [--phase rows|contents|all] [--complete] [--report <file>]
                    [--export-id <uuid>] [--revoke-credentials]
```

A directory without `export.json` is refused (`restore.export_missing`).

The report (JSON) names every tenant with its result, the `exportId` it came from and, per tenant,
`lost`: the contents that became `content.lost`. On standard output a missing content is named by
object id and version; `--report <file>` writes the full report, with the hash of each missing
content, to a file readable by its owner only (mode 0600): keep it like the directory. The report
is printed first; a report file that cannot be written does not undo the restore. Exit codes: 0
when every tenant was restored and no content was lost; 1 when a tenant failed (a tenant whose
module sync or contents run failed after its rows were written counts as failed); 8 when every
tenant was restored but contents were lost; 9 when the `--report` file could not be written (2,
5 and 6 as for every command: usage, database, refused).
Options of another phase are refused (`restore.option_invalid`): `--complete` and `--export-id`
belong to `--phase contents`, `--until` to `rows` and `all`.

- `--tenant` picks tenants of `tenants.json` by id or name (repeatable; none: every tenant). A
  name that matches more than one entry is refused (`restore.tenant_ambiguous`); give the id.
- `--as OLD=NEW` restores the tenant `OLD` under the name `NEW` with a new id; the rows keep their
  object ids. `NEW` has 1 to 100 characters, no spaces around it and no control characters
  (`restore.option_invalid`).
- `--revoke-credentials` revokes every token and open invitation of the restored tenants, also
  under their own id (`tokens.reason`: `asked with --revoke-credentials`). Each tenant's report
  has `access`: `usableTokens` and the holders (accounts or groups) of `base:operator`,
  `base:admin` and `base:backupReader`; standard error repeats it as one line per tenant. Without `--as` the tenant keeps its id and name. A tenant named twice by `--as` is
  refused.
- A tenant whose id (without `--as`) or name already exists in the instance is refused with
  `restore.tenant_exists`; nothing is written for it, the others go on. The report (JSON) names
  every tenant with its result.
- `--until <seq>` restores up to that transaction, for one tenant: with more than one selected it is
  refused. Objects removed for good up to it stay removed;
  removals after it are listed in the report (`purges.later`), not applied. Remove them again with
  `i3cm-server purge-object` if they must stay removed.
- Development mode is one way, also through a restore: a tenant that was in development mode at
  the time of the backup (`tenants.json`), or switched to it in any transaction of the directory,
  comes back in development mode with its time, also with `--until` before the switch.
- **A restore to a state before a redaction brings the redacted values back.** Redactions up to
  `--until` are applied; one after it is listed in the report, not applied. Redact again after
  such a restore, or restore up to a transaction after the redaction.
- Tokens, devices and invitations are restored with the rows, as objects; the restore rebuilds
  their index of hashes (`tokens.hashes` in the report), as `i3cm-server repair token-hash` does.
  Under the same id they work as before, with two exceptions. The tokens of backup readers
  (accounts with `base:backupReader`, found only in the operator tenant) are revoked on every
  restore; their scopes come back with the objects. Issue new tokens (through the bridge for a
  deployment's drone). The operator tenant comes back as such only into an instance without one
  (`operator` in the report). Every token and open invitation of the
  restored tenant is revoked with `--as` (the copy's get new ids and unusable secrets, so the
  original's keep working), with `--until`, and when the directory ends before the backup did
  (its last transaction is below the tenant's `seq` in `tenants.json`, or that `seq` is missing).
  This happens in a transaction of its own with an audit line (`restore.tokens_revoked`); the
  report counts them (`tokens.revoked`, `tokens.invitationsRevoked`, `tokens.reason`).
- Rows that meet rows of the instance (ids or token secrets that exist already) refuse the tenant
  (`restore.rows_conflict`); nothing is written for it. A tenant removed for good and restored
  under the same id is listed as living again.
- Rows of objects deleted before the upgrade to 0.13 get their object's deletion mark on restore,
  as the upgrade marks them in the database, so a value freed since then does not clash.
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
(`restore.module_missing`, `restore.module_older`). Before anything is written, the restore also
refuses rows with a table or a column this instance does not know (`restore.unknown_table`,
`restore.unknown_column`), a content row whose hash is not 64 lowercase hex digits or whose size
is negative, a `rootRoom` in `tenants.json` that is no room of the rows, an operator tenant whose
rows assign `base:operator` to nobody (`restore.bad_input`), a directory with a gap in the transaction numbers (`restore.gap`),
unreadable lines (`restore.bad_input`) and an `--until` beyond the directory or for more than one
tenant (`restore.until_invalid`). Redactions up to `--until` are applied: their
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

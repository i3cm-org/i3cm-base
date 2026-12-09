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
that hold redacted values expire by your retention.

Every input typed into an agent's pane (`i3cm sendkeys`, `POST /v1/agents/{a}/pane/keys`) stands
word for word in the audit trail (action `pane.keys`) and so in every dump and every backup taken
after it. Anyone who can read backups or the database reads those inputs. A password or token
typed into a pane lies there: treat it as disclosed and rotate it; it leaves the backups only by
restoring without it. A snapshot (`pane.show`) records who looked, not what they saw.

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

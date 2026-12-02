# Operator guide

The operator runs an i3cm instance: one database, one or more main containers, the installed
modules. Tenants and their administrators are described in [../tenant-admin/](../tenant-admin/README.md).

| Page | Content |
|---|---|
| this page | installation, first tenant, upgrades |
| [configuration.md](configuration.md) | every setting, where it comes from, defaults |
| [tenants-and-modules.md](tenants-and-modules.md) | tenants, development tenants, installing modules, the operator surface |
| [tokens-backup-fuse.md](tokens-backup-fuse.md) | tokens from the command line, backups, FUSE and containers |

## Install

The image contains the server (`i3cm-server`), the agent program (`i3cm`), the catalog of the
kernel, Node and `typecat` (for source checks) and the mandatory modules `tasks` and `dms`. Both
programs are in `/usr/local/bin`, on the `PATH` of the container, so `exec server i3cm-server …`
works; a setup that mounts the binaries elsewhere calls them by their full path.

```sh
docker compose -f deploy/compose.yaml up -d --build
docker compose -f deploy/compose.yaml exec server i3cm-server init-tenant acme
```

The server runs as user `i3cm` (uid 10001). Installed modules and contents are state: the compose files
keep the modules directory on the volume `modules` (`/var/lib/i3cm/modules`) and the file store on the
volume `data` (`/var/lib/i3cm/data`), so both survive a new container. When you run the image
yourself, mount volumes there that uid 10001 can write; the server refuses to start otherwise. A volume created earlier by root (or restored from a backup) gets the
right owner with `docker run --rm -v <volume>:/d debian chown -R 10001:10001 /d`. The image has a health check (`i3cm-server health`, which asks the
local `GET /health`); compose restarts the server unless it was stopped.

`init-tenant` prints a start token for the login `admin` that is valid for one day. A token issued
with it over the API (`POST /v1/tokens`) never outlives it; a lasting token comes from the command
line: `i3cm-server create-token <tenant> <login>` (see [tokens-backup-fuse.md](tokens-backup-fuse.md)). The server listens on port 8480.
TLS belongs to a reverse proxy in front of it.

People sign in through invitations, not tokens. The first administrator gets the first link from the
command line, `i3cm-server invite <tenant> <login> [--ttl <hours>]`; set `I3CM_PUBLIC_URL` to the
address of the web interface (for example `https://erp.example.org`) so that links are complete. The
link is valid once; the browser that opens it keeps a device cookie with the `Secure` flag, so the web
interface must be reached over HTTPS. Only for a development instance on plain HTTP, set
`I3CM_DEV_HTTP=1`: cookies of development tenants then go without `Secure` (the server warns at start;
never on a production instance). Redeeming is limited per source address. Behind a proxy, name the
proxy in `I3CM_TRUSTED_PROXIES` (addresses or CIDR ranges, for compose the network of the web
container, e.g. `172.16.0.0/12`): only from there does the server believe the `X-Real-IP` the bundled
nginx sets; otherwise every request counts for the proxy's own address.

`deploy/compose.ui.yaml` adds the browser UI: a static file server (nginx) delivers `ui/` at `/` and
passes everything under `/v1`, `/health`, `/guide/agents`, `/openapi.json` and `/skill.zip` to the server under the
same origin, `http://localhost:8090` by default (`I3CM_UI_PORT`). The server's own entry page `/` is
not reachable there (it is the UI). In this setup the server port 8480 is not published: call the API
from the host through the UI port, e.g.
`curl -H "Authorization: Bearer $TOKEN" http://localhost:8090/v1/me`. `deploy/compose.yaml` publishes
8480 directly.

Without Docker, build with `cargo build --release -p i3cm-server -p i3cm-cli` and the catalog with
`make catalog`, then run `i3cm-server serve` with the settings from [configuration.md](configuration.md).

## Development instance

`cargo run -p i3cm-server -- dev` (or `make dev`) starts an embedded PostgreSQL in `.pgdata`, a tenant
`dev` and the API on `127.0.0.1:8480`, and prints an admin token. Not for production.

## Upgrades

> **0.11.0 → 0.11.1 is not a rolling upgrade.** Stop every container of 0.11.0 (and of the 0.11.1
> pre-releases) before the first container of 0.11.1 starts: older containers neither write nor
> read the sync records 0.11.1 relies on, so mixed operation can leave tenants with the rights of
> the other version. From 0.11.1 on, rolling deploys between versions work as described below.

A main container serves one version (several main containers of different versions can share a
database within one major version). The schema migrates itself on start; migrations run only when the
schema version changes. Installed modules are in force after the next start.

The mandatory modules come with the image. At start the server copies them into the modules directory
when they are missing there, or when the copy there came from an older image (all files of the module
are compared); a version the operator installed over them, or a copy that did not come from an image,
is kept (the log says so: `bundled modules: …`). A new image therefore updates the
mandatory modules without touching modules you installed.

Checks that became stricter (a module that passed before may be refused on install or at start):

- **0.11:** a tab with an empty name, or two columns of a tab with the same label, is refused
  (`aspect.bad_tab`); so is a `groupTabs` level that is not a record (`aspect.bad_group_tabs`). A group
  node the caller cannot read any object of, or one that does not exist, now answers
  `404 aspect.no_group` for its details and tabs.
- **0.11.1:** only the module `base` brings guardian profiles. A package with a profile marked
  `guardian` is refused on install (`profile.guardian_not_allowed`), also when it is marked
  `mandatory`; a catalog part with one that is already in the modules directory is left out at start
  (see below), and so is every module that requires it.
- **0.11.1:** modules are checked at every start like workers (see below). On a production
  instance a module installed with 0.11.0 or earlier has no kept package yet: it stays out until its
  package is fetched (see "Module packages after an upgrade from 0.11.0").
- **0.11.1:** `I3CM_REGISTRY_TOKEN` goes only to the registry's own host. A private registry whose
  packages or signatures are served from another host (release assets, a CDN) needs that host in
  `I3CM_REGISTRY_TOKEN_HOSTS`, or fetching and installing from it fail after the upgrade.
- **0.11.1:** on a production instance browser files (`ui/…`) on the modules volume are served only
  for modules with a checked package or bundle; files of other modules (also `ui/base.html`) are no
  longer served.
- **0.11.1:** when the database cannot be read for the installed packages, the start stops with that
  cause instead of leaving every packaged module out with a misleading reason.
- **0.11.1:** `I3CM_TIMEZONE` is checked at start: a value that is neither `±HH:MM` nor an IANA
  name stops the start (before, a broken offset silently meant UTC). A tenant's `timeZone` must be a
  canonical IANA name (`posix/…` and other PostgreSQL-only names are refused).
- **0.11.1:** module code that changed after the start check is listed in `GET /v1/modules` with
  `loadError` `module.code_changed` (its types stay, its code is refused).
- **0.11.1:** a right on `*` with a `_room` condition no longer writes, creates or deletes rooms,
  groups, group memberships or accounts in the room (reading stays). A profile that relied on it
  names those types explicitly.
- **0.11.1:** the `note` of `POST /v1/operator/modules/install` follows `Accept-Language`.
- **0.11.1:** the first start runs the `activate` hooks of every active module that declares them,
  once per tenant (versions per tenant are recorded from then on); later a new module version runs
  its `upgrade` hooks at the start that brings it. A failing hook leaves that module's sync of the
  tenant undone (logged, retried at the next start). A module that derives a type from a room,
  group, membership or account type no longer loads (`type.structural_subtype`).
- **0.11.1:** the module sync runs in the background after the server began serving, without a
  time budget (`I3CM_MODULE_SYNC_BUDGET` and `I3CM_MODULE_SYNC_PARALLEL` are gone; a start that
  still sets one logs a warning). Every sync of a tenant, whoever asks for it (the start pass, a
  request, the scheduler, the operator, a new tenant), takes one of the container's
  `I3CM_MODULE_SYNC_SLOTS` slots and then the tenant's sync lock, which it holds to the end, its
  record included. A sync holds up to three connections, and three connections of the pool stay
  for requests: the slots are at most (pool size − 3) / 3, at least 1 (the default; a larger
  setting is lowered to it). A sync waits for the tenant's lock at most
  `I3CM_MODULE_SYNC_LOCK_TIMEOUT` seconds (default 30); a sync of another container that holds it
  longer (a hanging hook) fails this one as a whole with `module_sync.lock_timeout`. All these
  syncs go through one queue: tenants asked for by a request, a new tenant and the operator's
  first, then the background pass, which gets at least every fourth turn. A tenant is queued
  once; whoever waits for a tenant whose sync is under way gets a fresh sync after it. The lock
  is held by a transaction that stays idle while the modules sync on other connections: a
  database `idle_in_transaction_session_timeout` shorter than the longest sync (module hooks
  included) ends it, and the sync fails as a whole; leave it unset or set it well above that. A
  sync that waits for another container's lock longer than the lock timeout is not counted as a
  failure: `GET /v1/operator/modules/sync` lists it under `failing` with `waits`, and from the
  third wait in a row the log has `module_sync.waiting` (the tenant stays closed until the other
  sync ends).
- **0.11.1:** a tenant whose sync has not run for the running catalog answers every request with
  `503 tenant.syncing` and `Retry-After: 5`, redeeming an invitation included. Exceptions: the
  read-only self-description (`GET /v1/catalog`, `/v1/types`, `/v1/types/{t}`, `/v1/modules`;
  `/v1/me` answers only the account id and the tenant, with `"syncing": true`) and
  `POST /v1/session/signout`. Its first such request queues it at the front. Who repeats after
  `Retry-After`: the browser UI (with a notice while it waits), the Rust client (`i3cm-client`),
  the command line and its file system (each call for at most a minute), and the drones. Other
  clients see the 503: the .NET client, and Collabora or ONLYOFFICE, whose WOPI calls (`PutFile`
  among them) fail until the tenant is open; plan a deploy outside editing hours, or let the
  start sync finish first.
- **0.11.1:** the running catalog is identified by the kernel version, the build revision (when
  the image build sets `I3CM_REV`), the catalog and the checked module code (packages and bundle;
  a module directory without packages is not part of it). Every container that serves
  (`i3cm-server serve`, `dev`) registers as an instance in `server_instance`: it draws a
  `generation` from a database sequence (strictly increasing, unique, independent of any clock)
  and keeps a heartbeat every `I3CM_INSTANCE_HEARTBEAT` seconds (default 10); it counts as live
  while its heartbeat is younger than `I3CM_INSTANCE_ALIVE` seconds (default 60). The command line
  and tools (`init-tenant` among them) do not register. `tenant_sync` stores per tenant and catalog
  a `state` (`complete`; `held_modules`: open, failed modules held; `stale`: a sync of another
  catalog came since) and the `generation` of the latest instance that recorded the catalog (none
  for the command line: such a record counts as the oldest, and a running server syncs the tenant
  at its first request, lifecycle hooks included). **The live instance started last decides.** A
  container finds a tenant open when its own row is `complete` or `held_modules`, or when the
  latest record is of another catalog by a later generation and an instance of that catalog with
  a later generation is still live. **Several containers:** containers of one catalog share the
  record; the second one finds the tenants open. During a rolling deploy X → Y the X containers
  started before Y keep serving the tenants Y synced, as Y left them, and do not sync them back,
  also not on a request (mixed operation). A container started after the latest record with
  another catalog (a newer version, or a rollback X, Y, X) finds the tenant closed and brings it to
  its catalog before it answers for it; the Y containers, now the older ones, then serve it as X
  left it **while that X container is live**. An instance that stopped its heartbeat still counts
  as superseding for `I3CM_INSTANCE_GRACE` seconds (default 300) after it stopped counting as
  live: a new version that crashes and restarts in a loop does not make the old containers sync
  the tenants back after every crash. Once no instance of the later catalog is live or within its
  grace (the old containers of a deploy are gone, or an old container that restarted during the
  deploy is stopped again), the tenant is no longer superseded: the remaining containers keep
  serving it as it is and sync it to their catalog in the background (at the next request, by the
  scheduler, or by their heartbeat, which looks at the tenants it served as superseded when the
  live instances change and when a grace ends; logged); the tenant switches with the record and
  does not answer `503` in between. A tenant deleted meanwhile is dropped from that list. An
  operator's sync (`POST /v1/operator/modules/sync`) always syncs to the container's catalog; on
  an older container, while a later-started container of another catalog is live or within its
  grace, that one finds the tenant closed at its next request and brings it back: the forced sync
  does not stick until the later container is gone. A container sees a row changed by another
  one within 5 seconds and the end of another instance within `I3CM_INSTANCE_ALIVE` seconds plus
  the grace. An instance whose heartbeats fail (it cannot reach the database) counts as gone for
  the others once `I3CM_INSTANCE_ALIVE` has passed; when it reaches the database again it goes on
  with the generation it drew at its start (it does not count as started later), and its
  heartbeat records it again. Two containers never interleave the sync of one tenant (the sync
  lock), whatever their catalogs. Rows of catalogs not synced for 30 days are removed at a sync of
  the tenant; instances not seen for a day are removed by the heartbeat of any running container
  (while no container runs, their rows stay). **After restoring the database from a backup**,
  restart every container: the generation sequence may be behind the instances recorded since,
  and a container that keeps running would count as older than it is (a new container that draws
  a generation already taken draws again). Mixing with containers older than 0.11.1
  is not supported (see the note at the top of this section): they neither write nor read
  `tenant_sync`, and the 0.11.1 pre-releases up to c7 write no generation (their rows count as
  the oldest; a row written by such a container gets `state` `complete` by default, whatever it
  synced); stop them before the new version starts. The scheduler skips tenants still syncing, and blocked modules, like a run claimed elsewhere:
  no failure is counted and nothing rests; once the background pass is over it queues a tenant
  still closed (after a sync failed as a whole, at most every five minutes) and a tenant with
  held modules (at most every five minutes), so a module held after a passing fault is released
  without a restart.
- **0.11.1:** a module sync that fails is logged per module; the tenant opens all the same and the
  other modules and tenants go on. The failed module is recorded per tenant and catalog
  (`module_held`) and answers `module.upgrade_pending` (409) there: its operations, its schedules,
  its hooks in orders of others (so such orders are refused) and calls of other modules to it.
  The same holds for a module with lifecycle hooks whose hooks have not run for the installed
  version (the server ran without module code). A held module is released inside its own next
  sync, so its own hooks are not refused. A module without code whose sync failed keeps its
  profiles and rights of before; the log names it. A module whose lifecycle hooks reach another
  module still waiting for its own upgrade is tried again once that one synced; two modules whose
  upgrades each write what the other one's hooks see stay held both (release them one after the
  other with a version that drops the cross hook). A sync fails as a whole only on a fault of
  the database or the connection: no connection within the pool's wait, a lost connection, the
  tenant's lock not got in time, or SQLSTATE class 08, 40, 53, 58, XX or 57P (a shutdown). It
  records nothing: the tenant stays closed and is queued again by its next request (not before
  5 seconds after the failure). From the third such failure in a row the log has an `alarm`
  (`module_sync.failing`) and `GET /v1/operator/modules/sync` lists the tenant under `failing`
  (with the module it happened in, when it counts as a strike). Only faults a module's own
  statements can cause count as strikes against it (SQLSTATE classes 40, 58 and XX): when the
  same module failed the sync as a whole that way three times in a row, the next sync holds that
  module instead and the tenant opens. A full pool, a lost connection (08), missing resources (53),
  a shutdown (57P) and waiting for another container's lock never strike a module; the error
  names the module it happened during (`during`). A sync of an open tenant (a retry of its held
  modules) that fails as a whole leaves the tenant open: it is listed with `tenantOpen` and
  without `alarm`. Any other error fails
  only its module: a database error of a statement, a cancelled statement (57014, such as a
  statement timeout in a slow module), an order to repeat (`order.retry`, a lock timeout or a
  deadlock inside the module's transaction). The next start repeats an incomplete
  sync; `POST /v1/operator/modules/sync` repeats it at once (see below).
- **0.11.1:** rolling deploys: `upgrade` hooks run only for a higher module version. A container
  that still runs an older version finds the newer version recorded, runs no hook, keeps the
  record and logs a warning; the module stays usable.

Modules that may not load do not stop the start. The server leaves out the module's catalog part,
and every module that requires it, logs `module not loaded` with the reason, and lists the module in
`GET /v1/modules` with `"loaded": false` and `loadError` (`error_id`, `hint`); the other modules load
and work. The module's activations and data stay; they are in force again once it loads.

**Module packages are kept and checked at every start.** The installer keeps the package and its
signature beside the module (`<modules dir>/.packages/<module>.tar.gz` and `.sig`). At every start the
server checks each installed module against the trusted keys it has then and against the files in
use: a package signed by a key that was removed from `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE`,
an unsigned package, or files that differ from the kept package (`<module>.json`, `<module>.wasm`)
keep the module out on a production instance (`module.untrusted`); a development instance loads it,
listed with `"trusted": false`. Give the key back and restart, and it loads again. The kept package
must also be the one recorded at installation (`module_install`): an older package, or one of a module
never installed, keeps the module out even when it is validly signed. The mandatory modules of the
image need no package: a module whose catalog part is byte for byte the bundle's
(`I3CM_BUNDLED_MODULES`), with the same files, is trusted through the image; once you install another
version over it, its package counts.

Each module's catalog part is `<module>.json` holding exactly that module; another layout, or a part
named `base` (which comes only with the kernel), is left out (`module.bad_part`). A module's profiles
may not be or include a guardian profile, and its carriers may not hold one
(`profile.guardian_not_allowed`). Rows of an earlier version are made harmless at every start: a
module profile still marked as guardian loses the mark (logged as `guardian flag removed`), profiles of
modules not loaded give no rights, and a module's carrier never acts as a guardian, neither through its own assignments nor through a group it is a member of.

The checked files are the ones used: the server reads a module's code once, compares it with the
checksum taken from the kept package (or the bundle) and compiles exactly those bytes; a file changed
after the check is not compiled: that module's operations and hooks answer `module.code_changed`
(orders touching its hooked types are refused), the log names it, and the other modules run. Browser
files (`ui/…`) are served only for loaded modules and, for a checked module, only while they are byte
for byte the package's; on a production instance a module without a checked package or bundle serves
no browser files at all. Keep the
modules directory writable by the server user only: a process that can write there could still
replace a file before the server reads it, and the checks above then refuse it rather than run it.
The hint of `loadError` in `GET /v1/modules` (it names keys and packages) is shown to tenant
administrators only.

**Module packages after an upgrade from 0.11.0.** Modules installed with 0.11.0 or earlier have no
kept package. At start the server fetches their packages in the background from the registry
(`I3CM_REGISTRY`, the one `POST /v1/operator/modules/install` uses), matching name, version and checksum
of the installation, and checks the signature; the start does not wait (at most 30 s per package and
5 minutes in all). Until then the module is out with the hint that its package is being fetched; a
fetched package is in force after the next start (the log says `restart needed`). Without a registry,
or when it lacks the package or does not answer, the module stays out with a hint to install it
again; the service and the other modules run. To avoid the second start, install the modules again
with the 0.11.1 tools before the upgrade, or put each package and its signature at
`<modules dir>/.packages/<module>.tar.gz` (`.sig`) before starting 0.11.1. A module placed by hand in
the modules directory, without an installation, is never fetched. A package is also fetched when its
signature is missing; package and signature are written under temporary names and placed together.
Development instances do not fetch: they load such modules marked untrusted; install them again to
have them trusted. `I3CM_REGISTRY_TOKEN` is sent only to the registry's own host and to the hosts
listed in `I3CM_REGISTRY_TOKEN_HOSTS` (comma separated, for example the host serving release assets),
never to another host a registry entry points to.

The server refuses to start when the catalog names a module with operations whose code is not in
the modules directory (`module code missing … <module>.wasm`); it never runs such a module without
its code. This happens when a modules volume is mounted that lacks a mandatory module (for example a
fresh volume next to an image without bundled code, or a volume restored without its `.wasm` files).
Install the missing package first in a one-shot container on the same volumes, then start the
server:

```sh
docker compose -f deploy/compose.yaml run --rm server i3cm-server module install <package>
```

Workers (components drones run, `docs/developer/workers.md`) are installed like modules, into
`<modules dir>/workers/`, and are in force after the next start:

```sh
docker compose -f deploy/compose.yaml run --rm server i3cm-server worker install <name>-<version>.tar.gz
```

The signature (`<package>.sig`) is checked against the same trusted keys as for modules; an unsigned
package is accepted only on a development instance (`I3CM_ALLOW_DEVELOPMENT`). The server checks the
signature again at every start, against the trusted keys it has then: remove a key from
`I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE` and restart, and the workers it signed no longer load
(on a development instance they load marked `trusted: false`, and drones get
`I3cm-Signature-Trusted: false`). A worker that does not load is listed with its reason in
`GET /v1/workers` (`loadError`); the server starts anyway. The worker that runs in the preview and
the manifest that is listed are the ones in the signed package: changed copies next to it keep the
worker off. A key given with `worker install --trusted <key>` counts for the install only; the
server checks at every start with its own keys, so on a production instance such an install is
refused unless the key is also in `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE` (a development
instance installs it with a warning and loads it marked untrusted). A key file that is set but
cannot be read stops the start (and every install) with an error instead of running with fewer keys.

Upgrading from a version that kept contents in the database (before the file store): add the `data`
volume, start the new version (it reads old contents from the database), then move them once with
`docker compose -f deploy/compose.yaml exec server i3cm-server migrate-blobs` (prints `{"moved": n}`;
safe to repeat and to run while the server serves). Run it only when every container serving the
database runs this version or later: an older container reads contents only from the database. Several
containers of one instance share one data volume.

## Removing data for good

These commands bypass versioning; they record who removed what and when in `purge_log`, never content.

* `i3cm-server purge-tenant <name>` removes a tenant with all data, history, uploads, idempotent
  answers and events, then the blobs nothing refers to any more. Only development tenants go
  without `--confirm <name>`. Take the tenant's users and drones off first (revoke tokens, stop
  importers): requests that arrive while it runs wait for it, but nothing keeps them from writing
  again afterwards under a tenant that no longer exists.
* `i3cm-server purge-object <tenant> <id>` removes one object with all versions, its parts (also
  former ones), references, content and texts. Outside development tenants only with
  `--confirm <tenant name>`. A purged account takes its tokens, locks, uploads, drone errors and
  idempotent answers with it. Refused: the root room and module rooms, a room that still holds
  objects (`purge.room_in_use`), and the carrier accounts of modules (`purge.carrier_in_use`). With the operator surface:
  `POST /v1/operator/purge/object {"tenant", "id", "confirm"}`.
* `POST /v1/operator/modules/sync` (`{"tenant": "<name>"}` or no body for all tenants) repeats the
  module sync of the running server, lifecycle hooks included, for every named tenant whether
  synced already or not, in the background, through the container's queue (a named tenant at the
  front, all tenants in the background lane) and slots. It is forced: it syncs to the container's
  catalog also when a container started later recorded another one. It
  answers `202 {"job", "status": "running"}` at once (`404 tenant.not_found` for an unknown
  name). `GET /v1/operator/modules/sync/{job}` answers the status (`running`, `done`, `failed`)
  and, once done, per tenant what changed, what it noticed and which modules failed (`tenants`).
  Jobs live in the server process that runs them (the last 100); ask the same container.
  `GET /v1/operator/modules/sync` answers the sync state of the container: its catalog
  fingerprint, its `generation` (none when it does not serve), the live instances per catalog
  (`liveInstances`, as of its last heartbeat), how many tenants it serves as a later-started live
  instance of another catalog left them (`supersededTenants`), the grace of stopped instances (`graceSeconds`), how many tenants it is
  taking back to its own catalog since no instance of the later catalog is live or within its grace (`reclaiming`: a count that
  does not fall points to a take-back that keeps failing; the tenant's entry under `failing` then carries `reclaiming: true`),
  `stale` (true while this container runs an older module state than a live container started later: it serves those tenants as
  that one left them and changes no profiles; tenant administrators see `module.stale` in `GET /v1/modules`), slots, the syncs running and
  queued (`queuedRequested`, `queuedBackground`), whether the background pass is over, and the
  tenants whose syncs fail as a whole (`failing`: `failures`, `waits` for another container's
  lock, `tenantOpen`, the struck `module`, and `alarm` from the third failure or wait in a row of
  a closed tenant).
* `i3cm-server gc-blobs` (or `POST /v1/operator/gc-blobs`) removes blobs no content version and no
  upload refers to; blobs younger than one hour stay (storing bytes that exist refreshes the
  age). It walks the file store first without holding anything, then removes, under a short
  exclusive lock against content writes, only what is still old and unreferenced.

After an upgrade, compare `GET /v1/version` with the version and revision you meant to deploy; the start
log ends with a line `ready` that names address, version and revision.

## Checking an instance

* `GET /health` — liveness (also `i3cm-server health`, exit code 0 when healthy); `GET /v1/version` — version and source revision (also `i3cm-server --version`).
* `GET /v1/metrics` — requests served by this process (useful to measure clients such as FUSE).
* `i3cm-server catalog check [catalog.json]` — checks a catalog with the server's checker, no database.

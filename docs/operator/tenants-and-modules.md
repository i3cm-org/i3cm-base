# Tenants and modules

## Tenants

Many tenants share one database and one main container; every record carries its tenant, and the
separation is done by the base alone (modules know nothing of tenants).

```sh
i3cm-server init-tenant <name> [--admin <login>] [--time-zone <IANA name>] [--operator] [--out <file>] [--label <label>] [--json]
```

creates the root room, the rooms, profiles and carriers (agent accounts) of the base and the mandatory
modules, a group of administrators, the login (default `admin`) and prints a start token valid for one
day. `--time-zone` sets the tenant's zone for `today()` at once (an unknown name creates nothing);
without it the server's `I3CM_TIMEZONE` applies. The mandatory modules `tasks`, `dms` and `mail` are active in every tenant from its creation. Run it with
the same `I3CM_MODULES_DIR` as the server (inside the main container it is set), so that it knows the
installed modules.

With `--out <file>` the start token goes into a new file with mode 0600 and the output names the
file (`tokenFile`) instead of the token; an existing file is never overwritten (the command stops
with exit code 2, `out.exists`, and creates nothing). The secret is written to a temporary file beside
it first and put in place only when complete; a command that fails leaves nothing behind (if
writing fails after the tenant was made, the message says how to issue a new token).
`create-token --out` writes the token (output: `id`, `expiresAt`, `tokenFile`), `invite --out` the
whole link (output: `id`, `expiresAt`, `linkFile`).

A tenant whose creation fails half-way is removed again, so the name (and, with `--operator`, the
one operator tenant) stays free for the next attempt; the purge log records it.

### Commands for scripts and controllers

`init-tenant` and `create-token` take `--label <label>` (at most 200 characters, no control
characters; default `command line`): the token carries it in the token list (`GET /v1/tokens`) and
in every transaction written with it. `init-tenant` names the start token's id (`token_id`, in snake
case like its other fields), `create-token` names it as `id` (camel case like `expiresAt`; without
`--out` and `--json` on stderr as `id: …`, the token alone on stdout).

`init-tenant`, `create-token`, `invite`, `module install` and `worker install` each write one line
in the audit trail (`txn_audit`, `function` `cli`, the transaction's tool `cli:<user>` with the
user running the command as the host's `USER` says, without control characters and cut to 64
characters, the kernel as identity): in the tenant for the first three (`cli.init_tenant`,
`cli.create_token`, `cli.invite`, naming the login, the token or invitation id and, for tokens, the
label), in the operator tenant for the installations (`cli.module_install`, `cli.worker_install`,
naming package and checksum and `unchanged` for a repeat); without an operator tenant an
installation is in no audit trail (a note on stderr), and a `worker install` without a configured
database is in none either (it needs no database for the installation itself; a note on stderr).
A line holds no secret. The line is written after the command did its work; if it cannot be
written, also because the database cannot be reached, the command is not undone: a warning goes to
stderr and the answer carries `auditFailed` with the error id. To write the line an installation
opens the database like the other commands, which brings its tables up to the version of the
command, as `module install` does anyway.

`--json` and `--db-file` are global options and may stand anywhere in the call. With `--json` these
commands answer with one JSON object on stdout: `create-token` gives `id`, `expiresAt`, `label` and
the token (`token`) unless `--out` takes it (`tokenFile`); `invite` gives `id`, `expiresAt` and the
link (`link`) unless `--out` takes it (`linkFile`); `upload-key` gives `key`; `health` gives
`healthy` and `url`. `init-tenant`, `new-claim`, `module install`, `worker install`, `purge-tenant`,
`purge-object`, `redact`, `repair`, `reindex-search`, `gc-blobs` and `migrate-blobs` answer JSON with or
without it. A failure of any command answers `{"error": {"exitCode", "errorId", "description"}}` on
stdout (the message also goes to stderr), also a call the command line cannot parse (exit code 2,
`errorId` `usage`; without `--json` only the message on stderr). Not covered: `serve` and `dev`
(they run until stopped and log on stderr), `offers` (text for people) and `catalog check`, which
answers its own object (`ok`, and on failure `error_id`, `description`, `params` with exit code 1).
A crash (code 101) or a signal is outside the table below.

Exit codes are fixed:

| Code | Meaning | Error ids the command line gives itself |
|---|---|---|
| 0 | done, including a repeat that changed nothing (`module install` and `worker install` of an installed package say `unchanged`) | |
| 1 | any other failure, among them a malformed `I3CM_TRUSTED_KEYS_FILE` and an unhealthy server (`health`) | `failed`, `health.failed` |
| 2 | a wrong call or input: unknown option or missing argument, bad value (a label, a lifetime out of range), an `--out` file that exists, no modules directory, `set-development` without `--confirm` naming the tenant | `usage`, `token.bad_label`, `token.bad_ttl`, `out.exists`, `modules_dir.missing`, `tenant.development_not_confirmed`, `upgrade.no_data_dir` |
| 3 | what the command would create exists already: `init-tenant` for an existing tenant or a second operator tenant; nothing changed | `tenant.exists`, `operator.exists` |
| 4 | something named does not exist: tenant, login, or a file the command reads (package, catalog, key file) | `tenant.not_found`, `account.not_found`, `file.not_found` |
| 5 | the database is not configured, both `I3CM_DATABASE_URL` and `I3CM_DATABASE_URL_FILE` are set, or the database cannot be reached | `database.not_configured`, `database.unreachable` |
| 6 | refused: a package without a signature trusted for its name, a package that is both a module and a worker package, a development tenant where the instance does not allow them, switching development mode off or switching the operator tenant, a conflict with the state | `package.untrusted`, `module.untrusted`, `package.ambiguous`, `tenant.development_not_allowed`, `tenant.development_one_way`, `tenant.development_operator`, `upgrade.server_running`, `upgrade.servers_unknown`, `upgrade.running`, `upgrade.modules_not_ready`, `upgrade.not_finished`, `upgrade.module_unresolved` |
| 7 | `upgrade-012 --apply` or `--finish` ran but did not do everything (a step failed in a tenant, a blob had no file or other bytes, a shared file could not be removed); the report is printed and names it under `incomplete` | |
| 8 | `restore` restored every tenant, but contents were missing in the directory and are lost ([tokens-backup-fuse.md](tokens-backup-fuse.md#application-backup)) | |
| 9 | `restore` is done, but the `--report` file could not be written (the report was printed) | |

Other errors of the kernel keep their own ids and take the code of their class (not found 4,
invalid 2, conflict or refusal 6, anything else 1).

### The operator tenant

Every instance, a single-user installation as well as a backend, has at most one operator tenant.
It is a tenant like any other (mandatory modules, backup, sign-in) whose people hold the profile
`base:operator`; it is where the operator of the instance works.

```sh
docker compose -f deploy/compose.yaml exec server i3cm-server init-tenant ops --operator --admin alice --out /tmp/ops.token
docker compose -f deploy/compose.yaml cp server:/tmp/ops.token ./ops.token
docker compose -f deploy/compose.yaml exec server rm /tmp/ops.token
```

creates it; its first person holds `base:admin` (through the group `admins`) and `base:operator`.
The server runs as uid 10001, so `--out` needs a directory it can write in the container (`/tmp`);
copy the file out and remove it there. The start token is valid for one day: for a lasting token
use `create-token ops alice --out …`, for a browser `invite ops alice --out …`.
A second one is refused with `operator.exists`. An instance upgraded from an earlier version has no
operator tenant until the operator creates it this way; nothing else changes for its tenants.

`base:operator` is assigned only in the operator tenant, only at its root, only to person accounts
and only by a person who holds it (`grant.reserved` otherwise); the last assignment to an active
person does not end (`operator.last`). It gives no rights on objects, in the operator tenant or
anywhere else: an operator reads no tenant's data through the object API. It opens the operator
routes for people (below). A tenant administrator never assigns it, not even in the operator
tenant without holding it: it belongs to the instance, not to a tenant.

Purging the operator tenant (`purge-tenant`), or purging the last holder's account with
`POST /v1/operator/purge/object`, is not held back by `operator.last`: whoever has the operator
secret or the host can do that. The instance then has no operator tenant again until you create
one.

**What this does not mean.** `base:operator` is a position of trust close to whoever runs the
host. Whoever holds it will be able to give a drone the right to read backups of all tenants and so
read their data indirectly, and approves what runs on the hosts. Each such step is recorded in the
audit of both sides; it is not prevented. Whoever has access to the host or the database can do
everything anyway.

### Hosts and deployments

The operator tenant also records the machines that run drones (hosts) and what runs on them
(deployments: one drone of one tenant on one host). The controller on a host (`i3cm-start`) works
through an agent account of the operator tenant bound to that host; it reads the desired state of
its host, holds the host's lock, reports, renews its own token, and fetches the tokens of the
drones of its host. It can do nothing else: no profile, no group and no token can be given to it,
not even by the operator tenant's administrators, and its account cannot be deleted
(`host.active`). The examples use an operator session in `$SESSION`
([below](#the-operator-surface-over-http)).

```sh
# a host and its controller's token (shown once; hand it to the controller, see the documentation of i3cm-start)
curl -s -X POST -H "Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
     -d '{"name": "box1", "restartWindow": "02:00-04:00"}' https://<instance>/v1/operator/hosts
```

The answer is `{"host", "token"}`. The token is valid for 90 days; the controller renews it itself
(once a day at most; the old token ends when the new one is first used). A host keeps its name and
is not deleted; its account is named `host:<name>:<suffix>`.

`restartWindow` is when a new module package may restart the server on this host: `"always"`,
`"HH:MM-HH:MM"` in UTC, or `null` (only after you confirm the install), see
[installs requested by tenants](#installs-requested-by-tenants); `"22:00-04:00"` runs over midnight,
the end is not included. `confirmGeneration` is for a controller that stops and waits for your
confirmation before it acts on a change: set it to the generation of the desired state you
confirmed, and the controller goes on up to that generation.

**Deployments come from modules.** When a module whose package brings a drone form is activated in a
tenant, the kernel requests a deployment for each form, with a drone account in that tenant
(`drone:<module>:<form>`, without profiles: the tenant's administrator gives it what it needs and
configures it). It waits as `requested` until you approve it; `GET /v1/operator/deployments` lists
them (`"state": "requested"`):

```sh
curl -s -X PATCH -H "Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
     -d '{"state": "approved", "host": "<host id>", "egress": ["api.example.org:443"]}' \
     https://<instance>/v1/operator/deployments/<id>
```

You may shorten the outbound targets the module asks for, never extend them; without `egress` the
form's fixed targets stay as requested. Stopping (`"state": "stopped"`) and approving write a line
in the audit of the operator tenant and of the tenant concerned. While a deployment is approved or
running, its drone account and its tenant cannot be removed, and the tenant's administrator issues
no new token for the drone (`deployment.active`). If the tenant deleted the drone account before
you approved it, approving gives the deployment a new one. A module activated before the operator
tenant exists requests its deployments at the next start of the server.

From 0.13.0-beta.2 on the kernel marks the drone account it made for a form as the module's
(`base:Registered`, key `<module>:drone:<form>`), and takes only an account it made itself. An
account a tenant made under a form's login (possible before 0.13.0-beta.2, when
`POST /v1/drones` took names with a colon) is a stray:

* If a deployment already holds it, the deployment keeps it and the account stays unmarked. Stop
  the deployment (`"state": "stopped"`), have the tenant's administrator delete the account, and
  approve the deployment again: it gets an account the kernel makes.
* If no deployment exists yet, activating the module answers the warning `deployment.bad_drone`
  and requests nothing for the form. Once the tenant's administrator has deleted the account, the
  module sync at the next start, or the next activation, requests the deployment.

The new account has no profiles: the tenant's administrator gives it what it needs again.

**The bridge.** A drone's token lives in its own tenant, where the controller has no right. The
controller asks the kernel for it with a reason the kernel checks against what it records itself:
`start` (no token acknowledged yet), `due` (the running token expires within 14 days), `replace`
(you moved the deployment to another host, or replaced the host's account), `recover` (you set
`recoverAllowed` on the deployment; it falls with the next acknowledged token). The new token is
provisional for 10 minutes: the drone's old token keeps working until the new one is acknowledged,
by the controller or by the drone's first sign-in with it; then it is valid for 90 days and the old
ones end. At most 6 tokens per deployment and 24 hours are acknowledged
(`I3CM_BRIDGE_TOKENS_PER_DAY`), and at most 12 issued, acknowledged or not. Every issue and
acknowledgement stands in the audit of the operator tenant and of the drone's tenant
(`bridge:<host>`), never the token itself. You, as a person, get no drone token over the bridge:
tokens go as files into the containers.

**A lost drone token.** If a drone's token file is lost or unreadable while its token is still
valid, no reason fits and the controller cannot fetch a new one. Allow it once:

```sh
curl -s -X PATCH -H "Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
     -d '{"recoverAllowed": true}' https://<instance>/v1/operator/deployments/<id>
```

**Moving a deployment** to another host: `PATCH /v1/operator/deployments/<id>` with
`{"host": "<new host id>"}`. The new host's controller fetches a token with the reason `replace`;
the drone on the old host keeps its token until the new one is acknowledged.

**Replacing a host.** When a machine or its controller is replaced or may be compromised,
`POST /v1/operator/hosts/{id}/account` gives the host a new controller account (its token in the
answer, once). The old account is deactivated, its tokens and those of the drone accounts of the
host's deployments end, and its lock is released. **The drones of the host stop at once**; they
run again when the new controller has fetched and acknowledged new tokens with the reason
`replace`. Requests of the old controller that are still under way are refused. For a token that
is only about to expire, the controller's renewal is enough.

**Listening instead of asking.** The controller may wait for a change of its desired state instead
of reading it on a timer: `GET /v1/operator/hosts/me/events?after=<generation>&wait=60` answers as
soon as the generation is above the one it knows, or after the wait with `changed: false`. A change
made in the same container wakes it at once, one made in another container within about a second.

**Reports name changes of trust.** When a host's report names other trusted lists (a list added or
removed, or another address, registry prefix, root fingerprint or package key of a list) or another
kind of runtime, mode or development flag than its previous report, the kernel writes a line in the
audit of the operator tenant (`host.trust_changed`, `host.runtime_changed`; the controller as
actor, the list names or old and new values as target). A new version of a list is not a change.
This is the kernel's trace of what was decided on the host (adding a list of your own, for
example), which the controller cannot alter afterwards.

The routes, the desired state and the errors are in
[api.md](../developer/api.md#hosts-deployments-and-the-bridge-for-drone-tokens).

### Creating a tenant without handing out its secret

Through the operator routes a tenant is created without any start token or invitation passing
through the operator. The future administrator makes a secret and gives the operator only its hash:

```sh
i3cm claim new --out ~/acme.claim     # prints the SHA-256 of the secret
```

`i3cm` is the agent program (in the image, and built from this repository); `claim new` needs no
server, no token and no network.

**The hash is not secret, but it must arrive unchanged:** whoever replaces it on the way becomes
the tenant's administrator. Take it over a channel that shows who sent it (a signed mail, a ticket
from the known account), and before creating the tenant compare the first and last eight digits
with the administrator by phone or in person.

The operator creates the tenant with that hash:

```sh
curl -s -X POST -H "Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
  -d '{"name":"acme","adminLogin":"bob","adminClaim":"<64 hex digits>"}' https://<instance>/v1/operator/tenants
```

The answer names the tenant's id, its root room, the administrator's account and `claimExpiresAt`,
never a secret; pass the expiry on. Tenant, claim and audit stand or fall together. The
administrator then opens `https://<instance>/#invite=<secret>` (the content of the file) and is
signed in as the tenant's administrator. A claim is redeemed once and within 7 days; any failure
answers `claim.invalid`, without saying why. `init-tenant` on the host stays the way with a start
token: whoever works there has access to the host.

**A claim that lapsed or got lost.** The tenant name stays taken. As long as no claim of the
tenant was redeemed, the operator gives it a new one with the hash of a new secret:
`POST /v1/operator/tenants/{id}/claim` with `{"adminClaim"}`, or on the host
`i3cm-server new-claim <tenant> <hash>`. The open claims of the tenant end; the new one is valid 7
days. A tenant claimed already answers `claim.redeemed`: its administrators invite people, and on
the host `i3cm-server invite <tenant> <login>` still works.

### Development tenants

The studio and other tools for module authors run only in development tenants. The operator allows them
per instance:

```sh
I3CM_ALLOW_DEVELOPMENT=true i3cm-server init-tenant acme-dev --development
```

A module that declares `developmentOnly: true` can only be activated in such a tenant. A module that
declares `mandatory: "development"` is active in every development tenant without activation: in a
new one from its creation, in an existing one after the module sync at the next start; in other
tenants it is never active and cannot be activated (`module.development_only`). `developmentOnly`
is a convenience, not a security boundary: run development tenants on an instance of their own when the
business data matters.

**Switching an existing tenant, for good.** A tenant created as an ordinary one can be made a
development tenant later, one tenant at a time, and only in that direction:

```sh
I3CM_ALLOW_DEVELOPMENT=true i3cm-server set-development acme --confirm acme
```

or `PUT /v1/operator/tenants/{id}/development` with `{"development": true, "confirm": "acme"}`
(routes for people, [below](#the-operator-surface-over-http)). Both answer `id`, `name`,
`development`, `developmentSince`, `unchanged` and any `warnings`.

* Only where the instance allows development tenants: otherwise `tenant.development_not_allowed`
  (exit code 6, 409), nothing changed. The operator tenant is never switched
  (`tenant.development_operator`, exit code 6, 409).
* The tenant's name as confirmation (`--confirm`, `"confirm"`), since the switch cannot be undone:
  without it `tenant.development_not_confirmed` (exit code 2, 400).
* Never back: `set-development <tenant> --off`, `"development": false` and
  `DELETE /v1/operator/tenants/{id}/development` are always refused with
  `tenant.development_one_way` (exit code 6, 409). An ordinary tenant again means a new tenant into
  which you move the data you still trust.
* A tenant that is a development tenant already stays as it is: exit code 0, `"unchanged": true`,
  no confirmation needed, as long as the instance still allows development tenants; the module
  sync runs again.
* Audited: a line `tenant.development_on` in the tenant (`function` `cli` with the tool
  `cli:<user>`, or `operator` with `operator:<login>`), written in the same transaction as the
  switch; through the operator route also one in the operator tenant.
* Right after the switch, the modules mandatory in development tenants are synced into the tenant
  (rooms, profiles, carriers), as for a tenant created as one, and deployments are requested for
  their drone forms. The sync covers all of the tenant's modules, so run `set-development` with the
  same catalog and modules directory as the server (as in its container). A sync that fails is named in
  `warnings` and repeated at the next start; repeating the switch syncs again.
* Shown in the tenant's info: `development` and `developmentSince` in `GET /v1/operator/tenants` and
  in `_tenant` of `GET /v1/me` (for a tenant created as a development tenant, `developmentSince` is
  its creation).

What development mode unlocks in the tenant, from the moment of the switch:

* Modules with `developmentOnly: true` can be activated; those with `mandatory: "development"` are
  active.
* The source check (`POST /v1/catalog/check`) for any signed-in account of the tenant, and the
  sources of every installed module, not only of active ones (`GET /v1/modules/{name}/sources`).
* Tenant administrators can run a schedule on demand (`POST /v1/modules/{name}/schedules/{op}/run`).
* `purge-tenant` and `purge-object` (and `POST /v1/operator/purge/object`) no longer ask for the
  tenant's name as confirmation.
* On a plain-HTTP development instance (`I3CM_DEV_HTTP`), device cookies go without `Secure`; with
  the office's proof check in log mode (`I3CM_WOPI_PROOF=log`), office calls with a bad proof are let through with a warning.
* Module code sees the tenant as a development tenant from the next request and may behave
  differently there.
* Not unsigned packages by itself: packages without a trusted signature and catalog entries of the
  source `dev` are an instance-wide matter and need `I3CM_ALLOW_UNSIGNED_PACKAGES` as well (below).
  On such an instance, `dev` entries the operator offers can be requested by every tenant,
  development tenant or not; the switch of one tenant changes nothing about that.

Why there is no way back: from the switch on, data in the tenant may have been written by modules
or schedules nobody reviewed, by an office whose proof was not checked, or under looser checks of
sources, and the kernel cannot tell those writes apart from the ones before. Switching back would
present that data as production data again. The tenant keeps its history, and `developmentSince`
says from when on its data cannot be trusted as such.

Source checks (`POST /v1/catalog/check`) run a Node process each; at most 2 run at the same time per
tenant and 4 per instance, one more is answered with 429 `check.busy`.

### Mandatory modules

A module that declares `mandatory: true` is active in every tenant without activation, and so is
every module it requires, directly or through other modules (its `requires` chain), also one that
is not mandatory itself. A new tenant has them from its creation. When a module becomes mandatory
(the image or an install brings a version that declares it, or a mandatory module starts to
require another module), the module sync activates it in every existing tenant at the next start,
with its chain: its rooms, profiles and carriers are created and its `activate` hooks run, as for
an activation by the tenant administrator. A tenant in which that fails opens with the module held
and does not keep the others waiting ([When a sync fails](#when-a-sync-fails)). A module of the
chain waits for the modules it requires: when one of them is held in a tenant, the module is not
set up or upgraded there either but held too, with `module.requirement_held` naming the
requirement (`requires`), so it never runs without a module it builds on; the next sync that
gets the requirement through sets up both. The sync takes the modules in the order of their
`requires`. Such a module stays active: activating it by hand answers `module.active`, and an install of it cannot be withdrawn
(`install.mandatory`). A module only for development tenants is never brought into another tenant
this way, not even when a mandatory module requires it.

The mandatory modules of the image are `tasks`, `dms` and `mail` (which requires `dms`). `text`
and the colour schemes (`colors`) join them in a later release, as published packages in `deploy/modules.lock.json`
([deploy/modules/README.md](../../deploy/modules/README.md)); the module sync then activates them
in every tenant at the start, as described. Tenants in which one stayed held show in
`GET /v1/operator/modules/sync` and in the `failed` count of `GET /health?format=json`.

A module that only a mandatory module's chain kept active becomes inactive in every tenant when
the mandatory module no longer requires it (or is no longer mandatory): nobody deactivates it,
but from the next start on its rooms and data are hidden like those of any inactive module (they
are not removed). While the chain keeps it active it cannot be activated by hand
(`module.active`); a tenant that wants to keep using it activates it after such an upgrade, and
its rooms and data are visible again. Module authors keep a requirement as long as tenants may
depend on it, or say in their release notes that it goes.

## Installing modules

Installing is the operator's job and applies to the whole instance; activating is the tenant
administrator's job and applies to one tenant ([../tenant-admin/](../tenant-admin/README.md)).

* From a package file: `i3cm-server module install <name>-<version>.tar.gz [--trusted <hex key>]`;
  the signature is read from `<file>.sig`.
* From the registry: `i3cm-server module install <name>[@<version>] --registry <url or file>`; the
  checksum must match the registry entry and the signature one of the trusted keys. Without a
  version the newest release by SemVer is installed (`0.10.0` after `0.9.0`); a pre-release, or
  an entry whose version is no SemVer version (such as `1.0`), only when named. Set
  `I3CM_REGISTRY_TOKEN` for private release assets; it is sent only over `https://`, and a plain
  `http://` URL that would receive it is refused (`registry.insecure`), loopback hosts
  (`localhost`, `127.0.0.1`, `::1`) aside. An entry without `signature` is refused
  (`registry.no_signature`). An entry the server cannot read is left out with a warning in the
  log; when it is the version named, or newer than the one that would be installed, the
  installation stops (`registry.unreadable_entry`).
* Trusted keys: the key of i3cm-org is built in; add your own keys (for self-signed modules, e.g.
  customisations of your own) with `--trusted`, `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE`.
  Your keys add to the built-in key and never replace it; the built-in key itself changes only with
  a new kernel release.
* A development instance (`I3CM_ALLOW_DEVELOPMENT=true`) that also sets
  `I3CM_ALLOW_UNSIGNED_PACKAGES=true` installs packages without a trusted signature, with a
  warning, so that a module under development need not be signed for every build. Do not set them
  on instances with business data. `I3CM_ALLOW_UNSIGNED_PACKAGES` without
  `I3CM_ALLOW_DEVELOPMENT` stops the start. **Changed in 0.12.4:** `I3CM_ALLOW_DEVELOPMENT` alone
  now allows development tenants only; an existing development instance refuses unsigned packages
  after the upgrade until the second switch is set.
* A module's version is the one its package's `module.json` declares, on every way of installing
  (from a file, from the registry, over `POST /v1/operator/modules/install` and its dry run). The
  file name does not count: a package named otherwise (`build.tar.gz`, `<name>-latest.tar.gz`)
  installs with the declared version. A package whose `module.json` declares no version is refused
  (`install.no_version`); a file name of the form `<name>-<version>.tar.gz` (the version starting
  with a digit and containing a dot) for another version, or a registry entry naming another
  version than its package, is refused (`install.version_mismatch`), and so is a registry entry
  naming another module than its package holds (`install.name_mismatch`); nothing is installed
  then. A package built by an earlier `pack` with a `--version` other than the one in `module.ts`
  is refused now: rename its file to the version its `module.json` declares or pack it again; for
  a registry entry, its publisher packs it again.
* Installing the same package again (same bytes, same signature) with all its files in place
  changes nothing: `module install` and `worker install` end with exit code 0, say `unchanged` on
  the error output and answer `"unchanged": true`. A different signature, a missing or altered
  file, or a recorded version other than the one the package declares installs it again; files
  the package does not have (for example under `ui/`) are not looked at then. Earlier kernels
  recorded `0.0.0` for a package whose file was not named `<name>-<version>.tar.gz`; installing the
  same package again corrects the version in `GET /v1/operator/packages` and `GET /v1/modules`.

The installer checks the package, its catalog part against the installed catalog, creates the tables of
the module (all or nothing) and puts `module.json`, `module.wasm`, texts, UI templates and sources into
the modules directory. The module is in force after the next start of the main containers; then tenants
can activate it.

**Installing next to running servers.** The installer and every server start run only the schema
statements the database has not applied yet; each applied statement is recorded by its fingerprint in
the table `schema_state`. Once the servers run the installer's kernel version and the schema is
current, an install runs only the new module's statements, which create its own tables, so it neither
waits for nor deadlocks with a running server's orders or search index build.

When statements on existing tables are due (a kernel upgrade, a module update that adds attributes),
they hold one advisory lock, so installers and starting containers apply them one after the other,
and each statement waits at most 5 seconds for its table lock. The install holds the locks of the
statements it ran while it waits for the next one, so it can still meet a deadlock with the search
index build; it is then tried again. The whole install is tried three times (about 18 seconds of
waiting for table locks in all, plus up to 60 seconds per try for the lock of another installer or
container that is changing the schema: about 198 seconds at worst); then it fails with
`database.schema_busy` (exit code 6) and installs nothing. Repeat it when the servers are idle, or stop
them for the upgrade.

A database that a 0.12.4 installer changed last, with no server of a later version started since, is
not taken over as it is: the first install of the later version runs the whole kernel schema and can
meet the case above. Start a server of the new version first.

A tenant that holds two live configurations of one module type keeps the index that allows only one
from being made; until one of them is deleted, every start and every install tries that one index
again (it locks only that configuration table, against writes, for a moment).

A statement is not run again once it is recorded. If a table, column or index of the schema was
dropped by hand, delete the records (`DELETE FROM schema_state;`) and start a server: every statement
then runs once more and puts back what is missing.

**Updates reach existing tenants after a start.** A started server brings every tenant to the
installed version of each module that is active there (mandatory or activated): missing module rooms,
profiles and carriers are created, the rights and includes of the module's profiles are set to those of
the module, and missing profile assignments of carriers are added. A profile that the new version no
longer defines is kept (assignments stay valid) and logged as a warning (`module sync: …`); remove it by
hand if it is no longer wanted. The step is idempotent: a start without changes changes nothing.
Profiles of a module belong to the module (tenant administrators assign them, they do not edit them),
so the sync sets them to the module's definition. Carrier names carry the module's namespace; a name
already used by another module is skipped with a warning. The server serves while this module sync
runs in the background; how tenants are closed until their sync ran, what several containers do and
what happens when a sync fails is described under
[Module sync and several containers](#module-sync-and-several-containers). The package format and signatures are described in
[../developer/modules.md](../developer/modules.md).

**A dry run before installing.** `POST /v1/operator/modules/install?dry_run=true` (also a bare
`?dry_run`; another value than `true` or `false` is 400 `install.bad_dry_run`) fetches and checks
the package as the installation does (checksum, signature, kernel version and features, module
code, the merged catalog, the tables in a transaction that is rolled back) and keeps nothing: no
file in the modules directory (only its lock file is taken), no download, no recorded package.
Then, for every tenant in which the module is active under the new catalog (activated, mandatory
or required by such a module), it runs the module's sync as the next start would run it, in a
transaction per tenant that first creates the new tables and is rolled back. Module code does not
run in a dry run: lifecycle hooks are named in a warning instead. A refusal is the same as
without dry run. The answer:

```json
{"dry_run": true, "module": "crm", "version": "1.3.0",
 "installed": {"module": "crm", "sha256": "…", "tables": 12, "files": ["crm.json", "…"]},
 "tenants": [{"tenant": "…", "name": "acme", "report": {
   "changes": ["crm: profile crm:auditor created", "crm: version 1.3.0 after 1.2.0"],
   "withdraws": [{"id": "profiles.retired", "params": {"module": "crm", "profile": "crm:old"},
                  "description": "crm: profile crm:old is no longer defined by the module (kept)"}],
   "warnings": ["crm: upgrade hooks are not run in a dry run"]}}]}
```

`installed` is what the installation would do (`files` it would place, `tables` the statements
of the catalog); `tenants` lists only the tenants the module reaches. A report has a fixed form:
`changes` and `warnings` are texts, a module whose sync would fail is an entry `{"id", "params",
"description", "hint"}` among the warnings, and `withdraws` lists what the sync takes away or opens
up: `profiles.retired` (a profile the new version no longer defines; it is kept and its
assignments act on) and `block_removed` (a block the profile's new version lacks, so its
assignments no longer keep others out). The dry run takes the tables' locks while each tenant's
check runs, as an installation does; run it when the change of tables is small or the servers are
idle. The server offers it when `GET /v1/version` names the feature `install-dry-run`; a server
started without a store for it answers 400 `install.dry_run_unsupported`.

The UI frame loads `modules/<ns>.html` and the module's browser code (`modules/<ns>/<ns>.js`) for every
active module. The server serves them from its modules directory under `/v1/ui/modules/{path}` (public, no
token); the nginx of `deploy/compose.ui.yaml` maps `/modules/` there, so installing a module needs no
copying into the frame. The page is served with a Content Security Policy (`script-src 'self'` plus
the hash of the frame's import map, `deploy/ui/nginx.conf`): a proxy of your own must pass that header
on, or set the same value. The policy allows connections only to the page's own origin
(`connect-src 'self'`): an API on another host needs that host added there. Changing `ui/index.html` changes the hash (`ui/test/csp.test.mjs` fails
until both agree).

### Installs requested by tenants

With an operator tenant, tenants request modules themselves, and you decide what they may request
and when the instance restarts for it ([API](../developer/api.md#catalog-and-installs)):

* **The catalog** is written by the controller of a host (`i3cm-start`) from its checked lists, one
  call per source. It shows up as `base:RegistryEntry` objects in the operator tenant; look at it
  before you offer anything, like any objects of that tenant:

  ```sh
  curl -s -H "Authorization: Bearer $TOKEN" \
       'https://<instance>/v1/types/base:RegistryEntry/objects?attr=name&eq=crm'
  ```

  Each entry shows `offered` and `withdrawn`. Entries missing from a newer list become `withdrawn`,
  they are not deleted. A list never changes the bytes of an entry it named before: a changed
  package needs a new version.
* **Offer** an entry with `PATCH /v1/operator/registry/{source}/{name}/{version}`
  `{"offered": true}` (and take the offer back with `false`); this offers every kind of that name
  and version (package and image) at once, and the answer shows the entries as stored. Only offered
  entries are visible to tenants (`GET /v1/registry`). With `I3CM_REGISTRY_OFFER_DEFAULT=all` every
  new entry is offered at once; keep the default `none` on a shared instance.
* **A source stuck on a wrong list version** (every list answers `registry.stale_list`):
  `DELETE /v1/operator/registry/{source}` forgets its version and withdraws its entries; the next
  list of the controller is taken again, and entries it names keep their offer.
* **An install of a package that is already in the modules directory** (in the requested version)
  becomes active in the tenant at once. Nothing restarts.
* **An install of a new package** needs a restart, which interrupts every tenant. The controller may
  fetch and check the package at any time, but the kernel accepts the step that leads to the restart
  (`waiting_restart`) only within the host's `restartWindow`, or within 24 hours after you confirmed
  this one install. Without a window `next` says "waits for the operator's restart window". Find the
  install with `GET /v1/operator/installs?state=requested` (every tenant's installs, with `id`,
  `tenantName`, state and the serving `host`), then confirm it:

  ```sh
  curl -s -X PATCH -H "Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
       -d '{"confirmRestart": true}' https://<instance>/v1/operator/installs/<id>
  ```

  Several tenants asking for the same package share one fetch and one restart. A tenant requests at
  most 3 new packages in 24 hours; taken back and failed requests count.
* **Several hosts:** the first host whose controller moves an install serves it, and its window
  decides; other hosts no longer see it.
* **Another version** of a package that is on the instance, or being installed, is refused
  (`install.version_conflict`): changing the version applies to all tenants, so it stays your
  decision (`i3cm-server module install`, see above).
* The kernel, the database and the controller are listed but never installed this way
  (`install.not_installable`).

Every step is in the tenant's audit and, for the controller's and your steps, in the operator
tenant's.

### What module code may do with uploads

An upload answers a pickup ticket `tk_…`. The ticket is a bearer credential: whoever holds it may
attach the content once, and the rights on the object decide. A client hands a file to a module
operation by putting the ticket into the parameters; module code attaches it with a `content`
operation (`"ticket": "tk_…"`), also under a carrier handle. A ticket the code makes up, one of
another tenant, or one already used is `ticket.invalid`. Module code cannot see other tickets: only
a hash of each is stored. Module code that reads an object may ask for a fresh ticket of its content
(`content-ticket`); with it the content is attached elsewhere without copying bytes.

Tickets not attached expire after `I3CM_TICKET_TTL` (24 hours), or are released earlier by their
account (`POST /v1/tickets/release`). An account may hold 1 000 tickets for existing content
(`ticket.too_many`; tickets of uploads do not count there) and 8 GiB of uploaded bytes not yet
attached (`upload.staging_full`). Details:
[the API reference](../developer/api.md#uploads).

## Module sync and several containers

Since 0.11.1 the module sync described above no longer runs before the server answers. The server
serves at once and syncs the tenants in the background; a **sync gate** keeps a tenant closed until
its sync for the running module state has run, and decides which container's module state applies
when containers with different states share the database.

> **0.11.0 → 0.11.1 is not a rolling upgrade.** Stop every 0.11.0 container before the first
> 0.11.1 container starts. See [README.md](README.md#upgrades).

### What clients see

A tenant whose sync has not run for the running catalog answers every request with
`503 tenant.syncing` and `Retry-After: 5`, redeeming an invitation included (the invitation stays
unused). The first such request moves the tenant to the front of the queue, so the wait is usually
short. Exceptions: the read-only self-description (`GET /v1/catalog`, `/v1/types`, `/v1/types/{t}`,
`/v1/modules`; `/v1/me` answers only the account id and the tenant, with `"syncing": true`) and
`POST /v1/session/signout`.

| Client | On `503` with `Retry-After` |
|---|---|
| browser UI | repeats, with a notice while it waits |
| Rust client (`i3cm-client`), the command line `i3cm` and its file system | repeat, each call for at most a minute |
| drones (`i3cm-core-client`) | repeat, up to 3 attempts, each waiting `Retry-After` for at most a minute |
| .NET client, your own integrations | see the 503: repeat after `Retry-After` seconds |
| Collabora, ONLYOFFICE | their WOPI calls (`PutFile` among them) fail until the tenant is open |

Because the offices do not repeat, plan a deploy outside editing hours, or let the start sync
finish before users return.

### Which container decides

The running catalog (the module state of a container) is identified by the kernel version, the
build revision (when the image build sets `I3CM_REV`), the catalog and the checked module code
(packages and bundle; a modules directory without packages is not part of it).

Every container that serves (`i3cm-server serve`, `dev`) registers as an instance: it draws a
`generation` from a database sequence (strictly increasing, unique, independent of any clock) and
writes a heartbeat every `I3CM_INSTANCE_HEARTBEAT` seconds (default 10). It counts as **live** while
its heartbeat is younger than `I3CM_INSTANCE_ALIVE` seconds (default 60). The command line and
tools (`init-tenant` among them) do not register; what they record counts as the oldest, and a
running server syncs a tenant created that way at its first request, lifecycle hooks included.

For every tenant and catalog the database records the sync's state (`complete`; `held_modules`:
open, with failed modules held; `stale`: a sync of another catalog came since) and the generation of
the latest instance that recorded it. **The live instance started last decides:**

* A container finds a tenant open when its own record is `complete` or `held_modules`, or when the
  latest record is of another catalog by a later generation and an instance of that catalog with a
  later generation is still live. In the second case it serves the tenant as that instance left
  it, changes no profiles and does not sync it back, also not on a request.
* A container started after the latest record with another catalog finds the tenant closed and
  brings it to its own catalog before it answers for it.
* Containers of one catalog share the record: the second one finds the tenants open.
* Two containers never interleave the sync of one tenant, whatever their catalogs (the tenant's
  sync lock).

What follows for deploys from 0.11.1 on:

* **Rolling deploy X → Y:** the X containers started before Y keep serving the tenants Y synced, as
  Y left them (mixed operation). Tenant administrators see `module.stale` on such a container (see
  below). When the X containers are gone, nothing more happens.
* **Rollback X, Y, X:** the new X container is the one started last; it finds the tenants closed
  and brings them back to X. The Y containers, now the older ones, then serve them as X left them
  while that X container is live.
* **An old container restarts during the deploy:** it counts as started last and syncs tenants back
  to the old state. Restart the new containers afterwards, or force a sync on them (below).
* **A container stops.** An instance without a heartbeat still decides for
  `I3CM_INSTANCE_GRACE` seconds (default 300) after it stopped counting as live, so a new version
  that crashes and restarts in a loop does not make the old containers sync the tenants back after
  every crash. Once no instance of the later catalog is live or within its grace, the remaining
  containers keep serving the tenant as it is and sync it to their own catalog in the background
  (at the next request, by the scheduler, or by their heartbeat; logged). The tenant switches with
  the record and does not answer `503` in between.
* **Timing.** A container sees a record changed by another one within 5 seconds, and the end of
  another instance within `I3CM_INSTANCE_ALIVE` seconds plus the grace. An instance that cannot
  reach the database counts as gone for the others once `I3CM_INSTANCE_ALIVE` has passed; when it
  reaches the database again it goes on with the generation it drew at its start (it does not
  count as started later).
* **After restoring the database from a backup, restart every container.** The generation
  sequence may be behind the instances recorded since, and a container that keeps running would
  count as older than it is (a new container that draws a generation already taken draws again).
* Records of catalogs not synced for 30 days are removed at a sync of the tenant; instances not
  seen for a day are removed by the heartbeat of any running container.

### Slots, queue and lock

Every sync of a tenant, whoever asks for it (the start pass, a request, the scheduler, the
operator, a new tenant), takes one of the container's slots and then the tenant's sync lock, which
it holds to the end, its record included.

* **Slots** (`I3CM_SYNC_PARALLEL`; the older name `I3CM_MODULE_SYNC_SLOTS` is read when the new
  one is not set): a sync holds up to three database connections, and three connections of the
  pool stay for requests, so the slots are at most (`--pool` − 3) / 3, at least 1. That is also
  the default (9 with the default pool of 32); a larger setting is lowered to it. A value that is
  not a whole number of at least 1 stops the start (`config.bad_value`, naming the setting); an
  empty one counts as not set. Each slot syncs one tenant at a time.
* **Queue:** tenants asked for by a request, a new tenant and the operator's come first, then the
  background pass, which gets at least every fourth turn. A tenant is queued once; whoever waits
  for a tenant whose sync is under way gets a fresh sync after it.
* **Lock** (`I3CM_MODULE_SYNC_LOCK_TIMEOUT`, default 30 seconds): a sync that does not get the
  tenant's lock in that time (another container's sync holds it, perhaps in a hanging hook) ends
  with `module_sync.lock_timeout` and is tried again. This is not counted as a failure; the tenant
  stays closed until the other sync ends.
* The lock is held by a transaction that stays idle while the modules sync on other connections.
  A database `idle_in_transaction_session_timeout` shorter than the longest sync (module hooks
  included) ends it, and the sync fails as a whole: leave it unset or set it well above that.
* The scheduler skips tenants still syncing, and held modules, like a run claimed elsewhere: no
  failure is counted. Once the background pass is over it queues a tenant still closed, and a
  tenant with held modules, at most every five minutes each, so a module held after a passing
  fault is released without a restart.

`I3CM_MODULE_SYNC_BUDGET` and `I3CM_MODULE_SYNC_PARALLEL` are no longer used (no released version
read them); a start that still sets one logs a warning.

`GET /health` (no token, always 200) answers the text `ok`. `GET /health?format=json` adds counts
for monitoring, from the container's memory: `failed`, the tenants whose last sync in this
container failed as a whole or left a module held (a later sync of the tenant that succeeds takes
it out again), and while the start's pass runs `syncing` with the tenants of the pass that are
done, still waiting (running ones included) and failed at their sync in this pass:
`{"status": "ok", "failed": 1, "syncing": {"done": 3, "waiting": 9, "failed": 1}}`. Once the pass
is over `syncing` is left out and `failed` keeps counting. No tenant is named; the details,
which tenants and why, are in `GET /v1/operator/modules/sync`.

### When a sync fails

**One module fails** (an error of its definitions or its code, a database error of one of its
statements, a cancelled statement such as a statement timeout, an order to repeat): the failure is
logged per module, the tenant opens all the same, and the other modules and tenants go on. The
module is held for that tenant and catalog and answers `module.upgrade_pending` (409) there: its
operations, its schedules, its hooks in orders of others (so such orders are refused) and calls of
other modules to it. The same holds for a module with lifecycle hooks whose hooks have not run for
the installed version (the server ran without module code). A held module is released inside its
own next sync. A module without code whose sync failed keeps its profiles and rights of before;
the log names it. A module whose lifecycle hooks reach another module still waiting for its own
upgrade is tried again once that one synced; two modules whose upgrades each write what the other
one's hooks see both stay held (release them one after the other with a version that drops the
cross hook). `upgrade` hooks run only for a higher module version: a container that still runs an
older version finds the newer version recorded, runs no hook, keeps the record and logs a warning.

**The sync fails as a whole** only on a fault of the database or the connection: no connection
within the pool's wait, a lost connection, or SQLSTATE class 08, 40, 53, 58, XX or 57P (a
shutdown). It records nothing: the tenant stays closed and is queued again by its next request (not
before 5 seconds after the failure). From the third such failure in a row the log has an alarm
(`module_sync.failing`) and the status lists the tenant under `failing`. Only faults a module's own
statements can cause count as strikes against it (SQLSTATE classes 40, 58 and XX): when the same
module failed the sync as a whole that way three times in a row, the next sync holds that module
instead and the tenant opens. A full pool, a lost connection, missing resources, a shutdown and
waiting for another container's lock never strike a module. A sync of an open tenant (a retry of
its held modules) that fails as a whole leaves the tenant open.

The next start repeats an incomplete sync; the operator repeats it at once (below).

**Lifecycle hooks in sections.** A lifecycle hook with much to do runs in sections, each an order
of its own; while a hook has sections left, the module waits (`module.upgrade_pending`). After a
restart the next sync continues the hook where it stopped. If the module's new code no longer
declares that hook, the sync fails with `module.section_hook_gone`; if a newer version arrives
meanwhile, the unfinished sections are dropped and the newer version's hooks run from the start.

### Placement rules of a module

When a module version changes its placement rules, assurances or rooms (also when it drops all
its rules), the sync applies them to the stock of each tenant after the modules are synced; an
activation of such a module applies them at its end. The run goes in batches of 1,000 objects,
each its own order in the history (`function` `rules`, the module's carrier as identity; batches
that change nothing leave no order), each taking the tenant's sync lock on its own, so a waiting
sync gets its turn between two batches; the assurance pass at the end only reads. The sync's
result names the run (`<module>: placement rules applied (N objects)`; N counts the objects each
pass went over, so an object can count more than once).

Until the run of a tenant is done, the module's operations, its schedules, its hooks in others'
orders and writers of its types (and of the types its rules look at) there answer
`module.upgrade_pending`; reads go on. The tenant's sync record stays incomplete until the run is
done, so a run cut short (a deploy stops the container, a batch fails) starts over at the next
start or with the scheduler's retry; it finds what it already wrote. An activation whose rules run
fails answers the error, but the module is active and waits until a sync applies its rules.

When a tenant's stock breaks an assurance, the module stays held there and the other tenants go
on. The failure (`module.assurance_failed` in the job's `tenants[].failed` of
`GET /v1/operator/modules/sync/{job}`, and in the log) carries the broken check under `cause`:
`assurance`, `id` (the object), `room`, and `reason`. For `excludes`, have the tenant
administrator end the assignment or group membership that breaks it; that is still possible while
the module is held. For `requires`, set the object's room end with `repair room-end` (below). Held
modules are retried by the scheduler at most every five minutes, and each retry runs the module's
rules over the whole stock again; to retry at once, use the forced sync (below).

A reference a placement rule or assurance reads rooms from (a room end) is set only by its module.
When one is wrong and the module offers no operation to fix it (a `requires` assurance holds the
module, a rule keeps answering `placement.no_target`, an end points at a wrong room), repair it:

```sh
i3cm-server repair room-end --tenant T --object ID --end room --room ROOM --who "J. Doe" --reason "wrong project room"
i3cm-server repair room-end --tenant T --object ID --end room --clear --who "J. Doe" --reason "room deleted"
```

`--tenant` is the tenant's name. `--end` names the end as seen from `--object`; for a rule reading
`end.end2`, repair `end2` on the object reached. Either `--room` or `--clear` is required. The
repair runs as the kernel, so the rights and a waiting or held module do not stop it. It needs the
same database and catalog settings as `purge-object`, and it prints the result as JSON (`txn`,
`object`, `end`, `before`, `room`, `movements`). It is one order of its own (`function` `repair`
in the history, an audit line `repair.room_end` with who, why and the rooms before), and the rules
are evaluated again at its end. It refuses an empty `--who` or `--reason`
(`repair.reason_required`), an end that no rule or assurance reads (`repair.not_a_room_end`), an
unknown object (`object.not_found`), a room that is not a live room or is the root
(`repair.bad_room`), a room on the other side of the park boundary than the object
(`room.park_boundary`), a room at or above where a `reparent` rule hangs the object's room
(`room.cycle`), and, like any order, a broken assurance or a rule that cannot follow; then nothing
changes. There is no HTTP route for it yet.

### Status and a forced sync

These calls belong to the operator surface (next section) and answer for **the container that
receives them**; behind a load balancer, ask each container.

`GET /v1/operator/modules/sync` answers the sync state of the container:

| Field | Meaning |
|---|---|
| `catalog` | fingerprint of the container's running catalog |
| `generation` | the generation it drew at its start (none when it does not serve) |
| `liveInstances` | the live instances per catalog, as of its last heartbeat |
| `supersededTenants` | how many tenants it serves as a later-started live instance of another catalog left them |
| `stale` | `true` while `supersededTenants` is not 0: this container runs an older module state than a live container started later |
| `graceSeconds` | the grace of stopped instances (`I3CM_INSTANCE_GRACE`) |
| `reclaiming` | how many tenants it is taking back to its own catalog since no instance of the later catalog is live or within its grace; a count that does not fall points to a take-back that keeps failing |
| `slots`, `peak`, `running` | the sync slots, the most syncs that ran at the same time since the start, and the syncs running now |
| `queuedRequested`, `queuedBackground` | tenants waiting in the two lanes of the queue |
| `backgroundDone` | whether the background pass after the start is over |
| `failing` | the tenants whose syncs fail as a whole or wait, each with `tenant`, `failures`, `waits` (for another container's lock), `tenantOpen`, `since`, `module` (the module struck, if any), `error`, `alarm` (from the third failure or wait in a row of a closed tenant) and `reclaiming` |

A healthy container after its start shows `backgroundDone: true`, nothing running or queued, an
empty `failing` and `stale: false`. From the third wait for another container's lock in a row the
log has `module_sync.waiting`.

`POST /v1/operator/modules/sync` (`{"tenant": "<name>"}`, or no body for all tenants) repeats the
module sync, lifecycle hooks included, for every named tenant whether synced already or not, in the
background, through the container's queue (a named tenant at the front, all tenants in the
background lane) and slots. It answers `202 {"job", "status": "running"}` at once
(`404 tenant.not_found` for an unknown name). `GET /v1/operator/modules/sync/{job}` answers the
status (`running`, `done`, `failed`) and, once done, per tenant what changed, what it noticed and
which modules failed (`tenants`), each tenant also as a `report` of the fixed form the dry run of
an installation gives ([Installing modules](#installing-modules)). Where an `activate` or
`upgrade` hook of a module answered a `report` (kernel feature `hook-report`), the tenant's sync
and its `report` carry `modules` with an entry per such module:
`{"hook", "from", "to", "report"}`, the report of the hook's last answer, at most 16 KiB (a larger
one shows as `{"truncated": true, "bytes": n}`, with a warning in the log). The same report is in
the server log at `info` as `lifecycle hook report` (fields `module`, `tenant`, `hook`, `op`,
`from`, `to`, `report`), also for the syncs of a start. A module whose hook gave none has no entry;
see [hook reports](../developer/modules.md#hook-reports). Jobs live in the server process that
runs them (the last 100): ask the same container.

The forced sync always syncs to the catalog of the container that receives it, also when a
container started later recorded another one. On an older container, while a later-started
container of another catalog is live or within its grace, that one finds the tenant closed at its
next request and brings it back: the forced sync does not stick until the later container is gone.

### `module.stale`

While a container serves a tenant as a later-started live container of another catalog left it,
`GET /v1/modules` on that container carries, at every module, `stale` with
`{"error_id": "module.stale", "description", "hint"}` (otherwise `null`). It is a notice, not an
error: the container runs an older module state, serves the tenant with the profiles and rights of
the newer one and changes no profiles. Nothing is to do while a rollout runs; it ends when the
containers run the same module state. A `module.stale` that stays means an old container was left
running: stop or update it.

## The operator surface over HTTP

For operators without a shell, the server offers these calls over HTTP. With `I3CM_OPERATOR_TOKEN`
(at least 32 characters) and a modules directory set, the secret opens all of them except the
operator session. The routes for people, marked below, are also open to a person holding
`base:operator` in the operator tenant, with or without the secret.

| Call | Purpose | People |
|---|---|---|
| `GET /v1/operator/registry` | entries of the configured registry | |
| `POST /v1/operator/modules/install` | `{"name", "version"?}`: install from the registry; reads `I3CM_TRUSTED_KEYS_FILE` anew, and a file it cannot read or check answers 500 `operator.trust_unreadable` (details in the server log only); `?dry_run=true` checks and keeps nothing ([above](#installing-modules)) | |
| `GET /v1/operator/packages` | the installed module packages (below) | |
| `GET /v1/operator/modules/sync` | sync state of the container (above) | |
| `POST /v1/operator/modules/sync` | repeat the module sync of one tenant or all (above) | |
| `GET /v1/operator/modules/sync/{job}` | state and result of such a sync | |
| `POST /v1/operator/purge/object` | remove one object for good ([README.md](README.md#removing-data-for-good)) | |
| `POST /v1/operator/gc-blobs` | remove blobs nothing refers to, and stray files ([README.md](README.md#removing-data-for-good)) | |
| `GET /v1/operator/ui/pages` | the operator pages the loaded modules declare: `module`, `moduleTitle`, `name`, `title` ([api.md](../developer/api.md#pages-of-the-user-interface)) | yes |
| `GET /v1/operator/tenants` | the tenants of the instance: `id`, `name`, `createdAt`, `operator`, `development`, `developmentSince` (development tenants only) | yes |
| `POST /v1/operator/tenants` | create a tenant with a claim (above) | yes |
| `POST /v1/operator/tenants/{id}/claim` | a new claim for a tenant nobody claimed (above) | yes |
| `PUT /v1/operator/tenants/{id}/development` | `{"development": true, "confirm": "<name>"}`: switch the tenant to development mode for good; `DELETE` is always `tenant.development_one_way`, for an id that is no tenant `tenant.not_found` ([above](#development-tenants)) | yes |
| `POST /v1/operator/tenants/{id}/redact` | redact an object of the tenant ([README.md](README.md#redacting-an-object)) | yes |
| `GET`, `POST /v1/operator/hosts`, `GET`, `PATCH /v1/operator/hosts/{id}`, `POST /v1/operator/hosts/{id}/account` | hosts and their controller's account ([above](#hosts-and-deployments)) | yes |
| `GET`, `POST /v1/operator/deployments`, `GET`, `PATCH /v1/operator/deployments/{id}` | deployments: approve, stop, host, outbound targets, `recoverAllowed` ([above](#hosts-and-deployments)) | yes |
| `PATCH /v1/operator/registry/{source}/{name}/{version}` | offer an entry of the catalog, or take the offer back ([above](#installs-requested-by-tenants)) | yes |
| `DELETE /v1/operator/registry/{source}` | reset a source: forget its list version, withdraw its entries ([above](#installs-requested-by-tenants)) | yes |
| `GET /v1/operator/installs` | every tenant's installs, `?state=` to filter ([above](#installs-requested-by-tenants)) | yes |
| `PATCH /v1/operator/installs/{id}` | `{"confirmRestart": true}`: allow the restart for one install for 24 hours ([above](#installs-requested-by-tenants)) | yes |
| `GET /v1/operator/backup-scopes`, `PUT`, `DELETE /v1/operator/backup-scopes/{drone}` | the tenants a backup reader reads, as `base:BackupScope` objects of the operator tenant ([tokens-backup-fuse.md](tokens-backup-fuse.md#application-backup)) | yes |
| `/v1/operator/hosts/me/…` | the controller of a host with its account's token: lock, desired state, report, the bridge ([api.md](../developer/api.md#hosts-deployments-and-the-bridge-for-drone-tokens)) | controller |
| `PUT /v1/operator/registry/{source}`, `PATCH /v1/operator/installs/{id}` with `state` | the controller writes the catalog and moves installs on ([api.md](../developer/api.md#catalog-and-installs)) | controller |
| `POST /v1/operator/session` | open an operator session; not with the secret (below) | only |
| `DELETE /v1/operator/session` | end the operator session sent with it (below) | only |

With the secret, every call sends `Authorization: Bearer <operator token>`, separate from tenant
tokens. Without the variable, the calls without a mark do not exist. Installing, the module sync,
purging and removing blobs stay with the secret: they act on the whole instance or remove data for
good.

People holding `base:operator` reach the routes marked "yes":

* with their own token, issued on the command line (`create-token`, the start token of
  `init-tenant`) or by a request made with such a token, never one made in a browser session;
* or with an operator session, opened with that token:

  ```sh
  i3cm-server create-token ops alice --ttl 1 --out /tmp/alice.token    # on the host, then copy it out
  curl -s -X POST -H "Authorization: Bearer $(cat alice.token)" https://<instance>/v1/operator/session
  ```

  answers `{"token", "id", "expiresAt"}`. Send that token as `Authorization: Bearer` to the routes
  marked "yes", for 30 minutes at most and never longer than the token it was opened with; it ends
  when that token is revoked. A session does not open another one, and opens no other route
  (`auth.operator_session`). A person has at most five open sessions; opening a sixth ends the
  oldest. `DELETE /v1/operator/session` with the session itself ends it at once.

From the command line your own token reaches the routes directly; the session is meant for a page
that should not hold a long-lived token, so keep the token you open it with short-lived
(`--ttl 1`). **The operator page (`operator.html`) does not open sessions yet:** it still takes the
operator secret, so without the secret a person reaches these routes over HTTP as shown.

They never take the device cookie of a browser sign-in (`operator.session_required`): code of a
module page runs in the same origin as the person and could otherwise call them. A person without
the profile, an agent and a module's carrier get `rights.denied`.

Audit: opening and ending a session, creating a tenant, a new claim and listing the tenants (a read
across the instance) each write a line in the audit of the operator tenant with the person as actor
(with the secret: the kernel, tool `operator:secret`; from `new-claim` on the host:
`operator:host`), and one in the tenant acted in, if any, with the actor `operator:<login>`. Listing
the modules' operator pages reads only the catalog and writes nothing.

`GET /v1/operator/packages` answers the installed packages, one entry per module:

```json
{"packages": [{"name": "mail", "version": "1.4.0", "sha256": "…", "installedAt": "2026-12-01T09:30:00Z",
  "inCatalog": true,
  "history": [{"version": "1.4.0", "sha256": "…", "installedAt": "2026-12-01T09:30:00Z"},
              {"version": "1.3.2", "sha256": "…", "installedAt": "2026-11-12T14:05:00Z"}]}]}
```

`version`, `sha256` and `installedAt` (UTC) describe the current package. `history` lists every
package installed for the module, the current one included, newest first. `inCatalog` says whether the catalog this server has
loaded holds the module; `false` means the package is recorded but this container does not run
it. The list is empty before the first package is installed.

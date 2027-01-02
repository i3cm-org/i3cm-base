# Operator guide

The operator runs an i3cm instance: one database, one or more main containers, the installed
modules. Tenants and their administrators are described in [../tenant-admin/](../tenant-admin/README.md).

| Page | Content |
|---|---|
| this page | installation, first tenant, upgrades |
| [configuration.md](configuration.md) | every setting, where it comes from, defaults |
| [tenants-and-modules.md](tenants-and-modules.md) | tenants, development tenants, installing modules, the operator surface |
| [tokens-backup-fuse.md](tokens-backup-fuse.md) | tokens from the command line, backups, FUSE and containers |
| [office.md](office.md) | an online office in production: Collabora or ONLYOFFICE, hardening, updates, checks |

What changed between releases is in [CHANGELOG.md](../../CHANGELOG.md).

## Install

The kernel image contains the server (`i3cm-server`), the agent program (`i3cm`), the catalog of the
kernel, Node and `typecat` (for source checks), the mandatory modules `tasks`, `dms` and `mail`
and the module `office` (not mandatory: tenants activate it when an online office is set up). The
mandatory modules `text` and the colour schemes (`colors`) join them in a later release,
as published packages; the module sync then activates them in every tenant by itself
([tenants-and-modules.md](tenants-and-modules.md#mandatory-modules)). The build
takes the bundled modules from two places: published packages named with version and SHA-256 in
`deploy/modules.lock.json` (today `dms`, `mail` and `tasks`; fetched and checked by the build, a
wrong checksum or signature stops it) and the modules kept in `deploy/modules` until they have a
published package (today `office`). The lock file names the versions the image
bundles; see [deploy/modules/README.md](../../deploy/modules/README.md). Both
programs are in `/usr/local/bin`, on the `PATH` of the container, so `exec server i3cm-server …`
works; a setup that mounts the binaries elsewhere calls them by their full path.

```sh
docker compose -f deploy/compose.yaml up -d --build
docker compose -f deploy/compose.yaml exec server i3cm-server init-tenant ops --operator --admin <you>
docker compose -f deploy/compose.yaml exec server i3cm-server init-tenant acme
```

On a new instance, create the operator tenant first (`--operator`), then the tenants for business
data. The operator tenant is where you work as the operator: its first person holds `base:operator`
([tenants-and-modules.md](tenants-and-modules.md#the-operator-tenant)). There you also record the
hosts that run drones and approve the deployments modules ask for
([tenants-and-modules.md](tenants-and-modules.md#hosts-and-deployments)).

### Published images

Each release publishes two images, each for `linux/amd64` and `linux/arm64` in one index and
signed with cosign:

| Image | Content |
|---|---|
| `ghcr.io/i3cm-org/i3cm-kernel:<tag>` | the server and the command line (entry point `i3cm-server`, command `serve`), catalog, typecat, bundled modules; port 8480 |
| `ghcr.io/i3cm-org/i3cm-ui:<tag>` | the browser UI: nginx without root (uid 101) with the files of `ui/`, port 8080, the API passed to the kernel |

The tag is the release's tag (`v0.12.4`); there is no `latest`, and a published tag never
changes. Releases 0.12.1 to 0.12.3 published the kernel as `ghcr.io/i3cm-org/i3cm-base` (amd64
only). **0.12.4 is the last release under that name:** it publishes the same image (same digest,
signed) as `ghcr.io/i3cm-org/i3cm-base:v0.12.4` too; later releases only as `i3cm-kernel`. Change
`image:` lines and scripts to `i3cm-kernel` when you upgrade to 0.12.4.

Check an image with cosign v2 (v3 looks for the signature elsewhere) against `cosign.pub` from the
tagged state of the repository before running it:

```sh
cosign verify --key cosign.pub --insecure-ignore-tlog ghcr.io/i3cm-org/i3cm-kernel:v0.12.4
cosign verify --key cosign.pub --insecure-ignore-tlog ghcr.io/i3cm-org/i3cm-ui:v0.12.4
```

To run the published images instead of building, replace `build:` of the service `server` in
`deploy/compose.yaml` (and of `web` in `deploy/compose.ui.yaml`) by the `image:` line given in a
comment there. The labels of an image name its version, revision, source and license
(`org.opencontainers.image.*`), its role (`org.i3cm.role`: `kernel` or `ui`) and, on the kernel,
the features of `GET /v1/version` (`org.i3cm.kernel.features`, comma-separated).

### Running the kernel image

The server runs as user `i3cm` (uid 10001). Installed modules and contents are state: the compose files
keep the modules directory on the volume `modules` (`/var/lib/i3cm/modules`, with the precompile
cache) and the file store on the volume `data` (`/var/lib/i3cm/data`), so both survive a new
container. The image declares no volume (from 0.12.4 on): when you run it yourself, mount volumes
there that uid 10001 can write; the server refuses to start otherwise. A volume created earlier by root (or restored from a backup) gets the
right owner with `docker run --rm -v <volume>:/d debian chown -R 10001:10001 /d`. Nothing else is
written: the image runs with a read-only root file system, no capabilities and
`no-new-privileges`, with a tmpfs on `/tmp` for temporary files. The compose files run it that
way; by hand:

```sh
docker run --read-only --cap-drop=ALL --security-opt no-new-privileges --user 10001:10001 --tmpfs /tmp \
  -v modules:/var/lib/i3cm/modules -v data:/var/lib/i3cm/data \
  -e I3CM_DATABASE_URL=postgresql://… -p 8480:8480 ghcr.io/i3cm-org/i3cm-kernel:v0.12.4
# the same image as the command line, with the same mounts
docker run --rm --read-only … ghcr.io/i3cm-org/i3cm-kernel:v0.12.4 init-tenant acme
```

The image has a health check (`i3cm-server health`, which asks the
local `GET /health`); compose restarts the server unless it was stopped. `GET /health` needs no
token and answers 200 with the text `ok` while the server runs, also during the start's module
sync. `GET /health?format=json` gives counts for monitoring: `failed`, the tenants whose last sync
failed or left a module held, and while the start's sync runs `syncing` with the tenants done,
waiting and failed (`{"status": "ok", "failed": 0, "syncing": {"done": 3, "waiting": 9, "failed":
0}}`; [tenants-and-modules.md](tenants-and-modules.md#module-sync-and-several-containers)). It
names no tenant; through the UI image it is reachable from outside like `/health` itself.

Stopping: `serve` ends on SIGTERM (what `docker stop` and `podman stop` send) or SIGINT. It takes
no new connection, ends open event streams and long polls (of named filters, and the host
controller's `GET /v1/operator/hosts/me/events`) at once (clients reconnect, with `Last-Event-ID`,
to another container or after the restart), waits for the other open requests at most 5 seconds
and exits with code 0. Background work starts nothing new from the signal on: no scheduler pass
(module schedules and generators; a pass under way runs no further occurrence), no sweep, no step
of a search index rebuild, no further tenant of the module sync. A pass already under way gets
what is left of the same 5 seconds, then the process ends.

Work cut off this way is safe to repeat. An order (also a module sync of one module, a sweep step,
a rebuild batch) is one database transaction: its rows, its filter events, the notes and writes
of its hooks (`commit` and `transaction` hooks included) and its audit lines commit together or
not at all. The module sync records a tenant as done only at its end, so the next start (or
another container) syncs it again; a search index build goes on from its last batch. What follows
a commit outside the database is only the removal of staging copies of uploaded files; one left
behind is removed by the blob collector. A client whose request was cut off does not learn whether
its order committed: send orders with an idempotency key (`Idempotency-Key`) and repeat them with
the same key after the restart, or read the objects again before repeating.

### Running the UI image

The UI image serves the files of `ui/` and passes `/v1`, `/wopi`, `/health` and the
self-description to the kernel at `I3CM_KERNEL_URL` (default `http://server:8480`): scheme, host
and port only, no path and no trailing slash; the container refuses to start with any other form
and says why. It listens on `I3CM_LISTEN_PORT` (default 8080, 1024 or above) and writes only to
`/tmp`, so it runs with `--read-only --cap-drop=ALL --security-opt no-new-privileges --tmpfs /tmp`.
`I3CM_OFFICE_ORIGIN` names an online office for the content security policy
([office.md](office.md)), `I3CM_FRAME_ORIGINS` further origins pages may frame
([configuration.md](configuration.md)); the container refuses to start with a value that is not an
origin and says why. Requests to the kernel go over HTTP/1.1 and wait up to 90
seconds for an answer (the kernel's long polls wait up to 60); request bodies are passed on as they
arrive, up to 200 MiB (256 MiB for the online office), the kernel's own limits apply on top. nginx
looks up the kernel's address once at start: after the kernel container was recreated with a new
address, restart the UI container too (compose does that when both are recreated together).

```sh
docker run --read-only --cap-drop=ALL --security-opt no-new-privileges --tmpfs /tmp \
  -e I3CM_KERNEL_URL=http://kernel:8480 -p 8090:8080 ghcr.io/i3cm-org/i3cm-ui:v0.12.4
```

The database is PostgreSQL 14 or later (the compose file ships 17). On an older server the start
fails while the schema is set up: its triggers are written with `CREATE OR REPLACE TRIGGER`.

`init-tenant` prints a start token for the login `admin` that is valid for one day (with `--out <file>`
it goes into a new file with mode 0600 instead). A token issued
with it over the API (`POST /v1/tokens`) never outlives it; a lasting token comes from the command
line: `i3cm-server create-token <tenant> <login>` (see [tokens-backup-fuse.md](tokens-backup-fuse.md)). The server listens on port 8480.
TLS belongs to a reverse proxy in front of it.

People sign in through invitations, not tokens. The first administrator gets the first link from the
command line, `i3cm-server invite <tenant> <login> [--ttl <hours>] [--out <file>] [--json]`; set `I3CM_PUBLIC_URL` to the
address of the web interface (for example `https://erp.example.org`) so that links are complete. The
link is valid once; the browser that opens it keeps a device cookie with the `Secure` flag, so the web
interface must be reached over HTTPS. There are two exceptions. On a development instance on plain
HTTP, set `I3CM_DEV_HTTP=1`: cookies of development tenants then go without `Secure` (the server
warns at start; never on a production instance). On a single-user installation over local HTTP,
cookies of every tenant go without `Secure` ([below](#single-user-installation)). Redeeming is limited per source address. Behind a proxy, name the
proxy in `I3CM_TRUSTED_PROXIES` (addresses or CIDR ranges, for compose the network of the web
container, e.g. `172.16.0.0/12`): only from there does the server believe the `X-Real-IP` the bundled
nginx sets; otherwise every request counts for the proxy's own address.

`deploy/compose.ui.yaml` adds the browser UI: the UI image (nginx) delivers `ui/` at `/` and
passes everything under `/v1`, `/health`, `/guide/agents`, `/openapi.json` and `/skill.zip` to the server under the
same origin, `http://localhost:8090` by default (`I3CM_UI_PORT`). The server's own entry page `/` is
not reachable there (it is the UI). In this setup the server port 8480 is not published: call the API
from the host through the UI port, e.g.
`curl -H "Authorization: Bearer $TOKEN" http://localhost:8090/v1/me`. `deploy/compose.yaml` publishes
8480 directly.

Without Docker, build with `cargo build --release -p i3cm-server -p i3cm-cli` and the catalog with
`make catalog`, then run `i3cm-server serve` with the settings from [configuration.md](configuration.md).

## Single-user installation

A single-user installation is an ordinary instance reached only from its own machine; it differs
from a backend in configuration, not in kind, and checks module signatures like any other. With
`I3CM_PUBLIC_URL=http://localhost:8480` (or `http://127.0.0.1`, with or without port) people of every
tenant sign in over plain HTTP: the device cookie goes without `Secure` (feature `solo-http` in
`GET /v1/version`). `I3CM_ALLOW_DEVELOPMENT` and `I3CM_DEV_HTTP` are not needed for it.

* A sign-in by the cookie, and redeeming or looking up an invitation (whatever else the request carries), counts
  only when two things hold. First, the `Host` header is `localhost`, `127.0.0.1` or `[::1]` (with or
  without port). Second, the connection comes from an allowed peer:
  * with `I3CM_SOLO_PEERS` set: from those addresses or networks (comma separated; entries that
    do not parse allow nothing; `*` allows any peer, on purpose);
  * without it, outside a container: from loopback;
  * without it, inside a container (the server looks for `/.dockerenv` or `/run/.containerenv`):
    from nowhere. The server cannot tell this machine from others there, so it refuses and says
    so at start.

  Anything else answers `403 signin.not_local`. Other requests with a token do not depend on
  `Host`.
* **In a container, publish the port on loopback only** and name where its connections arrive
  from:

  ```sh
  docker run -p 127.0.0.1:8480:8480 -e I3CM_PUBLIC_URL=http://localhost:8480 \
    -e I3CM_SOLO_PEERS=172.16.0.0/12 … ghcr.io/i3cm-org/i3cm-kernel:<tag>
  ```

  With Docker's default port forwarding every connection through the published port arrives from
  the bridge gateway (`172.17.0.1` on the default bridge; a compose network has its own address in
  `172.16.0.0/12`). `I3CM_SOLO_PEERS` therefore narrows which networks may reach the server; it
  does not tell this machine from another one. The binding to `127.0.0.1` is the guard that counts.
* **A proxy in front** (the web container of `compose.ui.yaml`, a reverse proxy on the host) makes
  every connection come from the proxy, so the peer check sees only the proxy. Bind the proxy to
  `127.0.0.1` as well; the server cannot check anything behind it.
* The server does not bind to loopback itself: keep its port unreachable from the network
  (`i3cm-start` binds it to loopback). The server warns about this at start.
* The `Host` header is no security boundary. It keeps a browser from being led to the installation
  under another name; whoever reaches the port from the network sets it as they like, and if the
  port is open by mistake, sign-in and cookies cross the network unencrypted.

## Development instance

`cargo run -p i3cm-server -- dev` (or `make dev`) starts an embedded PostgreSQL in `.pgdata`, a tenant
`dev` and the API on `127.0.0.1:8480`, and prints an admin token. Not for production. It reads the
same switches as every command: it accepts unsigned packages only with both `I3CM_ALLOW_DEVELOPMENT`
and `I3CM_ALLOW_UNSIGNED_PACKAGES`.

## Upgrades

> **To 0.12.4: new image names, no volumes in the image, the UI as an image.**
>
> * **Names.** The kernel image is now `ghcr.io/i3cm-org/i3cm-kernel`, the UI image
>   `ghcr.io/i3cm-org/i3cm-ui`. If your compose files or scripts pull
>   `ghcr.io/i3cm-org/i3cm-base:v0.12.x`, change them to `i3cm-kernel`: 0.12.4 also publishes the
>   kernel as `ghcr.io/i3cm-org/i3cm-base:v0.12.4` (same digest, signed), the last release under
>   that name. Tags carry the `v` (`v0.12.4`); an example without it never existed as a tag.
> * **No volumes in the image.** The kernel image no longer declares
>   `VOLUME /var/lib/i3cm/modules /var/lib/i3cm/data`: a setup that relied on the anonymous
>   volumes Docker created for it (a `docker run` without `-v` for these paths) loses the modules
>   directory and the file store with the next container. Before the upgrade, find them with
>   `docker inspect <container> --format '{{json .Mounts}}'` and mount them by name
>   (`-v <volume name>:/var/lib/i3cm/modules`, the same for `data`). The compose files always
>   mounted named volumes; for volumes they are not affected.
> * **The UI is an image.** Up to 0.12.3 the `web` service of `compose.ui.yaml` was
>   `nginx:1.27-alpine` with `ui/` and `nginx.conf` mounted from the checkout, so a `git pull`
>   changed it at once. Now it is built from the checkout (or pulled as `i3cm-ui`): upgrade with
>   `docker compose -f deploy/compose.ui.yaml up -d --build` (with the offer files, if you use
>   an online office), otherwise the old UI keeps running against the new kernel. It listens on
>   port 8080 instead of 80: a proxy or port mapping that pointed at port 80 of the web container
>   points at 8080 (`I3CM_UI_PORT` of `compose.ui.yaml` already does). `docker run` users set
>   `I3CM_KERNEL_URL` instead of editing `nginx.conf`.
> * **Both containers run read-only.** The compose files now run `server` and `web` with a
>   read-only root file system, no capabilities and a tmpfs on `/tmp`; `web` runs as uid 101.
>   Check your own overrides: a server override that writes outside `/tmp` and the two volumes
>   fails; a `web` override that mounts its own template with `listen 80` or files into
>   `/etc/nginx/conf.d` no longer works (the image reads only the templates in
>   `/etc/nginx/templates`, written to `/tmp/nginx` at start, and listens above 1024).
> * **`GET /health` is unchanged** (200, the text `ok`); counts for monitoring come with
>   `?format=json`.
> * **Mandatory modules.** The module sync activates modules that become mandatory, with the
>   modules they require, in every tenant at the start, without a command of your own. Tenants in
>   which one stayed held show in `GET /v1/operator/modules/sync` and in the `failed` count of
>   `GET /health?format=json`.

> **To 0.12.4: unsigned packages need a second switch.** `I3CM_ALLOW_DEVELOPMENT` alone no longer
> admits packages without a trusted signature. On a development instance that runs unsigned (or
> foreign-signed) modules or workers, set `I3CM_ALLOW_UNSIGNED_PACKAGES=true` next to it before the
> upgrade: otherwise, from the first start of 0.12.4, those modules stay out (`module.untrusted` in
> `GET /v1/modules`, their browser files not served), those workers do not load (`loadError` in
> `GET /v1/workers`), and new unsigned packages are refused. Setting `I3CM_ALLOW_UNSIGNED_PACKAGES`
> without `I3CM_ALLOW_DEVELOPMENT` stops the start. The precompile caches take new file names and a
> key of their own: every module and worker compiles once more at the first start.

> **0.11.0 → 0.11.1 is not a rolling upgrade.** Stop every container of 0.11.0 before the first
> container of 0.11.1 starts. 0.11.1 decides through sync records which container's module state
> applies to a tenant
> ([tenants-and-modules.md](tenants-and-modules.md#module-sync-and-several-containers)). A 0.11.0
> container neither reads nor writes these records: whenever it starts, it sets every tenant's
> module profiles and rights to its own module versions, and the 0.11.1 containers do not notice
> and do not repair it. Mixed operation can therefore leave tenants with the rights of the other
> version. From 0.11.1 on, rolling deploys between versions work as described there.

**Module packages and several containers.** All containers of an instance should share one
modules volume. The database records every package ever installed per module
(`module_install_history`, besides the latest in `module_install`): a container whose own modules
volume keeps an earlier installed package (blue/green deployments, a volume restored apart from the
database) still loads it, provided its signature verifies under the trust it has now; a package
never installed on the instance, or one whose key is no longer trusted, stays out
(`module.untrusted`). Rolling a module back means installing the old package again
(`module install <package>`); it then is the latest again. Since the version comes from the
package's `module.json`, an old package whose file name names another version is refused
(`install.version_mismatch`): rename the file to the version its `module.json` declares.
`GET /v1/modules` reports the version and checksum of the package the container actually loaded
and, when another package is the latest installed one, that one under `latest`: a container on an
earlier version shows up there.

Because of this history, anyone who can write the modules volume can bring back any earlier
installed version whose signing key is still trusted (the package and its signature are all it
takes). Keep the modules volume writable by the server's user only. To withdraw one version, remove
its key from the trusted keys, or delete its row from the history (the module's other versions stay
accepted):

```sql
-- the checksum is that of the package file (sha256sum example-1.0.0.tar.gz)
DELETE FROM module_install_history WHERE name = 'example' AND sha256 = '<sha256 of the package>';
```

Either way, a container that is running keeps the withdrawn version until it restarts: the check
runs at the start. Deleting a row does not withdraw the latest version: it stays accepted through
`module_install`. Install another version first, then delete the row of the one to withdraw.

**Modules with lifecycle hooks need a semantic version.** A module that declares `activate` or
`upgrade` hooks must give `module.version` as `MAJOR.MINOR.PATCH` (optionally `-pre-release` and
`+build`): the kernel runs `upgrade` only for a higher version, compared by semantic versioning,
and typecat refuses such a module without one (`typecat.lifecycle_version`). Check this before
upgrading a module that gains such hooks.

**Order of an upgrade from 0.11.0.** Read the 0.11.1 entries of the list below and the upgrade
notes in [CHANGELOG.md](../../CHANGELOG.md) first, and take a backup
([tokens-backup-fuse.md](tokens-backup-fuse.md#backups)). Steps 1, 3 and 4 concern only an instance
with an office offer; their details are in [office.md](office.md#upgrading-from-0110).

Every `docker compose` command of the upgrade (`down`, `run`, `exec`, `up`) takes the project name
(`-p <project>`, if you started with one) and the `-f` and `--env-file` options of the running
instance. Compose finds the containers, the networks, the volumes and the built image by the
project name; under another name, or without the files, `down` stops nothing or fails, and `run` builds or
uses another image than the one of the instance.

1. Office offer: note the office image that runs. 0.11.0 took `latest` unless you had set a tag;
   0.11.1 pins a version, which may be older than the one you run.
2. Stop all containers, the office included: `docker compose … down` with the command line you
   started with. **Never add `-v`:** it deletes the volumes with the database, the modules and
   the files. `down` also removes the office network of 0.11.0, which 0.11.1 cannot use (it has no
   fixed subnet, and Compose refuses to start the office proxy on it).
3. Office offer: run `offers enable <name>` of 0.11.1 with the same URLs and directory
   ([office.md](office.md#running-offers-enable)); in a one-shot container, with the project name
   and the files of the instance, after building or pulling the new image. It writes the overlay,
   the proxy configuration and `offers/office.env` again and creates `offers/office.local.env` and
   `offers/office.local.yaml`. An instance that uses an office run elsewhere runs
   `offers external <office origin> --public-url <instance URL>` again instead, with the same
   URLs: it writes `offers/office/external.yaml` and `offers/office.env` again and creates the
   two `.local` files. The new overlay also gives the server the office origin
   (`I3CM_OFFICE_ORIGIN`). Step 1 does not apply to it (it has no office image and no office
   network); step 4 applies only if you had changed the generated files; step 5 applies with
   `external` as `<name>`.
4. Office offer: move your own changes into the two `.local` files; if the office you noted in
   step 1 is newer than the pin, set its version there as `I3CM_OFFICE_TAG`.
5. Start 0.11.1; with an office offer, with all four files on the Compose command line
   (`-f offers/office/<name>.yaml -f offers/office.local.yaml --env-file offers/office.env
   --env-file offers/office.local.env`). The schema migrates itself.
6. Wait until the tenants answer: they answer `503 tenant.syncing` until their module sync ran;
   `GET /v1/operator/modules/sync` shows `backgroundDone: true` when the pass is over.
7. Restart once more if the log says `restart needed` for modules whose packages were fetched
   from the registry (see "Module packages after an upgrade from 0.11.0" below).
8. Compare `GET /v1/version` with what you meant to deploy; with an office offer, run the
   [checks](office.md#checks).

A main container serves one version (from 0.11.1 on, several main containers of different versions
can share a database within one major version; not 0.11.0 together with 0.11.1, see the note
above). The schema migrates itself on start; only the schema statements the database has not
applied yet run, so a start against a current schema runs no DDL. Containers starting at once
apply new statements one after the other. A container stops with `database.schema_busy` (and is
started again by its orchestrator) when a due statement does not get its table lock within 5
seconds in three tries (about 18 seconds per statement), or when it waits longer than 60 seconds
for the schema lock of another container. That container may hold it for minutes during an upgrade
with a long data migration or index build on a large database: restart the stopped container
afterwards, or start the containers one after another for such upgrades
([tenants-and-modules.md](tenants-and-modules.md#installing-modules)). Installed modules are in
force after the next start.

The bundled modules come with the image. At start the server copies them into the modules
directory when they are missing there, or when the copy there came from an older image (all files
of the module are compared). A version the operator installed over them, or a copy that did not
come from an image, is kept (the log says so: `bundled modules: …`), unless the image brings a
higher version of the module (from 0.12.2 on): then the image's copy replaces all files of the
module, and the log warns with both versions (for instance `bundled modules: dms: replaced version
0.4.3 installed by the operator with the image's version 0.5.0`). Versions are compared by semantic
versioning, a pre-release below its release (`0.3.1` < `0.4.0-pre.2` < `0.4.0`); when the
installed module or the image's names no version, the installed one is kept. A lower version
cannot be kept against the image: to stay on an older version of a bundled module, stay on the
older image. Copies that came from an image always follow the image, also an older one.

A module can name the smallest kernel version it runs on (`minKernel`, from 0.12.2 on; with a
pre-release such as `0.13.0-alpha.2` from 0.13.0-alpha.2 on, ordered as SemVer) and the kernel
features it needs (`kernelFeatures`, from 0.13.0-alpha.2 on: names from `features` in
`GET /v1/version`). An older kernel, or one that lacks a feature, refuses to install it
(`module.kernel_too_old`, `module.kernel_feature_missing`) and, if its files are in the modules
directory anyway, leaves it out at the start (with every module that requires it) and starts with
the others; the log names it, and `GET /v1/modules` lists it with `"loaded": false` and the error.
The same holds for a module part this kernel can parse but not read (`module.bad_part`), for
instance one written for a later kernel; a damaged file (cut short, not JSON) still stops the
start with its name. Kernels before 0.12.2 do not know `minKernel` and would load such a module. A
module that is mandatory in development tenants only (`"mandatory": "development"`) is refused by
them on install with a parse error of `module.json` ("expected a boolean"), because they read
`mandatory` as true or false only, and they do not start with its files in the modules directory.
**Before going back to a kernel before 0.12.2**, remove every module with
`"mandatory": "development"` from the modules directory, also one the image copied there
(`<name>.json`, `<name>.wasm`, `ui/<name>.html`, `ui/<name>/`, `src/<name>/` and
`.bundled/<name>.sha256`).

**Module code that does not fit the kernel** (from 0.13.0-alpha.2 on). Before upgrading the
kernel, run `module check` of the new image on the kept packages (`i3cm-server module check
<modules dir>/.packages/<module>.tar.gz ...` in the new image, leaving out modules the new image
bundles, see [Checking an instance](#checking-an-instance)): it reports code the new kernel cannot load as
`module.code_mismatch`, before the start does. Every installation of a module with operations
(`i3cm-server module install`, from a registry, and `POST /v1/operator/modules/install`) compiles
the package's code and links it against the kernel's interfaces before it writes anything, as
the start does. A component that imports an interface this kernel does not offer, or offers with
another type (built against a WIT version the kernel does not keep), is refused with
`module.code_mismatch`, naming the module and the import (for instance
`i3cm:module/host@0.13.0`); code that does not compile is refused with `module.code_invalid`.
Nothing changes then: the installed version, its files and its kept package stay, and the
running server goes on with them. Code that does not fit and is in the modules directory anyway
(installed by an earlier kernel, or the kernel was replaced under it) no longer stops the start:
the module is left out with every module that requires it, the log says `module not loaded`, and
`GET /v1/modules` lists it with `"loaded": false` and `loadError` `module.code_mismatch` (its hint
names the import). Tenants that activated it start; its types, pages, operations and hooks are
off there, its data and activations stay. To recover, install a version of the module built for
this kernel (or go back to a kernel that fits the code) and restart the server: as with every
installation, the new version is in force after the next start. A module marked `mandatory`, and
the module `base`, whose code does not fit still stop the start, with a message naming the
module, `module.code_mismatch` and the import. The start compiles each module's code once for
this check; the runtime takes that code (from the precompile cache, or handed over in memory when
the cache is off) instead of compiling it again.

Checks that became stricter (a module that passed before may be refused on install or at start):

- **0.11:** a tab with an empty name, or two columns of a tab with the same label, is refused
  (`aspect.bad_tab`); so is a `groupTabs` level that is not a record (`aspect.bad_group_tabs`). A group
  node the caller cannot read any object of, or one that does not exist, now answers
  `404 aspect.no_group` for its details and tabs (from 0.11.1 on: on every route that takes the
  node, also `path`, `entry`, `index` and `children`).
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
- **0.11.1:** the module sync runs in the background after the server began serving. A tenant
  whose sync has not run for the running catalog answers `503 tenant.syncing` with
  `Retry-After: 5` until it has; the browser UI, the Rust client, the command line and the drones
  repeat on their own, the online offices do not. Among several containers the live one started
  last decides which module state a tenant has. A module whose sync fails is held
  (`module.upgrade_pending`, 409) while the tenant opens. All of it, with the settings, the status
  call and the forced sync: [tenants-and-modules.md](tenants-and-modules.md#module-sync-and-several-containers).
  Mixing with containers older than 0.11.1 is not supported (the note at the top of this section).
- **0.11.1:** rolling deploys: `upgrade` hooks run only for a higher module version. A container
  that still runs an older version finds the newer version recorded, runs no hook, keeps the
  record and logs a warning; the module stays usable.
- **0.11.2:** moving a room needs `remove` on rooms in the old parent and `place` in the new one,
  and tying a room to an object over a reference that rights paths run over needs `remove` on
  rooms in that room; write on rooms is no longer enough. Module carriers that write rooms get
  `place` and `remove` on rooms in the same room (not stored, not shown in the profiles), and
  `base:admin` has them everywhere. People whose profiles only wrote rooms lose these moves
  ([CHANGELOG.md](../../CHANGELOG.md)).
- **0.12:** an object lies in one or more rooms (placements). Existing data is migrated once, at
  the first start: each room lies under its old parent, a room whose parents do not reach the root
  (no parent, or a cycle) is hung under the root, objects lie in their old room, and parts follow
  their whole. Take a backup first, and follow
  [Upgrading to 0.12 with `upgrade-012`](#upgrading-to-012-with-upgrade-012).
- **0.12:** rights carry no conditions and no minus rights. A module whose profiles have a `when`
  condition (also a `_room` path) or a right with the sign `-` no longer loads
  (`module.conditions_unsupported`, listed in `GET /v1/modules` with `loadError`); such rights
  give nothing after the upgrade. The server still starts: installed packages with such rights,
  active or not, are left out with that error. Install a version of the module without them. The bundled
  profiles `tasks:assignee` and `dms:sourceReader` are gone; assign a profile at a room instead.
- **0.12:** a module's carrier no longer gets `place` and `remove` on rooms from write on rooms.
  Its profile names them. A module that moves rooms as its
  carrier and does not name them answers `rights.denied` until it is updated.
- **0.12:** ending the parent link of a room no longer takes it out of the tree: the room stays
  where it is. `room.has_parent` is gone: linking a new parent, or `move` on the room, moves it.
- **0.12.4:** tokens and invitations become objects (`base:Token`, `base:Invitation`) with their
  ids and the hashes of their secrets (never the secrets); the index of hashes `token_hash` is
  derived from them and rebuilt at every start (`i3cm-server repair token-hash` rebuilds it on
  demand). The times of last use move to `token_use`, the attempts after an agent invitation was
  used to `invitation_attempt`. Take a backup first. Existing tokens, devices and invitations keep
  working.
  - **No rolling update, no way back without the dump.** Stop every older server before starting
    the new one. An older server does not see the moved tokens: nobody signs in through it, and
    tokens it issues land in its own table. Going back means restoring the dump taken before.
  - The tables `token` and `invitation` are renamed `token_moved` and `invitation_moved` once
    every tenant is moved; `upgrade-012 --finish` drops them (do not drop them by hand: it first
    takes their rows out of the blob counters; see
    [Upgrading to 0.12 with `upgrade-012`](#upgrading-to-012-with-upgrade-012)).
    A tenant from a version before park rooms is moved after its first module sync; until then
    its tokens and invitations are not accepted.
  - A tenant whose move fails keeps its rows and logs "tokens and invitations of the tenant could
    not be moved"; nobody of that tenant signs in until a later start or module sync moves them.
    A row that cannot become an object (no account, or an object has its id) is logged and kept
    in the table `credentials_unmoved`; it lets nobody in. Issue that account a new token.
- **0.12.5:** generators become objects (`base:Generator`), their templates too
  (`base:GeneratorTemplate`), each with its id; the latest run of a generator, with what it
  created, and its open notice move into it. A template's content becomes the object it was taken
  from; where that object changed or went since the template was made, the content the template
  was given is kept for it as an object of the kernel (`base:TemplateContent`, logged), so no run
  takes other content than before. The time zone, development mode and search configurations of a
  tenant become its `base:TenantSettings`; the columns of `tenant` stay, derived from it and
  rebuilt at every start (development mode is never switched off by that). Take a backup first.
  - **No rolling update, no way back without the dump.** Stop every older server before starting
    the new one: an older server neither sees nor runs the moved generators. Going back means
    restoring the dump taken before.
  - The rows of the tables `generator`, `generator_template`, `generator_run` and
    `generator_notice` stay where they are; once every tenant is moved, the tables are renamed
    `generator_moved`, `generator_template_moved`, `generator_run_moved` and
    `generator_notice_moved`, with all their rows (if such a name is taken already, the table is
    renamed `<name>_moved_<YYYYMMDDHHMMSS>` instead). `upgrade-012 --finish` drops them, the ones
    with a time stamp too; you may also drop them yourself. Dropping `generator_run_moved` drops
    the runs from before 0.12.5 for good (only the latest run of each generator is in the objects). The unused table `schedule_run` is
    no longer created; you may drop it. A tenant from a version before park rooms is moved after its
    first module sync; until then its generators do not run, and the tables keep their names.
  - A tenant whose move fails keeps its rows and logs "generators of the tenant could not be
    moved"; they do not run until a later start or module sync moves them, and until then the
    tables keep their names. A row that cannot be moved (no id or identity, an object has its id, a
    template whose generator was not moved) is logged and copied to `generators_unmoved`
    (`tenant_id`, `kind`: `generator` or `template`, `reason`, `row`: the whole row as JSON, `at`);
    the row itself stays in its table. Such rows are not tried again: recreate the generator
    through the routes from `row`.
  - Each successful run is a version of its generator, and versions are never trimmed: measured at
    about 2.4 KB with indexes and the run's transaction, about 3.5 MB a day per generator that runs
    every minute. Only module schedules can run that often; tenant and user generators run at most
    hourly (about 58 KB a day each). Occurrences of a module that is missing or inactive are
    versions too.
- **0.12.3:** the first start adds:
  - a flag to tenants (the operator tenant), to invitations (claims), and to tokens (made in a
    browser session; the token an operator session was opened with; provisional);
  - the tables of hosts and the bridge (`host_state`, `host_generation`, `host_renewal`,
    `bridge_token`) and the types `base:Host` and `base:Deployment`;
  - the tables of the catalog and installs (`registry_source`, `install_request`), the types
    `base:RegistryEntry` and `base:Install`, and the profile `base:installer` (assigned to no one).

  An instance has no operator tenant until you create one with `init-tenant <name> --operator`;
  nothing else changes for existing tenants. Once it exists, **do not run older servers beside the
  new ones**: they issue tokens without the mark that keeps tokens made in a browser away from the
  operator routes. Modules that bring drone forms request their deployments at activation, and at
  the first start for modules already active, each with a new drone account
  (`drone:<module>:<form>`), also where a tenant made a drone account for the module by hand;
  without an operator tenant they request nothing until one exists and the server starts again.
  `I3CM_BRIDGE_TOKENS_PER_DAY` is optional. Tenants see an empty catalog
  (`nothing_offered`) until a controller writes one and you offer entries, or set
  `I3CM_REGISTRY_OFFER_DEFAULT=all`. Nothing answers differently for existing tenants; existing
  installs and `i3cm-server module install` are unchanged.

  What answers differently:
  - a tenant token at `GET /v1/operator/ui/pages` answers 404 `rights.denied` instead of 401, and
    the route exists without `I3CM_OPERATOR_TOKEN` (for people holding `base:operator`);
  - a redeem secret that is not an invitation (`inv_…`) answers 409 `claim.invalid` instead of 401
    `invitation.unknown`;
  - deleting a drone account or purging a tenant with an approved or running deployment, and a new
    token for such a drone, is 409 `deployment.active`;
  - `POST /v1/tokens` for a host's controller account by anyone else is 404 `grant.reserved`, and
    deleting that account is 409 `host.active`;
  - the answer of a module activation may carry `warnings`;
  - stricter: a package whose `module.json` or `drones.json` carries a `drones` section that does
    not fit, or where the two differ, is refused at install, and a module part with such a section
    is left out at load (`module.drones_invalid`).
- **0.12.2:** the module sync records the modules, profiles and the rooms and carriers modules
  brought as objects (`base:Module`, `base:Profile`, `base:Registered`). The first sync of each
  tenant after the upgrade writes them (the catalog changed, so every tenant is synced at the
  start); later syncs write nothing unless a package changed. This adds a version to every module
  room and carrier account (the attached `base:Registered`) and creates the records in the park
  room of `base`; the sync result lists `<module>: module records written` per module. A key
  already used by another object is skipped with the warning
  `<module>: <key> is registered on another object`. A
  [forced sync](tenants-and-modules.md#status-and-a-forced-sync) of one tenant writes what is
  missing there.
- **0.12.1:** assignments become objects (`base:Assignment`). The first start converts the
  assignments of every tenant once and records that it did. Take a backup first, and keep it.
  - **No rolling update.** Stop every server of the database before the first 0.12.1 server
    starts. An older server that still runs writes its assignments where 0.12.1 no longer reads
    them: they give no rights, and the conversion does not run again.
  - **No way back without the backup.** An older version reads the assignments as they were
    before the conversion, including those ended since, which would give their rights again.
    Going back means restoring the database from the backup taken before the upgrade.
  - A tenant without a root room has nowhere to put its assignments: they are not converted and
    give no rights. The start logs a warning naming each such tenant
    (`tenant without a root room`).
  - The limit of sixty looks a minute into a park room (`park.rate`) is counted by each server
    process: with several containers an account gets up to sixty looks a minute from each.
- **0.11.3:** with an office offer, run `offers enable <offer>` again after the upgrade (an office
  run elsewhere: `offers external`): the overlays are new and `offers/office.env` gains
  `I3CM_OFFICE_OFFER`; `i3cm-server offers check` reports `FAIL` until then. An `image:` line in
  `offers/office.local.yaml` still wins over the new `I3CM_OFFICE_IMAGE`; the check reports it as
  `warn`. Start ONLYOFFICE with `up -d --wait` ([office.md](office.md#upgrading-to-0113)).
- **0.13.0-beta.6:** a module that declares `@partOf` on a list of references no longer loads
  (`reference.part_of_list`): an object is a part of at most one whole. The server starts with the
  other modules: the log says `module not loaded`, and `GET /v1/modules` lists the module with
  `"loaded": false` and `loadError` `reference.part_of_list` (see below); installing such a package
  is refused. A mandatory module of the image, or the base, with such a reference stops the start.
  Before upgrading, run the module's types through `typecat` of the new version: it refuses such a
  reference with the same id. The module's data stays as it is; objects that are parts of more than
  one whole are counted at every start (the warning `objects that are parts of more than one
  whole`, described further down).
- **0.13.0-beta.7:** the version of a module package now comes from its `module.json`. A package
  whose `module.json` declares no version is refused (`install.no_version`), and so is a file named
  `<module>-<version>.tar.gz` for another version than its `module.json` declares
  (`install.version_mismatch`): rename the file to the version its `module.json` declares, or pack
  it again. A registry entry that names another version or another module than its package is
  refused as well (`install.version_mismatch`, `install.name_mismatch`); its publisher packs it
  again. Run `i3cm-server module check` on the packages you keep before upgrading; it reports both.
  An installed module recorded as `0.0.0` is corrected by installing the same package again. An
  `upgrade` hook that gives a room its kind now fails where that room itself is protected
  (`room.protected`), and the module stays held in the tenant (`module.upgrade_pending`) until a
  later sync runs the hook through: lift the protection and [sync the tenant
  again](tenants-and-modules.md#status-and-a-forced-sync), or install a version of the module whose
  hook passes over protected rooms; see
  [modules.md](../developer/modules.md#hooks-under-a-protection) for hooks that pass over protected
  rooms.

Modules that may not load do not stop the start. The server leaves out the module's catalog part,
and every module that requires it, logs `module not loaded` with the reason, and lists the module in
`GET /v1/modules` with `"loaded": false` and `loadError` (`error_id`, `hint`); the other modules load
and work. The module's activations and data stay; they are in force again once it loads. This
includes a module part that fails the kernel's catalog check together with the base and the other
modules (for example `path.ambiguous` for the end of a link hook): its `loadError` carries the
check's error id, and its hint the details. Such a package is refused when installed; this covers
parts already in the modules directory. A mandatory module of the image, or the base, failing the
catalog check still stops the start.

**Module packages are kept and checked at every start.** The installer keeps the package and its
signature beside the module (`<modules dir>/.packages/<module>.tar.gz` and `.sig`). At every start the
server checks each installed module against the trusted keys it has then and against the files in
use: a package signed by a key that was removed from `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE`,
an unsigned package, or files that differ from the kept package (`<module>.json`, `<module>.wasm`)
keep the module out (`module.untrusted`, the hint names both switches); an instance that allows
unsigned packages (`I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES`) loads it, listed
with `"trusted": false`. Give the key back and restart, and it loads again. The kept package
must also be one recorded at installation on this instance (`module_install_history`): an earlier
installed package still loads (see [Upgrades](#upgrades)), a package never installed here keeps the
module out even when it is validly signed. The mandatory modules of the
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
or when it lacks the package, its entry names no signature, or it does not answer, the module stays out with a hint to install it
again; the service and the other modules run. To avoid the second start, install the modules again
with the 0.11.1 tools before the upgrade, or put each package and its signature at
`<modules dir>/.packages/<module>.tar.gz` (`.sig`) before starting 0.11.1. A module placed by hand in
the modules directory, without an installation, is never fetched. A package is also fetched when its
signature is missing; package and signature are written under temporary names and placed together.
Development instances do not fetch: they load such modules marked untrusted; install them again to
have them trusted. `I3CM_REGISTRY_TOKEN` is sent only to the registry's own host and to the hosts
listed in `I3CM_REGISTRY_TOKEN_HOSTS` (comma separated, for example the host serving release assets),
never to another host a registry entry points to, and only over `https://`: a plain `http://` URL
(registry, package, signature, or the target of a redirect) that would receive it is refused with
`registry.insecure`, unless its host is loopback (`localhost`, `127.0.0.1`, `::1`). Redirects
(at most 10) are followed one by one, and each one gets the token only when its own host is one of
these. Fetches honour `HTTPS_PROXY` and `HTTP_PROXY` as usual (the token reaches an `https://` host
through the proxy's tunnel, encrypted); loopback hosts are always reached directly.

The server refuses to start when the catalog names a module with operations whose code is not in
the modules directory (`module code missing … <module>.wasm`); it never runs such a module without
its code. This happens when a modules volume is mounted that lacks a mandatory module (for example a
fresh volume next to an image without bundled code, or a volume restored without its `.wasm` files).
Install the missing package first in a one-shot container on the same volumes, then start the
server (the image's entrypoint is the server program, so `run` takes its arguments only; `exec`
in a running container takes the program name as well). Pass the same `-p <project>` (if you
started with one) and the same `-f` files as for the instance: otherwise Compose mounts other
volumes and builds or uses another image:

```sh
docker compose -f deploy/compose.yaml run --rm server module install <package>
```

Workers (components drones run, `docs/developer/workers.md`) are installed like modules, into
`<modules dir>/workers/`, and are in force after the next start:

```sh
docker compose -f deploy/compose.yaml run --rm server worker install <name>-<version>.tar.gz
```

The signature (`<package>.sig`) is checked against the same trusted keys as for modules; an unsigned
package is accepted only on a development instance that also allows unsigned packages
(`I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES`). The server checks the
signature again at every start, against the trusted keys it has then: remove a key from
`I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE` and restart, and the workers it signed no longer load
(on an instance that allows unsigned packages they load marked `trusted: false`, and drones get
`I3cm-Signature-Trusted: false`). A worker that does not load is listed with its reason in
`GET /v1/workers` (`loadError`); the server starts anyway. The worker that runs in the preview and
the manifest that is listed are the ones in the signed package: changed copies next to it keep the
worker off. A key given with `worker install --trusted <key>` counts for the install only; the
server checks at every start with its own keys, so on a production instance such an install is
refused unless the key is also in `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE` (a development
instance installs it with a warning and loads it marked untrusted). A key file that is set but
cannot be read stops the start (and every install) with an error instead of running with fewer keys.

Workers compute on threads of their own, at most `I3CM_WORKER_SLOTS` (default 4) at the same time
in a container, previews and module code together. A preview that finds no free slot within 30
seconds answers `503 worker.busy`; the caller tries again a few seconds later. A slot stays taken
until its worker has really ended, also when the client gave up. Raise the number only with the
memory for it: each running worker may use up to 256 MiB.

The server compiles each worker once and keeps the native code on the modules volume
(`<modules dir>/workers/.cache`, directory 0700, files 0600), so later starts load it in
milliseconds. Each file is signed (HMAC) with a secret of the instance that lives in the database
(table `instance_secret`), and a file that fails the check, is a link, or could be written by
another user is removed and compiled again. This has two consequences for operators: every
database dump contains that secret (see [tokens-backup-fuse.md](tokens-backup-fuse.md#backups)),
and the directory must belong to the server's user and be writable by nobody else, or the cache is
not used at all (logged; every start compiles). The server cleans up itself: files of a package
that is no longer trusted go at the start, files no worker of the container uses after an hour
unchanged, files of other wasmtime versions (containers of two kernel versions sharing the volume)
after 30 days. `I3CM_WORKER_CACHE=off` (or `I3CM_WASM_CACHE=off`) runs without the cache. Details:
[workers.md](../developer/workers.md).

Module code is compiled once in the same way and kept in `<modules dir>/.cache`, one file per code
(its SHA-256), wasmtime version and kernel version: another kernel version or new module code
compiles again,
the log line `module loaded` says `precompiled=true` when the file was used. The same secret signs
the files, so several containers of the same user on one modules volume and one database share
them; files are
written to a temporary file and renamed. A damaged or foreign file is removed and compiled again,
never a reason not to start. Each cache directory holds at most `I3CM_WASM_CACHE_MAX_MB` (default
2048) MiB of files in all, files in use and files of other versions included; above it, the oldest
files unchanged for an hour go at the start, and files in use stay even above the bound (logged).
`I3CM_WASM_CACHE=off` runs module code and workers without the caches and cleans up nothing there.

Upgrading from a version that kept contents in the database (before the file store): add the `data`
volume, start the new version (it reads old contents from the database), then move them once with
`docker compose -f deploy/compose.yaml exec server i3cm-server migrate-blobs` (prints `{"moved": n}`;
safe to repeat and to run while the server serves). Run it only when every container serving the
database runs this version or later: an older container reads contents only from the database. Several
containers of one instance share one data volume.

Upgrading to 0.12: the first start of 0.12 migrates the database (placements, blob counters,
assignments, tokens and invitations as objects, the module sync of every tenant). Writes to the
counted tables wait meanwhile. The database must be PostgreSQL 14 or later. Content files written
before 0.12 stay where they were (the shared `blobs/` of the data directory) and are still read
from there; the collector and `purge-object` do not remove them. Two things the start does not do:
number transactions an earlier version wrote without a number, and complete the history index
for old versions. Run `upgrade-012` for these, in the order below.

### Upgrading to 0.12 with `upgrade-012`

`i3cm-server upgrade-012` says what the start would do or has done, completes what it leaves out,
and at the end removes what one release kept. Run it with the same settings as the server
(`I3CM_DATABASE_URL`, `I3CM_CATALOG`, `I3CM_MODULES_DIR`, `I3CM_DATA_DIR`, the trust settings), for
example `docker compose -f deploy/compose.yaml run --rm server i3cm-server upgrade-012`. It prints
JSON on stdout and a short summary on stderr.

**The order for the real instance:**

1. With the 0.12 image, run `upgrade-012` (read-only) against the running 0.11 instance. Install a
   package without conditions for every module listed in `modules.notLoaded` that is active in a
   tenant, and read `dropped` (below).
2. Take a backup: database, data directory and modules volume together
   ([tokens-backup-fuse.md](tokens-backup-fuse.md#backups)).
3. Stop every server of the instance. `servingInstances` in the check counts the servers that are
   still live.
4. Start 0.12 once, or run `upgrade-012 --apply` directly: `--apply` makes the start migration
   itself. Running `--apply` before the servers serve again is better: numbering later moves the
   numbers of every transaction written since.
5. Run `upgrade-012` again. Settle what needs attention, then run `--accept-dropped <tenant>`
   for each tenant with dropped profiles (servers still stopped).
6. Take a new full backup: `--apply` moved transaction numbers, so a backup taken before is no
   base for later changes, and backup readers start over. Then start the servers.
7. Only when you are satisfied with 0.12 and hold a backup you can restore, stop the servers again
   and run `upgrade-012 --finish`. A 0.12 server works without it; nothing forces it before the
   next release.

**What the runs do:**

* **`upgrade-012`** (or `--check`) only reads. It uses one read-only transaction on a connection
  of its own, makes no schema change and writes no file. It can run against a running instance;
  the numbers are then one snapshot and can change while servers write. It loads the modules as a
  serving instance would and reports:
  * `startPending`: what the start still has to do (`schema`, the one-time data migrations, and
    `generator-tables` when every tenant's generators are moved but the former generator tables
    are not renamed yet);
  * `modules.notLoaded`: modules left out (a package with a condition, `module.conditions_unsupported`,
    an untrusted signature, …) and the tenants they are active in (activated, or brought in by a
    sync, as mandatory modules are);
  * `servingInstances` and `heartbeats`: see *Servers* below;
  * per tenant (`tenants[]`):
    * `state`: `done`, `pending` or `attention`;
    * `outstanding`: `start`, `sync`, `seq`, `object_change`, and `token.waiting`,
      `invitation.waiting` and `generator.waiting` for rows waiting to be moved into objects, with
      their number per table in `waitingMove` (for generators: `generator` and
      `generator_template`). A tenant's generators wait until the start or, for a tenant without
      the park room of `base` yet, its module sync moves them;
    * `attention`: `module.not_loaded:<m>`, `module.held:<m>`, `dropped:<profile>`;
    * the number of objects and transactions;
    * `withoutSeq`: transactions without a number. `seqShifted`: how many transactions that have a
      number get another one when `--apply` numbers the old ones first;
    * `objectChangeMissing`: missing rows of the history index for versions written before 0.12;
    * `unmoved`: rows that could not be moved, per table (`credentials_unmoved`,
      `generators_unmoved`);
    * `partsWidened`: parts whose whole's rights now reach them, from the next sync and as the last
      sync reported them;
    * `frozenSkipped`: writes of `upgrade` hooks to frozen objects that were left out, as the last
      sync reported them;
    * `requiresUnmet`: per type with `@requires` or `@requiresAll`, objects that carry it without what it requires
      (older than the requirement and not reached by the module's upgrade, frozen ones among
      them), as the last sync reported them;
    * `dropped` (below), and the `seconds` the check took for the tenant;
  * `partsWidened` for the whole catalog;
  * `oldTables`: tables kept for one release, with their rows. `token_moved`,
    `invitation_moved`, `generator_moved`, `generator_template_moved`, `generator_run_moved` and
    `generator_notice_moved` (and generator tables renamed with a time stamp,
    `generator_moved_<YYYYMMDDHHMMSS>` and the like) keep the former rows for looking single rows
    up; nothing reads them to go back;
  * `unmoved` per table;
  * `blobs`: files of the shared layout, blobs without a file of their tenant (`linkable` from a
    shared file of the right size, `missing` otherwise), contents still in the database;
  * `ready`, with `notReady` naming what is missing: the start has run, every tenant is `done`,
    no table of unmoved rows holds a row, no blob is `missing`, no server is live.
    `finish.possible` is `ready` and a data directory, with `finish.blockers`.
* **`--apply`** makes the start migration and then, per tenant:
  * numbers the transactions written before the kernel counted them. Those come first, ordered by
    commit time where PostgreSQL kept it (`track_commit_timestamp`), otherwise by id (the order
    they were opened in). The transactions that had a number keep their order, but their numbers
    move by that many (`seqShifted`, `seqOrder` in `applied`);
  * adds the missing rows of the history index;
  * runs the module sync where the tenant is not synced for the installed modules, with the module
    code, so `upgrade` hooks run.

  After the tenants it moves the generators the start left (the same code as at the start, for
  every tenant whatever `--tenant` says) and renames the former generator tables once no tenant
  waits; `generatorMove` in the JSON says whether that failed. A tenant whose generators could not
  be moved stays `pending` with `generator.waiting`, and its reason is in the log.

  Each step runs in transactions of its own and finds what an earlier run wrote, so a run that was
  cut off is simply started again. One line per tenant on stderr names what it did and how long it
  took; `applySeconds` and `secondsPerMillionObjects` in the JSON give the time of the whole run.
  A step that fails in one tenant is reported with it (`applied.error`, or `failed` of the sync),
  and the run goes on with the next tenant. Refused before anything is written while a module
  active in a tenant is not loaded (`upgrade.modules_not_ready`). `--allow-not-loaded` goes on;
  the module's profiles then give nothing, and the tenant stays in `attention` until the module
  loads. `--tenant <name>` limits the check and `--apply` to one tenant.
* **`dropped`** lists per tenant the assigned profiles that give other rights than before 0.12:
  * `reason`: `condition` or `minus` (a right with a condition or a minus sign: the profile gives
    nothing until its module's new package is synced, then its rights without the condition),
    `block_removed` (the new package has the profile without a block it had), or
    `module_not_loaded` (it gives nothing);
  * `assignments`: the live assignments that reach it;
  * `blocks`: it blocked something, so other profiles give more without it;
  * `afterSync`: what the next sync does: `acts_without_condition`, `replaced` when a sync did so
    already, or `gives_nothing`;
  * `needsAcceptance`: it blocked something, or its assignments act or will act without the
    condition;
  * `accepted`: the consent is recorded.

  Only entries with `needsAcceptance` that are not `accepted` put the tenant in `attention`. The
  server still serves the tenant. End or replace the assignments as needed (the module's
  `upgrade` hook may build new ones from the data), then accept with
  **`--accept-dropped <tenant>`** (repeatable). It accepts every entry of the tenant that needs
  acceptance, prints each on stderr, and records who and when, also in the audit trail. Like
  `--apply`, it opens the store (the start migration runs) and needs every server stopped.
  `--accept-dropped` does not clear `module.not_loaded:<m>` or `module.held:<m>`: these go only
  when the module loads (install a version that loads), or when it is deactivated or removed in
  the tenant.
* **`--finish` cannot be undone.** Only a backup taken before brings back what it removes; take
  one you can restore first. It needs every server stopped and the data directory
  (`upgrade.no_data_dir`, exit code 2, without it). It runs `--apply`, and it is refused while the
  instance is not `ready` (`upgrade.not_finished`) or while a module is held or not loaded in a
  tenant (`upgrade.module_unresolved`, naming the module). Then it:
  * moves contents still held in the database to files. An existing file with other bytes is
    written again from the database first;
  * gives every blob a tenant names the file of its tenant (a link to the shared file), and
    checks each by its SHA-256 and size and makes the link durable;
  * only when every blob has its checked file, and no server came up meanwhile: removes the files
    of the shared layout and drops `token_moved`, `invitation_moved`, `generator_moved`,
    `generator_template_moved`, `generator_run_moved`, `generator_notice_moved` (by these exact
    names), the generator tables renamed with a time stamp (only names of exactly the form
    `generator_moved_`, `generator_template_moved_`, `generator_run_moved_` or
    `generator_notice_moved_` followed by 14 digits), the former `assignment` and the empty
    `credentials_unmoved` and `generators_unmoved`. Other tables are never dropped.

  A blob without a file, or with other bytes, stops it after the check: nothing is removed, no
  table is dropped, `finished.blobs.missing` and `damaged` name them, and the run ends with exit
  code 7. Restore the file from the backup and run again. `--finish --tenant` is a usage error.

**Servers.** The writing runs (`--apply`, `--accept-dropped`, `--finish`) hold a lock for the whole
run: a server does not start meanwhile (`upgrade.running`), and neither does a second run. They are
refused while a server is live (`upgrade.server_running`). A server counts as live while its
heartbeat is younger than the `I3CM_INSTANCE_ALIVE` that server runs with; a server that ended
without shutting down counts that long. A database of 0.11.0 records no heartbeats
(`heartbeats: false`, `servingInstances: null`): its servers cannot be seen. Stop every server
yourself and give `--servers-stopped` (otherwise `upgrade.servers_unknown`).

**Exit codes.** The check exits 0 also when the instance is not ready: read `ready`. Refusals exit
6 (`upgrade.server_running`, `upgrade.servers_unknown`, `upgrade.running`,
`upgrade.modules_not_ready`, `upgrade.not_finished`, `upgrade.module_unresolved`). A writing run
that did not do everything exits 7 after printing its report, with `incomplete` naming what is
missing: a step failed in a tenant, a blob had no file or other bytes, or a shared file could not
be removed. See [tenants-and-modules.md](tenants-and-modules.md#commands-for-scripts-and-controllers).

**A trial run on a copy.** All three settings must point at the copy: `I3CM_DATABASE_URL`, the
data directory and the modules directory. Otherwise `--apply` migrates the real database, the
bundled modules land in the real modules volume, and `--finish` deletes the shared files of the
real data directory. With the compose files (the volumes are named after the compose project,
here `i3cm`):

```sh
c="docker compose -f deploy/compose.yaml"
$c exec db createdb -U postgres i3cm_copy
$c exec -T db pg_dump -U postgres i3cm | $c exec -T db psql -q -U postgres i3cm_copy
for v in data modules; do
  docker volume create i3cm_copy_$v
  docker run --rm -v i3cm_$v:/from:ro -v i3cm_copy_$v:/to alpine cp -a /from/. /to/
done
$c run --rm --no-deps -e I3CM_DATABASE_URL=postgresql://postgres:i3cm@db:5432/i3cm_copy \
  -v i3cm_copy_data:/var/lib/i3cm/data -v i3cm_copy_modules:/var/lib/i3cm/modules \
  server i3cm-server upgrade-012 --apply
```

Then run the check, `--accept-dropped` and `--finish` the same way. Do not start a serving
instance on the copy: it would send mail, run drones and fetch from the registry like the real
one. Right after the dump, `servingInstances` may count the real servers' heartbeats until they
are older than their liveness. The copy shows what the real upgrade does and how long it takes.

**Measured rate.** On a stock of one million objects in one tenant, each object in a transaction
of its own from an earlier version, with none numbered and none in the history index, `--apply`
took 12.3 s: numbering 3.8 s, history index 8.5 s. The check took 3.9 s. It was measured on a
shared build machine with a local PostgreSQL 19. Not included: the start migration (the stock was already
migrated), the module sync (it depends on the modules' hooks), and the file work of `--finish`
(one link and one SHA-256 per blob). The test `the_rate_per_million_objects_is_measured`
repeats it with `I3CM_UPGRADE_RATE_OBJECTS=1000000`. The trial run on a copy gives the figure
that counts for an instance.

A warning `two or more live configurations of one type in a tenant` at the start (with the tenant
and the type, logged at every start until it is resolved): the tenant holds two configurations of
a module from before the server kept one per tenant. Delete all but one of them; the next start
makes the index, and from then on the server refuses a second one (`config.exists`). Until then a
second configuration can be created in every tenant for that type.

A warning `objects that are parts of more than one whole` at the start (with the tenant, the
number in `objects` and in `examples` the ids of at most five of them, the lowest ids, so the
same ones until they are fixed; logged at every start while any is left): these objects are linked to
two or more wholes over `@partOf` references, from before the server kept an object to one whole,
or from a module update that made an existing reference a part reference (objects that already
hang at a whole over another part reference and are linked over this one). They stay as they
are, and leaving them is valid: writes to them pass, and so do orders that only end links to
their wholes. An order that links one of them to a whole (a further one, one it already has, or
with `replace`) is refused (`object.second_whole`) while the object ends it with more than one
whole. To clear the warning, end the links to all but one whole: `GET /v1/objects/{id}/ends/{end}`
lists the objects at an end of an object (for a part, `{end}` is the name of a `@partOf` reference
of its types, as the module's catalog names it; call it once per part reference; see the
[API reference](../developer/api.md#parts)), and an order
`{"op": "unlink", "id": "<object>", "end": "<end>", "target": "<whole>"}` ends one such link. Both
are API calls of an account that may read the object and end the link, not operator commands.
Fix the five named, restart, and the next start names the next five. The count runs in the
background when `serve` (or `dev`) starts and does not hold up the start; when several instances
start on one database at once, one of them counts. After 60 seconds it gives up with the warning
`objects with more than one whole were not counted: the count gave up`; when it fails otherwise
the warning is `objects with more than one whole could not be counted` (with the error). Either
way nothing else is affected, and the next start counts again.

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
  idempotent answers with it, and its personal room with everything that ever lay there (its
  settings of every module, with their versions). Refused: the root room, module rooms and the
  personal room of a person on its own (it goes with the account), a room that still holds
  objects (`purge.room_in_use`), the carrier accounts of modules (`purge.carrier_in_use`), and an
  object an open explicit transaction has written (`purge.in_transaction`, with `id` and
  `transaction`; repeat once it has ended or was aborted). With the operator surface:
  `POST /v1/operator/purge/object {"tenant", "id", "confirm"}`. A purge is a numbered transaction of
  the tenant (`function` `purge`) that its entry in `purge_log` names.
* `i3cm-server gc-blobs [--tenant <name>] [--files]` (or `POST /v1/operator/gc-blobs`) first
  removes expired pickup tickets, upload sessions and autosave buffers past their time (the
  server does the same every minute), then per tenant the blobs no row names any more (no content
  version, office buffer or valid ticket) for longer than `I3CM_BLOB_GC_GRACE`. Every
  blob carries a counter the database keeps; before removing one the collector counts the rows
  again, and when they disagree it corrects the counter, removes nothing and logs
  `blob.refs_mismatch`. It leaves a tenant after `I3CM_BLOB_GC_BUDGET` and goes on with the next
  (`unfinishedTenants` in the answer counts the tenants cut off; a run over many tenants can take
  that many times the budget)
  and runs once per instance at a time (a second run answers `{"skipped": true}`; a run that is
  cut off, by a shutdown or a dropped request, frees the instance at once). Stray files are files
  in a tenant's blob directory that have no row and are older than the grace period, left for
  example by an order that was rolled back (`strayFiles` in the answer). The operator endpoint and
  the daily run remove them, always for all tenants; the command line does so with `--files` and
  can be limited to one tenant with `--tenant`. A serving instance runs the
  collector daily at `I3CM_BLOB_GC_AT`; a run that failed is tried again a minute later.
  Without a file store (contents still in the database table `blob`), bytes are removed only when
  no tenant names them any more.
* `i3cm-server upload-key` prints the public key upload tokens are checked with (hex, Ed25519).
  Its private part lives in the database (as the other secrets of the instance); every container
  of the instance signs and checks with the same key.

After an upgrade, compare `GET /v1/version` with the version and revision you meant to deploy; the start
log ends with a line `ready` that names address, version and revision.

### Redacting an object

`i3cm-server redact --tenant <name> --file <redaction.json> --who <name> [--freeze-structure]`
replaces values of one object in every version, in place, and freezes it; the format and the rules
are in [api.md](../developer/api.md#redaction). People holding `base:operator`, or the operator
secret, do the same with `POST /v1/operator/tenants/{id}/redact`. A replacement content comes as
a pickup ticket of the tenant: someone with an upload token of the tenant uploads the replacement
and hands over the ticket. `"deleteBlob": true` removes the replaced files at once where nothing
else names them; it needs `--data-dir` (or `I3CM_DATA_DIR`).

* **A redacted object can never be purged afterwards**, nor can a whole it is a part of, nor what
  it points to through data ends: every redacted object is frozen. It can still be deleted as a
  whole; a part only with its whole. If the object must go entirely, purge it with `purge-object`
  instead of redacting it.
* An account, group, room or other type marked `@noFreeze` is frozen by a redaction only with
  `--freeze-structure`: afterwards it can never change again (an account can no longer be
  deactivated through its attributes). Without the flag nothing is written.
* Name derived texts (renderings, OCR) in `texts` too: replacing an attribute or the content leaves
  them as they were.
* The log (`purge_log`) records who, when, the reason and the replacements, never an old value;
  the hash of a replacement content is the one hash it holds. It keeps the reason for good: do not
  write the removed value or the person's name into it.
* Backups taken before the redaction (database dump and file copies) keep the old values and
  files; restoring one undoes the redaction together with its log entry. Keep the redaction file
  and the answer outside the instance, and redact again after such a restore. The directory of a
  backup reader keeps the lines and files it fetched before the redaction until you remove them
  there; the redaction reaches it as a `redacted` line, which a restore applies.
* Not reached: old row versions in the database until vacuum (run `VACUUM` on the changed tables;
  WAL archives and replicas follow their own retention), the server's log output, earlier audit
  lines, other objects holding the same value or file (`blobShared: true` names that case), what
  modules and drones stored, and copies outside the instance. Without `deleteBlob` the old files
  stay until the collector's grace period (`I3CM_BLOB_GC_GRACE`) has passed.

## Repairs

* `i3cm-server repair room-end --tenant <name> --object <id> --end <end> (--room <id> | --clear)
  --who <name> --reason <text>` sets or clears a room end of a module's placement rule or
  assurance that the module cannot fix itself; see
  [tenants and modules](tenants-and-modules.md#placement-rules-of-a-module).
* `i3cm-server repair token-hash [--tenant <name>]` rebuilds the index of token and invitation
  hashes from the objects (the server does this at every start as well) and prints what it added,
  removed and could not add (`conflicts`: a hash another tenant holds, as after restoring a tenant
  under another id beside the original).

## Checking an instance

* `GET /health` — liveness (also `i3cm-server health`, exit code 0 when healthy; `?format=json` for sync counts); `GET /v1/version` — version, source revision (also `i3cm-server --version`) and `features`, what this kernel offers (among them `agent-invitations`, `agent-panes`, `cli-out`, `host-objects`, `install-objects`, `module-agents`, `operator-tenant`, `solo-http`, `ui-pages`).
* `GET /v1/metrics` — requests served by this process (useful to measure clients such as FUSE), and
  the placements written by placement rules and by parts following their wholes since the start
  (`placementMovements`).
* `i3cm-server catalog check [catalog.json]` — checks a catalog with the server's checker, no database.
* `i3cm-server module check <package>...` — checks module packages as this kernel loads them at
  its start: the image's catalog and bundled modules, the packages' parts, the model and the
  modules' code. Needs no database. Run it with the image of a new release before an upgrade, on
  the packages of the modules you installed (`.packages/<module>.tar.gz` in the modules directory),
  leaving out modules the new image bundles:
  `docker run --rm --network none -v <modules volume>:/m:ro ghcr.io/i3cm-org/i3cm-kernel:v<new> module check /m/.packages/<module>.tar.gz ...`.
  See [modules.md](../developer/modules.md#checking-a-package-as-the-kernel-loads-it).

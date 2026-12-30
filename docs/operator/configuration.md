# Configuration

## Limits

The limits of the API (part and file size of uploads, expiry, bytes not yet attached, idempotency, time of module
code) are listed with value, reason and error in [the API reference](../developer/api.md#limits).
Changeable by the operator:

| Limit | Default | Variable |
|---|---|---|
| a pickup ticket not yet attached expires | 24 hours | `I3CM_TICKET_TTL` (seconds) |
| an upload token is accepted after it was issued | 1 hour | `I3CM_UPLOAD_TOKEN_MAX_AGE` (seconds) |
| uploads one token runs at the same time: running requests, completing a session included (counted per process), plus its open sessions for a single file or a new session | 8 | `I3CM_UPLOADS_PER_TOKEN` |
| contents one backup reader downloads at the same time, and `changes` answers it reads at the same time, each counted on its own (per process); a value that is no whole number above 0 stops the start | 8 | `I3CM_BACKUP_DOWNLOADS` |
| bytes uploaded but not attached, per account / per tenant | 8 GiB / 64 GiB | `I3CM_STAGED_BYTES_PER_ACCOUNT`, `I3CM_STAGED_BYTES_PER_TENANT` (bytes) |
| content no row names any more stays before the collector removes it | 1 hour | `I3CM_BLOB_GC_GRACE` (seconds) |
| time the collector spends per tenant in a run (the rest of that tenant waits for the next run; the run goes on with the next tenant) | 60 seconds | `I3CM_BLOB_GC_BUDGET` (seconds) |
| daily run of the collector in a serving instance, stray files included (local time of the server) | 03:30 | `I3CM_BLOB_GC_AT` (`HH:MM`; empty turns it off) |
| tenant and user generators per tenant (`DEFAULT_TENANT_LIMIT`) | 500 | `I3CM_GENERATORS_PER_TENANT` |
| a container trusts a tenant it saw open (`OPEN_TTL`) | 5 seconds | — (a row changed by another container is seen within this time) |
| module syncs at a time per container | (`--pool` − 3) / 3, at least 1 (9 with the default pool); a larger setting is lowered to what the pool allows | `I3CM_SYNC_PARALLEL` (older name `I3CM_MODULE_SYNC_SLOTS`) |
| a module sync waits for the tenant's sync lock | 30 seconds | `I3CM_MODULE_SYNC_LOCK_TIMEOUT` (seconds; then `module_sync.lock_timeout`: the sync is tried again, not counted as a failure) |
| heartbeat of a serving instance | 10 seconds | `I3CM_INSTANCE_HEARTBEAT` (seconds) |
| a serving instance counts as live after its last heartbeat | 60 seconds | `I3CM_INSTANCE_ALIVE` (seconds; keep it several heartbeats long) |
| a stopped instance still supersedes tenants after it stopped counting as live | 300 seconds | `I3CM_INSTANCE_GRACE` (seconds) |
| precompiled module code (`<modules dir>/.cache`) and workers (`<modules dir>/workers/.cache`) kept on the modules volume (HMAC with the instance's secret) | on | `I3CM_WASM_CACHE=off` turns both off, `I3CM_WORKER_CACHE=off` only the workers' |
| precompiled files a cache directory holds in all (above it the oldest files unchanged for an hour go; files in use stay) | 2048 MiB per directory | `I3CM_WASM_CACHE_MAX_MB` |
| workers running at the same time (previews and module code), each on a thread of its own | 4 | `I3CM_WORKER_SLOTS` |
| a tool call that walks the tree (`find`, `grep -r`, `tree`) | 20,000 entries, 30 s (then `tools.too_large`) | — |
| request body behind the bundled nginx | 200 MiB (`client_max_body_size`) | `deploy/ui/nginx.conf`; uploads send parts of at most 64 MiB |

## Full-text search

The search (`GET /v1/search`) needs the PostgreSQL extension `btree_gin`, part of the contrib
modules that come with every regular PostgreSQL package and the `postgres` images. The server
creates it at the start; when that fails (a database user without the right to create extensions)
it logs a warning and the route answers `503 search.unavailable`: run
`CREATE EXTENSION btree_gin;` as a superuser and restart the server.

**Dictionary for compound words.** The configuration `german_compound` splits German compound
words (`Rechnung` finds `Eingangsrechnung`). It needs a Hunspell dictionary in the `tsearch_data`
directory of the PostgreSQL server (not of the i3cm server): the files `de_de.dict` and
`de_de.affix`, in UTF-8. On Debian and Ubuntu with the PostgreSQL packages:

```sh
apt-get install hunspell-de-de    # the dictionary (igerman98, GPL-2 or GPL-3 at your choice)
pg_updatedicts                    # converts it and links de_de.dict/.affix into tsearch_data
```

For the `postgres` image, `deploy/postgres/Dockerfile` does this; `deploy/compose.yaml` builds it.
Then restart the i3cm server: at its start it creates the configuration when the files are there.
Without them it logs a warning and uses `german` instead: searches work, compound words are found
only as a whole, and every answer carries the warning `config.fallback`. Installing the dictionary
later and restarting rebuilds the index of every tenant that uses `german_compound`.

**Index and rebuilds.** Writes are indexed in their order's transaction. The index is rebuilt in
batches of 500 objects in the background (every container takes part; a stopped rebuild goes on
where it stopped):

* at the first start with full-text search, for every existing tenant (until it is done, answers
  carry `"complete": false` and the progress);
* when a tenant's configurations change, or the dictionary comes or goes;
* after a module is activated, upgraded or synced, for its types.

While a rebuild other than the first is open, answers carry `"rebuilding": true`. A batch that
fails (logged with the error) is rolled back and its rebuild waits, 5 seconds after the first
failure, twice as long after each further one, at most 10 minutes; the other rebuilds go on
meanwhile. The table `search_state` shows `failures` and `last_error` per open rebuild.

`i3cm-server reindex-search [--tenant NAME] [--type ns:Type,...] [--restart]` queues a rebuild
and runs it to the end in the foreground, then prints the size of the index and the open rebuilds
whose last batch failed (`failed`).

**Unknown configurations.** A name in `I3CM_SEARCH_CONFIGS` that PostgreSQL does not know is
logged at the start and left out (`simple` stands in when no name is left; an empty list counts as
unset); answers carry the warning `config.unknown`. Writes never fail because of it. A tenant's own
list is checked when it is set.

## Server (`i3cm-server`)

The server has no configuration file. Every value comes from a command line option or, where named,
from an environment variable; the option wins over the variable, and a value missing from both takes
the default. The image sets the variables marked "image".

| Option | Variable | Default | Meaning |
|---|---|---|---|
| `--db` | `I3CM_DATABASE_URL` | — (required, or the file below) | PostgreSQL URL (version 14 or later) |
| `--db-file` | `I3CM_DATABASE_URL_FILE` | — | file holding the PostgreSQL URL (its first line that is not empty), for example a secret mounted into the container, so the password is not in the container's environment; setting both this and `I3CM_DATABASE_URL` stops every command that needs the database (exit code 5), and an error never shows the URL |
| `--catalog` | `I3CM_CATALOG` | `catalog.json` at the root of the source tree the server was built from; image: `/etc/i3cm/catalog.json` | catalog of the kernel, built by `typecat` |
| `--data-dir` | `I3CM_DATA_DIR` | — (required to serve); image: `/var/lib/i3cm/data` (a volume) | file store: contents per tenant addressed by SHA-256 (`blobs/<tenant>/`) and the staging area of upload sessions (`staging/`); must be writable, else the server does not start |
| — | `I3CM_TICKET_TTL` | `86400` | seconds a pickup ticket stays valid unattached; with the other upload and collector variables above it must be a positive whole number: anything else (a non-number, zero, a negative number) stops the start (`config.bad_value`) |
| — | `I3CM_GENERATORS_PER_TENANT` | `500` | tenant and user generators a tenant may have (module generators not counted); a non-number keeps the default |
| `--modules-dir` | `I3CM_MODULES_DIR` | none (module code, hooks and schedules off); image: `/var/lib/i3cm/modules` (a volume) | installed modules: `<module>.json`, `<module>.wasm`, `ui/`, `src/`; must be writable, else the server does not start |
| — | `I3CM_BUNDLED_MODULES` | image: `/opt/i3cm/bundled-modules` | modules shipped with the image; copied into the modules directory at start (see [README.md](README.md#upgrades)) |
| `serve --listen` | `I3CM_LISTEN` | `0.0.0.0:8480` | address of the API |
| `serve --pool` | — | `32` | database connections |
| `module install --registry` | `I3CM_REGISTRY` | — | registry (URL or file of `registry.json`) |
| `module install --trusted` | `I3CM_TRUSTED_KEYS` | — | further trusted ed25519 public keys (hex), comma-separated; added to the built-in key of i3cm-org |
| — | `I3CM_TRUSTED_KEYS_FILE` | — | file with further trusted keys, one hex key per line, `#` comments; a line `<key> <prefix>` binds the key to module and worker packages whose name is the prefix or continues it after a separator (`acme` covers `acme`, `acme-x`, `acme.x`, never `acmeevil`; a prefix may itself end in `-`, `_`, `.` or `:`; letters, digits and those separators, case counts), and a package of another name signed only by it counts as not trusted (an instance that allows unsigned packages, `I3CM_ALLOW_UNSIGNED_PACKAGES`, accepts it with a warning). A file of comments only is valid. A malformed line, or a file that does not end with a newline (it may be in the middle of being written), stops the command and the server start; while the server runs, an installation through the operator surface answers 500 `operator.trust_unreadable` and the server log names the line. Replace the file by writing a complete copy beside it and renaming it over the old one. The file is read at every check (each `module install`, each installation through the operator surface, and module parts and workers at each start), so a changed file holds for the next installation without a restart; modules and workers already loaded keep running until the next start, also when their key was removed |
| — | `I3CM_REGISTRY_TOKEN` | — | bearer token for private release assets when fetching packages; sent to the registry's host and to `I3CM_REGISTRY_TOKEN_HOSTS` only, and only over `https://`; a plain `http://` URL that would receive it is refused (`registry.insecure`), loopback hosts aside |
| — | `I3CM_REGISTRY_OFFER_DEFAULT` | `none` | `all`: new entries of the catalog in the operator tenant are offered to every tenant at once; `none` or any other value: a person with `base:operator` offers each one (the single-user installation sets `all`, and its controller sets the restart window to `"always"`) |
| — | `I3CM_REGISTRY_TOKEN_HOSTS` | — | further hosts (comma separated) that receive `I3CM_REGISTRY_TOKEN`, e.g. the host of release assets |
| — | `I3CM_OPERATOR_TOKEN` | — (the secret's surface off) | secret of the operator surface over HTTP, at least 32 characters; a shorter one, or one without a modules directory, stops the start with a message. Unset, people holding `base:operator` still reach the routes for them ([tenants-and-modules.md](tenants-and-modules.md#the-operator-surface-over-http)) |
| — | `I3CM_BRIDGE_TOKENS_PER_DAY` | `6` | acknowledged drone tokens the bridge issues per deployment in 24 hours (`bridge.cap`); a whole number of at least 1, anything else counts as unset ([tenants-and-modules.md](tenants-and-modules.md#hosts-and-deployments)) |
| — | `I3CM_ALLOW_DEVELOPMENT` | off | `true`, `1` or `yes` (any case): development tenants may be created, and existing tenants switched to development mode for good (`set-development`); `false`, `0`, `no`, empty or unset: off; any other value stops every command. Since 0.12.4 it no longer admits unsigned packages by itself, see `I3CM_ALLOW_UNSIGNED_PACKAGES` |
| — | `I3CM_ALLOW_UNSIGNED_PACKAGES` | off | values as for `I3CM_ALLOW_DEVELOPMENT`; only together with it: module packages (command line and operator routes), worker packages and catalog entries of the source `dev` without a trusted signature are installed and loaded, with a warning (modules and workers marked untrusted). Set without `I3CM_ALLOW_DEVELOPMENT`, it stops the start and every command with a message |
| — | `I3CM_PUBLIC_URL` | unset | address of the web interface (`https://erp.example.org`); invitation links start with it, and the online office signs its calls with it (required with `I3CM_WOPI_DISCOVERY`, in both proof modes: without it the server does not start). `http://localhost` or `http://127.0.0.1` (with or without port) makes a single-user installation over local HTTP (`solo-http`, see [README.md](README.md#single-user-installation)) |
| — | `I3CM_SOLO_PEERS` | unset | only with a local `I3CM_PUBLIC_URL`: addresses or CIDR ranges a sign-in by the device cookie may come from, comma separated (`signin.not_local` otherwise; entries that do not parse allow nothing; `*`: any peer). Unset: loopback outside a container, nothing inside one (see [README.md](README.md#single-user-installation)) |
| — | `I3CM_WOPI_DISCOVERY` | unset (online office off) | discovery URL of the online office (`https://office.example.com/hosting/discovery`); the server reads the office's proof keys and pages from it at start (retrying from 5 s up to every 5 minutes until it answers), then every 5 minutes, taking it over only when it changed (another office behind the same URL after switching offers, new keys), and early after a failed proof (new keys; at most once a minute). A call refused for its proof more than a minute after the last read waits for that read (at most 12 seconds) and its proof is checked once more with what the read found, so new keys need no restart of the server; within that minute the call is refused at once; no redirects, at most 1 MiB, no document type declarations. With it, `I3CM_PUBLIC_URL` is required |
| — | `I3CM_OFFICE_ORIGIN` (read by the server) | the discovery URL's origin | the office origin the browser uses (`https://office.example.com`): the server keeps only the discovery's pages (actions) on this origin, the one the content security policy allows; actions on any other origin are left out, and a discovery without one counts as failed (read again). Needed when the discovery is read elsewhere: the offers read it on the proxy's unpublished port `web:9981` and set this to the office URL. Origins compare by scheme, host and port (case and the default port do not count); an IPv6 host must be in brackets (`http://[2001:db8::1]:9980`) and is compared exactly, a bare IPv6 address is refused; a URL with user information or an invalid port (not 1–65535) gives no origin |
| — | `I3CM_OFFICE_ORIGIN` (read by the UI image, the web proxy of `compose.ui.yaml`, not by the server) | empty | the same origin for the web proxy (`https://office.example.com`): added to `frame-src` and `form-action` of the page's content security policy, so the office page may be framed and receive the session form. One origin: `http://` or `https://`, a host (a name of ASCII letters, digits, `-` and `.`, no `_` and no trailing dot, or an IPv6 address in brackets), an optional port and at most a trailing `/`; no wildcard. Anything else, such as a path, `$` or `\`, stops the container's start with a message naming the variable (`docker logs`). `i3cm-server offers` sets it |
| — | `I3CM_FRAME_ORIGINS` (read by the UI image) | empty | further origins pages of the UI may frame, separated by spaces (`https://apps.example.org https://*.example.net`; quote the value on a command line): added to `frame-src` only, after `I3CM_OFFICE_ORIGIN` (an origin written the same way in both appears once); they do not receive forms. Each entry follows the rule of `I3CM_OFFICE_ORIGIN` and may also put `*.` before the name or use the port `:*` (`https://*` alone, allowing every host, is refused; a wildcard allows every host under that name, so list single origins where you can); an entry that does not stops the container's start with a message naming the variable. The server does not read it |
| — | `I3CM_KERNEL_URL` (read by the UI image) | `http://server:8480` | the kernel the UI image passes `/v1`, `/wopi`, `/health`, the self-description and `/modules/` to: `http://` or `https://`, host and port, no path and no trailing slash (`http://kernel:8480`); the container refuses to start with anything else and says why |
| — | `I3CM_LISTEN_PORT` (read by the UI image) | `8080` | the port the UI image listens on, 1024 to 65535 (nginx runs without root); the container refuses to start with anything else |
| — | `I3CM_WOPI_PROOF` | `enforce` | `enforce`: WOPI calls without a valid proof of the office are refused; `log`: in development tenants a bad proof is only logged (other tenants: as `enforce`) |
| — | `I3CM_TRUSTED_PROXIES` | unset | addresses or CIDR ranges of proxies whose `X-Real-IP` names the client (redeem limit per address); unset: the peer address counts |
| — | `I3CM_DEV_HTTP` | off | `true`, `1` or `yes`: plain-HTTP development instance, device cookies of development tenants go without `Secure` (warning at start); never on a production instance; other values as for `I3CM_ALLOW_DEVELOPMENT` |
| — | `I3CM_NODE` | `node` | Node for source checks |
| — | `I3CM_TYPECAT` | image: `/opt/i3cm/typecat/typecat.mjs` | `typecat` for source checks |
| — | `I3CM_TYPES_DIR` | image: `/opt/i3cm/types` | type sources of the kernel for source checks |
| — | `I3CM_TIMEZONE` | UTC | zone of `today()` for tenants without a `timeZone` of their own and of the clock time `TIME()` in display texts: an IANA name (`Europe/Berlin`, with summer time) or a fixed offset `±HH:MM` (`+01:00`, no summer time). Anything else (`+1`, a misspelt name, names only PostgreSQL knows such as `posix/…`) stops the start (`config.bad_value`) |
| — | `I3CM_SYNC_PARALLEL` | (`--pool` − 3) / 3, at least 1 | module syncs of tenants at the same time in this container; a larger value is lowered to what the pool allows; a value that is not a whole number of at least 1 stops the start (`config.bad_value`), an empty one counts as not set (see [tenants-and-modules.md](tenants-and-modules.md#module-sync-and-several-containers)) |
| — | `I3CM_MODULE_SYNC_SLOTS` | — | older name of `I3CM_SYNC_PARALLEL`, read only when that is not set |
| — | `I3CM_MODULE_SYNC_LOCK_TIMEOUT` | `30` | seconds a module sync waits for the tenant's sync lock |
| — | `I3CM_INSTANCE_HEARTBEAT` | `10` | seconds between the heartbeats of a serving container |
| — | `I3CM_INSTANCE_ALIVE` | `60` | seconds after its last heartbeat a container counts as live; keep it several heartbeats long |
| — | `I3CM_INSTANCE_GRACE` | `300` | seconds a container that stopped counting as live still decides for the tenants it synced |
| — | `I3CM_WORKER_SLOTS` | `4` | workers computing at the same time in this container (previews and module code together); a value that is no number above 0 keeps the default |
| — | `I3CM_WORKER_CACHE` | on | `off`: precompiled workers are neither read from nor written to the modules volume (every start compiles) |
| — | `I3CM_WASM_CACHE` | on | `off`: neither module code nor workers are read from or written to the precompile caches on the modules volume, nor cleaned up there (every start compiles) |
| — | `I3CM_WASM_CACHE_MAX_MB` | 2048 | bound of each precompile cache directory in MiB, all files counted (files in use and of other versions included; whole number, at least 1; other values are logged and the default used). Above it the oldest files unchanged for an hour that no component of the container uses go at the start; files in use stay even above it |
| — | `I3CM_MODULE_CALL_LOG_MS` | `1000` | each call of module code (operation, lifecycle hook, hook, view provider, call from other module code; schedules and generators count as operations) writes one log line `module call` with `module`, `version`, `kind`, `op`, `phase` and `on` (a hook's phase and event), `tenant`, `duration_ms` and `outcome` (`ok`, the error id the code returned, or `invalid_id` when it is no id of letters, digits, `_ . : -` up to 100 characters; `trap`, `timeout`, or `error` when the code did not start or a host call failed), never arguments or answers: at `info` when it took at least this many milliseconds, otherwise at `debug`. `0` writes every call at `info`. A whole number of 0 or more; empty counts as not set, anything else stops the start (`config.bad_value`). A nested call has its own line, and its time counts in its caller's as well |
| — | `I3CM_SEARCH_CONFIGS` | `simple,german_compound` | text search configurations of tenants that have not set their own (`PUT /v1/tenant/search-configs`), comma separated; names PostgreSQL does not know are left out with a warning; see [Full-text search](#full-text-search) |
| — | `RUST_LOG` | `info` | log filter; logs go to stderr |

Settings are never dropped silently: a value the server cannot use stops the start with a message that
says what to change. The exceptions are named in the table ("keeps the default"), and the sync and
instance settings (`I3CM_SYNC_PARALLEL`, `I3CM_MODULE_SYNC_LOCK_TIMEOUT`, `I3CM_INSTANCE_HEARTBEAT`,
`I3CM_INSTANCE_ALIVE`, `I3CM_INSTANCE_GRACE`): a value that is not a number takes the default.

Build only: `I3CM_REV` (`docker build --build-arg I3CM_REV=$(git rev-parse --short=12 HEAD)`) stamps the
source revision into the binaries.

## Agent program (`i3cm`)

The program has a fixed rank of sources: the environment first, then the files written by `i3cm-init`
in `$XDG_CONFIG_HOME/i3cm/` (default `~/.config/i3cm/`). When a higher source covers a lower one, the
program says so on stderr. `i3cm config` prints every value with its source; the token itself is never
shown.

| Value | Variable | File |
|---|---|---|
| server | `I3CM_SERVER` | `config.toml` |
| tenant | `I3CM_TENANT` | `config.toml` |
| token | `I3CM_TOKEN_FILE` (path of a file holding the token) | `token` (0600) |
| language of display names | `I3CM_LANG` | `config.toml` (from `LANG` at `i3cm-init`) |
| working path without a mount | `I3CM_PWD` | state file of `i3cm-cd` |

## Packaging (module authors)

`I3CM_SIGNING_KEY` holds the ed25519 private key (PEM) for `tools/typecat/pack.mjs`, see
[../developer/modules.md](../developer/modules.md). `I3CM_MODULES` (colon-separated module repos) is read by
`make catalog`.

## Tests

`I3CM_TEST_DATABASE_URL` runs the integration tests against an existing database instead of the embedded
one; `I3CM_TEST_CATALOG` selects the catalog for them.

## Online office (offers)

`i3cm-server offers list` names what may be added. `i3cm-server offers enable collabora|onlyoffice
--public-url <instance URL> --office-url <office origin> [--dir <directory of compose.ui.yaml, default: the current directory>]`
writes the overlay `offers/office/<name>.yaml` (with its proxy configuration) and the settings
`offers/office.env`. The command needs no database and starts nothing; the operator runs
`docker compose -f compose.ui.yaml -f offers/office/<name>.yaml -f offers/office.local.yaml --env-file offers/office.env --env-file offers/office.local.env up -d --build`
(`--build` rebuilds the kernel and UI images from the checkout after an upgrade; with published
`image:` lines it changes nothing).
How to run the command (on the host, or in a one-shot container of the server image) and who
owns the files afterwards: [office.md](office.md#running-offers-enable). For ONLYOFFICE the
command prints the start line with `up -d --wait`: its overlay has a health check that turns
healthy only when the office's start script is done.

`i3cm-server offers check [collabora|onlyoffice|external] [--dir …] [--strict]` checks the files
on the host (no database, no network); `i3cm-server offers check --live`, run inside the server
container, checks the discovery, the proof key and the office origin as the server sees them.
Both print `ok`, `warn` and `FAIL` lines and end with status 1 on a `FAIL` (with `--strict` also
on a `warn`). `i3cm-server offers rotate-key collabora [--dir …] [--key-uid <n>]` replaces
Collabora's proof key. Details: [office.md](office.md#checks) and
[office.md](office.md#rotating-the-key).

`offers external <office origin> --public-url <instance URL> [--dir …]` is for an office run
elsewhere: it writes `offers/office/external.yaml`, `offers/office.env` and the two `.local`
files, and starts no office and no office proxy. The server then reads the discovery at
`<office origin>/hosting/discovery` and keeps only its pages on that origin
(`I3CM_OFFICE_ORIGIN`); the proxy rules, the office network and the pinned version below do not
apply to it.

This section is the reference of the settings and of what the proxies do. Running an office in
production (Collabora CODE or a subscription, hardening, updates, the proof key, ONLYOFFICE's
saving, a checklist and the manual checks) is described in [office.md](office.md).

| Setting | Written to | Default | Meaning |
|---|---|---|---|
| `I3CM_PUBLIC_URL`, `I3CM_OFFICE_URL` | `offers/office.env` | from `--public-url`, `--office-url` | the instance (the WOPI host) and the office origin as the browser sees them |
| `I3CM_OFFICE_HOST`, `I3CM_OFFICE_SCHEME`, `I3CM_OFFICE_TLS` | `offers/office.env` | from the office URL | host (with port), scheme and whether TLS ends in front; the proxies send host and scheme to the office |
| `I3CM_OFFICE_BIND` | `offers/office.env` | `127.0.0.1:9980`; the bare port for an `http://` office URL with a port other than 80 | where the web proxy's office port is published |
| `I3CM_OFFICE_TAG` | `offers/office.env` | ONLYOFFICE `10.0.0.1`, Collabora `26.04.6.2.1` | version of the office image; required, no fallback to `latest` |
| `I3CM_OFFICE_IMAGE` | — | unset | the whole image reference with tag or digest (another registry, a subscription build, a digest); replaces the pinned image, `I3CM_OFFICE_TAG` then selects nothing. `latest` or neither tag nor digest is a `FAIL` in `offers check`, any other value a `warn` (not the checked image) |
| `I3CM_OFFICE_EXTRA` | — | empty | further Collabora `--o:` switches, separated by spaces; the kernel's own switches come after them and win (for a switch named twice the last one counts). Collabora only: ONLYOFFICE ignores it, and `offers check` warns when it is set there |
| `I3CM_OFFICE_MEMORY` | — | Collabora `2g`, ONLYOFFICE `4g` | memory limit of the office container |
| `I3CM_OFFICE_CPUS` | — | `0` (no limit) | processor limit of the office container, both offers |
| `I3CM_OFFICE_OFFER` | `offers/office.env` | the offer the file was written for (`collabora`, `onlyoffice`, `external`) | read by `offers check` (its default offer) and by `offers enable` to tell a switch of offers; do not change it |
| `I3CM_OFFICE_JWT` | `offers/office.env` | random when ONLYOFFICE is first enabled, kept on later runs for every offer | secret of ONLYOFFICE's editor API; kept after a switch so the old offer's Compose line still works |
| `I3CM_WOPI_SRC_RX`, `I3CM_WOPI_SRC_RX_ENC`, `I3CM_WOPI_PATH_RX` | `offers/office.env` | from the public URL | the files of this instance as the proxies accept them (WOPISrc plain, URL-encoded, and inside a Collabora document path) |
| `I3CM_OFFICE_SUBNET`, `I3CM_OFFICE_DYNAMIC_RANGE`, `I3CM_OFFICE_PROXY_IP` | `offers/office.env` | `172.31.250.0/24`, `172.31.250.128/25`, `172.31.250.2` | the office network and the proxy's fixed address in it |

Change any of them in `offers/office.local.env`, never in `offers/office.env`; settings marked
"—" are set only there. The overlays also set
`I3CM_WOPI_DISCOVERY` and `I3CM_OFFICE_ORIGIN` for the server and `I3CM_OFFICE_ORIGIN` for the web
proxy (see the server's table above).

> **Plain `http://` office URL with a port:** `offers enable` then publishes that port on **all
> addresses** of the host (`I3CM_OFFICE_BIND=<port>`). That is meant for a test without a TLS proxy;
> anywhere else set `I3CM_OFFICE_BIND=127.0.0.1:<port>` in `offers/office.local.env` (or use an
> `https://` office URL, which binds to the loopback address only).

* **Your settings stay yours.** `offers enable` regenerates the overlay (`offers/office/*`) and
  `offers/office.env` every time: do not edit them, your edits would be lost. It never touches
  `offers/office.local.env` and `offers/office.local.yaml`: it creates them once (if absent, in one
  step, with mode 0600) and leaves them as they are. Put every change there (image tag `I3CM_OFFICE_TAG`
  or the whole image `I3CM_OFFICE_IMAGE`, memory `I3CM_OFFICE_MEMORY`, processors
  `I3CM_OFFICE_CPUS`, Collabora switches `I3CM_OFFICE_EXTRA`, `I3CM_OFFICE_BIND`, the office
  subnet; what has no variable in the YAML); later files win, so an `image:` line in the YAML
  still wins over the pinned version, `I3CM_OFFICE_TAG` and `I3CM_OFFICE_IMAGE` (`offers check`
  warns about it). `offers/office.env` holds the ONLYOFFICE secret
  `I3CM_OFFICE_JWT`: it is written with mode 0600 from the start, and the secret survives a new
  `offers enable`, also of another offer.
* **Switching offers.** `offers enable` of another offer prints, once per switch and before it
  writes any file, the command that removes the old office's container
  (`… -f offers/office/<old>.yaml … rm -s -v office`). It (and `offers external`) also prints a
  note for each of `I3CM_OFFICE_IMAGE`, `I3CM_OFFICE_EXTRA` and `I3CM_OFFICE_TAG` set in
  `offers/office.local.env`: they were set for the office before, check that they fit the new
  offer. Remove the old office first when you can; the other order is recoverable
  ([office.md](office.md#updates)).
* **Pinned versions.** `offers enable` writes a checked version into `I3CM_OFFICE_TAG` (ONLYOFFICE
  `10.0.0.1`, Collabora `26.04.6.2.1`); the overlays have no fallback to `latest` and refuse to start
  without a tag.

* The office (official image, unchanged) runs in its own network without a published port; the web
  proxy serves it on plain HTTP on its own port (container port 9980), so the office has its own
  origin. `I3CM_OFFICE_BIND` says where that port is published: for an `http://` office URL with an
  explicit port, that port on all addresses; for `https://` (or a default port) `127.0.0.1:9980`,
  for the TLS proxy in front, which forwards the office origin to it. Port 443 is never bound to plain
  HTTP.
* The office URL may only contain a host name or address and a port; anything else is refused.
* The office calls the WOPI host at `I3CM_PUBLIC_URL`. The server reads the discovery (actions and
  proof keys) on a second port of the proxy, `web:9981`, which is not published; the proxy sends the
  configured office host there, so the pages the discovery names are the ones the browser reaches.
  From outside, the discovery is closed. Because the discovery is read on another address than the
  office's, the overlays give the server the office origin (`I3CM_OFFICE_ORIGIN`): it keeps only
  the discovery's pages on that origin, and a discovery without any counts as failed and is read
  again.
* Collabora signs its calls with a proof key the image does not generate: `offers enable collabora`
  writes one with `openssl` into `offers/office/keys/` (kept on later runs; the directory 0700 from
  the start). Collabora reads the key as its own user (uid 1001) through a bind mount, so the key must
  be readable for that user: run as root, `offers enable` gives it to uid 1001 with mode 0600;
  otherwise it stays 0644, protected only by its directory. `--key-uid <n>` names another owner
  for a new key (as root only). Rootless Docker, `userns-remap` and
  images running as another user: [office.md](office.md#the-collabora-proof-key).
* Tenants activate the module `office` to get "Open in office" next to files the office opens. A
  person who may only read a file, and anyone on a frozen file, gets "View in office" instead.
* Behind TLS the outer proxy terminates it; the overlay then tells the office (`I3CM_OFFICE_TLS`).
* **The office proxies deny by default.** Only what the editor needs passes; everything else
  answers 403 with the header `X-I3cm-Proxy: denied`:
  * ONLYOFFICE: the editor pages `/hosting/wopi/<app>/<action>` for a file of this instance, the
    static assets (`web-apps`, `sdkjs`, `sdkjs-plugins`, `fonts`, `dictionaries`, the service worker,
    `plugins.json`, `themes.json`, `meta/formats`), the editor's WebSocket `/doc/<id>/c/`, its calls
    while editing (`downloadas`, `savefile`, `upload`, `printfile`, `downloadfile`) and signed files
    under `/cache/files/`, each also behind the office's version prefix. Closed among others:
    conversion, commands, the builder, info, the welcome page, discovery, capabilities and the
    WOPI access check.
  * Collabora: `/browser/` (the editor page and its assets), document paths `/cool/<document URL>/…`
    (and `/lool/…`) whose document URL is a file of this instance (`I3CM_WOPI_PATH_RX`; downloads
    and the WebSocket in its older form), and four paths that name their document in the query and
    pass only with a WOPISrc, which must be a file of this instance: the editing WebSocket as
    Collabora 26.04 opens it (`/cool/ws?WOPISrc=…`, and `/cool/collab/ws`), the clipboard
    (`/cool/clipboard`) and media (`/cool/media`), each also under `/lool/`. Without a WOPISrc
    they answer 403. Below `/cool/` and `/lool/` a `..` in the
    path as the client sent it is refused in any encoding (`..`, `%2e%2e`, `%2E.`): Collabora reads
    the raw path. Closed among others: conversion, thumbnails, search rendering, link targets,
    document structure, the admin console (its pages under `/browser/` too) and its WebSocket,
    configuration, metrics, discovery and capabilities.
* **Only this instance's files.** Neither office has a list of WOPI hosts of its own. The proxy
  refuses (403) a query with an encoded, bracketed or otherwise unusual parameter name
  (`WOPISr%63=…`, `wopisrc[]=…`) and a query with `wopisrc` twice in any case; the one WOPISrc
  left must be exactly `<public URL>/wopi/files/<object id>` (or with `/contents`), plain or
  URL-encoded with upper-case escapes, compared case-sensitively (`I3CM_WOPI_SRC_RX`,
  `I3CM_WOPI_SRC_RX_ENC`, written by `offers enable`): `../`, `%2e%2e`, a doubled slash, another
  case or anything after the id are refused.
* The proxies send the configured office host (`I3CM_OFFICE_HOST`) as `Host` and
  `X-Forwarded-Host`, never the client's. The ONLYOFFICE proxy also sends the configured scheme
  (`I3CM_OFFICE_SCHEME`) as `X-Forwarded-Proto`, never the client's; Collabora is told through its
  own setting whether TLS ends in front (`I3CM_OFFICE_TLS`). Only the instance may frame the
  office: the ONLYOFFICE proxy sets `frame-ancestors 'self' <public URL>` (ONLYOFFICE frames its
  own editor page), Collabora sets `frame-ancestors <public URL>` itself. Their error log is critical-only (an error
  line could quote a request with its token). ONLYOFFICE: `offers enable onlyoffice` writes a
  random secret (`I3CM_OFFICE_JWT`); the editor API answers only signed requests.
* ONLYOFFICE 10 calls a WOPI host on a private address only when its IP filter names exactly that
  address. The office network therefore has a fixed subnet (`I3CM_OFFICE_SUBNET`, default
  `172.31.250.0/24`) and the proxy a fixed address in it (`I3CM_OFFICE_PROXY_IP`, `172.31.250.2`);
  other containers get addresses only from the upper half (`I3CM_OFFICE_DYNAMIC_RANGE`,
  `172.31.250.128/25`), so none can take the proxy's address. The office gets
  `IP_FILTER_RULES="allow <that address>; allow all"`. Change subnet, range and address together
  in `offers/office.local.env` if the subnet collides with one of yours; on AWS, `172.31.0.0/16` is
  the default VPC, so choose another range there (for example `10.250.0.0/24`). Do not switch the
  protection off (`ALLOW_PRIVATE_IP_ADDRESS`, `wopi.requireIpFilterRule=false`): that lets the office
  reach every private address.
* Both office overlays declare the office network the same way, so switching between them keeps it.
  A network created by an earlier version (without this subnet) is not changed by Compose: it
  refuses to start the proxy with its fixed address. Remove that network once
  (`docker compose … down`, never with `-v`, which would delete the data volumes; or
  `docker network rm <project>_office` once the containers are stopped) and start again
  ([office.md](office.md#upgrading-from-0110)).
* **Saving with ONLYOFFICE.** A new version is created when the last editor closes the document.
  The offer also turns on ONLYOFFICE's periodic save (forcesave every 5 minutes while a document
  has changes, `offers/office/onlyoffice.local.json`, read by the image after its own
  `local.json`). ONLYOFFICE marks these saves as autosaves (`X-LOOL-WOPI-IsAutosave: true`, seen
  live), so the kernel keeps them in the object's recovery buffer and writes no version; this is
  intended. When the closing save fails or the kernel refuses it, the buffer holds the document
  as of the last periodic save (`GET /v1/objects/{id}/wopi-buffer`, kept 7 days; through the API
  only). A refused save is also kept by ONLYOFFICE as a "forgotten file" inside its container;
  the user is not told. See [office.md](office.md#onlyoffice).
* **The ONLYOFFICE log holds access tokens** (`/var/log/onlyoffice`, when a WOPI call fails; a
  token is valid up to 10 hours). Keep that log on a local volume only, with a short retention,
  and never ship it to a log service ([office.md](office.md#onlyoffice)).
* The proxies write their access log without query strings, and for Collabora without the
  document path (`/cool/-`): the editing connection carries the token there.
  `sh tools/office-proxy-check.sh <path of the server binary>` starts the generated overlays with
  the pinned office images and that binary and checks these rules live (needs Docker with
  Compose, `make catalog` and a binary that runs on Debian trixie; see
  [office.md](office.md#the-live-check)).
* `offers enable collabora` needs `openssl` on the machine where it runs (installed in the server
  image). It falls back to `openssl genrsa 2048` where `-traditional` is unknown (OpenSSL before
  version 3).

## Tools for drones (offers)

Drones (programs working for a tenant under their own drone account) call tools such as OCRmyPDF
through `i3cm-runner`, a small static program that is mounted read-only into the **unmodified**
official tool image and set as its entrypoint. `i3cm-server offers list` names the tool offers;
`i3cm-server offers tool ocrmypdf|docling|converter --runner <i3cm-runner binary>
--runner-sha256 <checksum from its release> [--dir <directory of compose.ui.yaml, default: the current directory>]` writes the
overlay `offers/tools/<name>.yaml`, copies the runner to `offers/tools/bin/i3cm-runner` and keeps its
checksum in `offers/tools/runner.sha256`. The checksum is required: a different binary, or a file
that is no 64-bit Linux executable for amd64 or arm64, is refused before anything is written. The command starts
nothing: `docker compose -f compose.ui.yaml -f offers/tools/<name>.yaml up -d --build`.

* Each tool runs alone on its own internal network (`i3cm-tool-<name>`), without a published port,
  without the Docker socket and with `no-new-privileges`. The runner has no authentication: never
  publish its ports (8700 HTTP, 8701 files).
* A drone joins the tool's network and a network that reaches the server; it finds the runner at
  `tool-<name>:8700`. Drones come from their own project and are configured in the control panel
  (`docs/tenant-admin/README.md`, Drones); their credentials stay in their environment.
* `converter` uses `collabora/code` only to convert documents (`soffice --headless`); it is a
  separate container on a separate network, not the online office of `offers enable collabora`.
* Images and memory: `I3CM_OCRMYPDF_TAG` and `I3CM_DOCLING_TAG` default to a tested version,
  `I3CM_CONVERTER_TAG` has no default (set a fixed `collabora/code` version); `…_MEMORY` per tool; `I3CM_TOOL_WORK` sizes the working area in memory (default 3g). The docling image is
  several GB unpacked: check the host's free space before starting it.

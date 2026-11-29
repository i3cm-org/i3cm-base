# Configuration

## Limits

The limits of the API (part and file size of uploads, expiry, open uploads, idempotency, time of module
code) are listed with value, reason and error in [the API reference](../developer/api.md#limits).
Changeable by the operator:

| Limit | Default | Variable |
|---|---|---|
| unassigned upload expires (`UPLOAD_TTL`) | 24 hours | `I3CM_UPLOAD_TTL` (seconds) |
| tenant and user generators per tenant (`DEFAULT_TENANT_LIMIT`) | 500 | `I3CM_GENERATORS_PER_TENANT` |
| request body behind the bundled nginx | 200 MiB (`client_max_body_size`) | `deploy/ui/nginx.conf`; uploads send parts of at most 64 MiB |

## Server (`i3cm-server`)

The server has no configuration file. Every value comes from a command line option or, where named,
from an environment variable; the option wins over the variable, and a value missing from both takes
the default. The image sets the variables marked "image".

| Option | Variable | Default | Meaning |
|---|---|---|---|
| `--db` | `I3CM_DATABASE_URL` | — (required) | PostgreSQL URL |
| `--catalog` | `I3CM_CATALOG` | `catalog.json` at the root of the source tree the server was built from; image: `/etc/i3cm/catalog.json` | catalog of the kernel, built by `typecat` |
| `--data-dir` | `I3CM_DATA_DIR` | — (required to serve); image: `/var/lib/i3cm/data` (a volume) | file store: contents addressed by SHA-256 (`blobs/`) and the staging area of uploads (`staging/`); must be writable, else the server does not start |
| — | `I3CM_UPLOAD_TTL` | `86400` | seconds an upload may stay unassigned before it expires (`UPLOAD_TTL`); a non-number stops the start |
| — | `I3CM_GENERATORS_PER_TENANT` | `500` | tenant and user generators a tenant may have (module generators not counted); a non-number keeps the default |
| `--modules-dir` | `I3CM_MODULES_DIR` | none (module code, hooks and schedules off); image: `/var/lib/i3cm/modules` (a volume) | installed modules: `<module>.json`, `<module>.wasm`, `ui/`, `src/`; must be writable, else the server does not start |
| — | `I3CM_BUNDLED_MODULES` | image: `/opt/i3cm/bundled-modules` | modules shipped with the image; copied into the modules directory at start (see [README.md](README.md#upgrades)) |
| `serve --listen` | `I3CM_LISTEN` | `0.0.0.0:8480` | address of the API |
| `serve --pool` | — | `32` | database connections |
| `module install --registry` | `I3CM_REGISTRY` | — | registry (URL or file of `registry.json`) |
| `module install --trusted` | `I3CM_TRUSTED_KEYS` | — | further trusted ed25519 public keys (hex), comma-separated; added to the built-in key of i3cm-org |
| — | `I3CM_TRUSTED_KEYS_FILE` | — | file with further trusted keys, one hex key per line, `#` comments |
| — | `I3CM_REGISTRY_TOKEN` | — | bearer token for private release assets when fetching packages |
| — | `I3CM_OPERATOR_TOKEN` | — (surface off) | secret of the operator surface over HTTP, at least 32 characters; a shorter one, or one without a modules directory, stops the start with a message |
| — | `I3CM_ALLOW_DEVELOPMENT` | off | `true`, `1` or `yes` (any case): development tenants may be created, and module packages without a trusted signature are installed (with a warning); `false`, `0`, `no`, empty or unset: off; any other value stops every command |
| — | `I3CM_PUBLIC_URL` | unset | address of the web interface (`https://erp.example.org`); invitation links start with it, and the online office signs its calls with it (required with `I3CM_WOPI_DISCOVERY` in `enforce`: without it the server does not start) |
| — | `I3CM_WOPI_DISCOVERY` | unset (online office off) | discovery URL of the online office (`http://collabora:9980/hosting/discovery`); the server reads the office's proof keys from it at start and every hour (no redirects, at most 1 MiB, no document type declarations) |
| — | `I3CM_WOPI_PROOF` | `enforce` | `enforce`: WOPI calls without a valid proof of the office are refused; `log`: in development tenants a bad proof is only logged (other tenants: as `enforce`) |
| — | `I3CM_TRUSTED_PROXIES` | unset | addresses or CIDR ranges of proxies whose `X-Real-IP` names the client (redeem limit per address); unset: the peer address counts |
| — | `I3CM_DEV_HTTP` | off | `true`, `1` or `yes`: plain-HTTP development instance, device cookies of development tenants go without `Secure` (warning at start); never on a production instance; other values as for `I3CM_ALLOW_DEVELOPMENT` |
| — | `I3CM_NODE` | `node` | Node for source checks |
| — | `I3CM_TYPECAT` | image: `/opt/i3cm/typecat/typecat.mjs` | `typecat` for source checks |
| — | `I3CM_TYPES_DIR` | image: `/opt/i3cm/types` | type sources of the kernel for source checks |
| — | `I3CM_TIMEZONE` | UTC | fixed offset for `TIME()` in display texts, e.g. `+01:00` |
| — | `RUST_LOG` | `info` | log filter; logs go to stderr |

Settings are never dropped silently: a value the server cannot use stops the start with a message that
says what to change.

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

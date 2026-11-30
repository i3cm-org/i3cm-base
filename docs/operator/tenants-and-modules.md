# Tenants and modules

## Tenants

Many tenants share one database and one main container; every record carries its tenant, and the
separation is done by the base alone (modules know nothing of tenants).

```sh
i3cm-server init-tenant <name> [--admin <login>] [--time-zone <IANA name>]
```

creates the root room, the rooms, profiles and carriers (agent accounts) of the base and the mandatory
modules, a group of administrators, the login (default `admin`) and prints a start token valid for one
day. `--time-zone` sets the tenant's zone for `today()` at once (an unknown name creates nothing);
without it the server's `I3CM_TIMEZONE` applies. The mandatory modules `tasks` and `dms` are active in every tenant from its creation. Run it with
the same `I3CM_MODULES_DIR` as the server (inside the main container it is set), so that it knows the
installed modules.

### Development tenants

The studio and other tools for module authors run only in development tenants. The operator allows them
per instance:

```sh
I3CM_ALLOW_DEVELOPMENT=true i3cm-server init-tenant acme-dev --development
```

A module that declares `developmentOnly: true` can only be activated in such a tenant. The flag is a
convenience, not a security boundary: run development tenants on an instance of their own when the
business data matters.

## Installing modules

Installing is the operator's job and applies to the whole instance; activating is the tenant
administrator's job and applies to one tenant ([../tenant-admin/](../tenant-admin/README.md)).

* From a package file: `i3cm-server module install <name>-<version>.tar.gz [--trusted <hex key>]`;
  the signature is read from `<file>.sig`.
* From the registry: `i3cm-server module install <name>[@<version>] --registry <url or file>`; the
  checksum must match the registry entry and the signature one of the trusted keys. Set
  `I3CM_REGISTRY_TOKEN` for private release assets.
* Trusted keys: the key of i3cm-org is built in; add your own keys (for self-signed modules, e.g.
  customisations of your own) with `--trusted`, `I3CM_TRUSTED_KEYS` or `I3CM_TRUSTED_KEYS_FILE`.
* A development instance (`I3CM_ALLOW_DEVELOPMENT=true`) also installs packages without a trusted
  signature, with a warning, so that a module under development need not be signed for every
  build. Do not set it on instances with business data.

The installer checks the package, its catalog part against the installed catalog, creates the tables of
the module (all or nothing) and puts `module.json`, `module.wasm`, texts, UI templates and sources into
the modules directory. The module is in force after the next start of the main containers; then tenants
can activate it.

**Updates reach existing tenants at start.** When the server starts, it brings every tenant to the
installed version of each module that is active there (mandatory or activated): missing module rooms,
profiles and carriers are created, the rights and includes of the module's profiles are set to those of
the module, and missing profile assignments of carriers are added. A profile that the new version no
longer defines is kept (assignments stay valid) and logged as a warning (`module sync: …`); remove it by
hand if it is no longer wanted. The step is idempotent: a start without changes changes nothing.
Profiles of a module belong to the module (tenant administrators assign them, they do not edit them),
so the sync sets them to the module's definition. Carrier names carry the module's namespace; a name
already used by another module is skipped with a warning. Several containers starting at once wait for
each other; a failed sync is logged and does not stop the server, the next start repeats it. The package format and signatures are described in
[../developer/modules.md](../developer/modules.md).

The UI frame loads `modules/<ns>.html` and the module's browser code (`modules/<ns>/<ns>.js`) for every
active module. The server serves them from its modules directory under `/v1/ui/modules/{path}` (public, no
token); the nginx of `deploy/compose.ui.yaml` maps `/modules/` there, so installing a module needs no
copying into the frame. The page is served with a Content Security Policy (`script-src 'self'` plus
the hash of the frame's import map, `deploy/ui/nginx.conf`): a proxy of your own must pass that header
on, or set the same value. The policy allows connections only to the page's own origin
(`connect-src 'self'`): an API on another host needs that host added there. Changing `ui/index.html` changes the hash (`ui/test/csp.test.mjs` fails
until both agree).

## The operator surface over HTTP

For operators without a shell, the server offers two calls when `I3CM_OPERATOR_TOKEN` (at least 32
characters) and a modules directory are set:

| Call | Purpose |
|---|---|
| `GET /v1/operator/registry` | entries of the configured registry |
| `POST /v1/operator/modules/install` | `{"name", "version"?}`: install from the registry |

Both are authenticated with `Authorization: Bearer <operator token>`, separate from tenant tokens. Without
the variable the surface does not exist.

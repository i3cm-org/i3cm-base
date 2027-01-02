# i3cm-base

Due to limitations in my Claude plan, work on the next milestone is paused: this repo contains the current implementation plus the spec and decisions for the next milestone; its implementation will be delivered soon.

**Fast search over objects that look like a wiki (planned for 0.12).** Inside, i3cm keeps an object
model: types, attributes, texts and rooms. Outside, people and agents can see and edit it like a wiki of
Markdown pages, through the file system or the viewer. Search works on the objects themselves: words in
texts and attribute values, combined, with a target of hits within tens of milliseconds across tens of
thousands of objects, and only what the reader may see. Every page stays a versioned object with a
history and rights, and agents keep working on it with `grep`, editors and the file system.

**i3cm brings agentic work to systems of record.** AI agents are fast, flexible and productive. Business software has to be traceable, true to its data and reliable. i3cm joins the two. Every change is a transaction and creates a new version, nothing is overwritten, and every state can be traced and restored. That makes it safe to let agents work directly on the data a business depends on. The same base scales from one person's knowledge store to replacing an ERP.

**Agents work the way they already do.** Today's agents are at home with Unix tools and file systems: `ls`, `cat`, `grep`, `find`, editors and pipes. i3cm meets them there instead of inventing a protocol of their own. The data appears as a file system, and Unix tools read and write it, with the same rights and the same versioning as the API. Agents need no adapter and no training on a new interface, so they work at full speed; our current tests confirm this.

**From notes to an application — if you want one.** Agents like to work in plain Markdown files: notes, decisions, task lists. In i3cm such a working folder is data from the first line — every file is an object with a type and a history — and it can stay that way: flexible, changed by agents and people as the work requires. When a way of working has proven itself, it can be turned into an application with rights, checks and a user interface, while the files remain the same objects. An existing wiki is brought in with one tool, and a mere pile of documents is first turned into such a wiki the way agents already do well.

**Quickstart.** One command starts i3cm on your machine: `podman run --rm -it -v $XDG_RUNTIME_DIR/podman/podman.sock:/run/podman.sock ghcr.io/i3cm-org/i3cm-start:<version> up single`. Details, Docker, macOS and Windows, and the start prompts for agents are in [i3cm-start](https://github.com/i3cm-org/i3cm-start) ([start prompts](https://github.com/i3cm-org/i3cm-start/tree/main/prompts)).

**Under heavy development.** i3cm is young and moves fast. Interfaces, data formats and module contracts are not stable yet, and by design they will change until 1.0. Pin exact versions and expect breaking changes.

**Built with agentic software engineering.** Agents write most of the code, tests and documentation. People set the direction, make the decisions and are responsible for the result. Agents built on other models than the one that wrote a change review it, and every design decision is recorded.

**Free as a base, open for business.** We believe that base software like this should be free: it opens up many possibilities and leaves users in control of their own systems. That is why i3cm is open source under Apache-2.0. We invite everyone to contribute general-purpose modules as open source too, and we also want specialised software on top of i3cm to be offered under commercial licenses. Apache-2.0 allows both, and its explicit patent grant protects everyone who uses or contributes to i3cm.

**Contributions welcome.** Ideas, questions, bug reports and code are all welcome. Topics where help is especially wanted are collected in the [Discussions](https://github.com/i3cm-org/i3cm-base/discussions). The [documentation](https://github.com/i3cm-org/i3cm-base/tree/main/docs) explains the concepts.

**This repository** is the kernel of i3cm. Modules bring the business functions, such as tasks, documents and mail. The kernel provides objects, versions, rights and the interfaces for people and agents.

## About the kernel

The kernel of i3cm, a base for function portals (interoperable, integrated infrastructure and content
management): business data that stays reliable, opened to agents that stay flexible. Typed objects carry
several types at once, every change is versioned, rooms and profiles decide who may do what, and one API
serves the browser UI, the file system view, the Unix tools and agents alike. Business functions come
from modules; the mandatory modules `tasks`, `dms` and `mail` are delivered with the kernel.

Current release: v0.13.0-beta.7 (pre-release: protection that placement rules and wholes no longer lift, write-protected objects that are not placed elsewhere, `protectedBy` on objects, a module's version from its package's `module.json`, reports of lifecycle hooks in the log and the sync report, a room kind given later outside a lifecycle hook; rooms protected against writing, personal tool tokens and a page to issue them, a module's carrier moving assignments of the module's own profiles, an object as a part of at most one whole, requests of module code transactions that end with their deadline, an aborted order that no longer reports success, the newest registry entry by SemVer, a registry entry without a signature that no longer breaks the registry, the registry token never over plain http, a deactivated account that takes no seat, the online office for persons only, a module's carrier that never gets a token, device or invitation, module previews that show rights beyond the module as notes, statements of module code that end with their deadline, folders, room kinds and seats, groups that become seats with `adopt`, late folder types for existing types, a dry run of an installation, `link` with `replace: true`, the module query filter `room`, an end with a maximum checked at each link, delete hooks for parts deleted with their whole, module code that reads cheaply within an order, `get-with`, a cheaper `detach`, a transaction end whose time limit counts module code only, saves the kernel refuses that become save conflicts in the online office, orders that no longer slow down with the number of part references, `blockers` in explicit transactions, transaction ends that run on when their client goes, moving that needs the right on an original type, clones that leave out what depends on a type they leave out, module code that reads what its order deleted only with `minKernel` 0.13.0-beta.2 or later, the history of links to objects deleted since, tasks 0.8.0-alpha.8 and colors 0.16.0 bundled, weak references that end with their target, leave hooks that see deletes at the end of a transaction, delete hooks that read what their order deleted, drone accounts that act for their module, references that protect what they point at, `blockers` to ask what stands in the way of a delete, cloning objects with their parts, deleting and freezing a whole by the types it was created with, names shared across modules resolved for the module that uses them, a kernel that stops on SIGTERM, UI pages that may frame further origins, a stricter origin check in the UI image, content and text routes that reveal no unreadable object, operations that check read first and reveal no unreadable object, invited agents that cannot end rights, deleting that frees unique values, `_may` on objects, explicit transactions for module code, module code that does not fit the kernel leaving only its module out, `minKernel` with a pre-release and `kernelFeatures`, the search slot on lists, `startsWith()` in filters, `i3cm studio load` with uploads, deleting an object from its page, `--help` without secret values). Latest stable release: v0.12.10 (operator tenant and single-user mode, hosts, deployments and the drone-token bridge, catalog and installs as objects, agent panes, agents a person invites, default views assembled by module code, two images for kernel and UI, earlier versions and frozen objects, tokens and invitations as objects, module agents, development mode switched on later, generators and tenant settings as objects, search in the browser, `upgrade-012` to check and finish an upgrade, faster module queries, lists and aspect pages on large tenants, dms and mail bundled from their signed packages, application backup with restore, redaction, the `i3cm op` command, module code reading the module list and the tenant's time, released upload tickets and sessions, tasks bundled from its signed package, `i3cm-server module check`, a failing module part left out at start instead of stopping it, a frozen document opening read-only in the online office, FUSE redirections into new files, `unlink` at an empty end checking rights, settings only in a person's own room); the rest of milestone 0.12 follows in 0.12.x releases. Earlier milestone 0.8 brought: kernel with views, rights paths, the data as a file system with Unix tools,
modules as signed WebAssembly packages with installer and activation per tenant (module code that
queries, reads references and writes from hooks; mandatory modules with their code; operations as
buttons in the UI; the key of i3cm-org built in, operator keys, unsigned packages on development
instances, since 0.12.4 only with a second switch), development tenants and the studio support, and a self-description for agents at
`/guide/agents`.

## Documentation

| For | Start here |
|---|---|
| Everyone | [docs/README.md](docs/README.md): where to start; [docs/architecture.md](docs/architecture.md): how the parts fit together; [docs/decisions/](docs/decisions/README.md): why |
| Operators | [docs/operator/](docs/operator/README.md): installation, configuration, tenants, installing modules, tokens, backups, FUSE |
| Tenant administrators | [docs/tenant-admin/](docs/tenant-admin/README.md): activating modules, groups, profiles, rooms and rights, tokens for agents |
| Module developers | [docs/developer/types.md](docs/developer/types.md) (type notation and views), [modules.md](docs/developer/modules.md) (module repos, WebAssembly code, packaging, registry), [ui.md](docs/developer/ui.md) (browser UI) |
| Integrators and agents | [docs/developer/api.md](docs/developer/api.md) (REST API), [tools.md](docs/developer/tools.md) (tools and file system); a running server describes itself at `/`, `/guide/agents` and `/openapi.json` |

## Concepts in one paragraph

An **object** carries several **types** at the same time (for example `Person` and `PersonAccount`); each
type contributes its own attributes, stored in a table of its own. Types are related by inheritance and by
**rules** (a type *requires* another, *brings* another along, or *imprints* itself on another). Objects are
connected by **references** with two named ends and cardinalities; each end is either data of its object
or a lookup, and "part of" references make parts follow their whole. Every change creates a new version;
only the changed type parts are rewritten. Every object lies in one or more **rooms** (placements);
**profiles** (collections of rights with sign `+` or `block`, without conditions) are assigned to groups
or accounts at a room and cover what lies in it and below it. Objects can be protected by delete locks and
frozen for good.
**Views** (aspects) arrange objects as trees for the UI, the file system and the tools.

## Layout

| Path | Content |
|---|---|
| `types/` | Kernel types in TypeScript (`base`, the notation library `lib`, the example module `fibu`), Fluent texts |
| `tools/typecat/` | Type compiler (TypeScript compiler API → `catalog.json`), source checks, `pack.mjs` (signed packages) |
| `tools/bundle-modules.sh` | Bundles the mandatory modules into `deploy/modules` |
| `wit/` | WIT world `i3cm:module` for module code |
| `crates/i3cm-core` | Catalog model, checker, value types, rights, path language, display texts |
| `crates/i3cm-store` | PostgreSQL storage: schema, orders, versions, reads, views, rooms and placements, uploads and blobs |
| `crates/i3cm-wasm` | Module runtime (wasmtime): operations, hooks, schedules |
| `crates/i3cm-api` | REST API (axum) and self-description |
| `crates/i3cm-server` | Server binary: serve, tenants, tokens, catalog check, module installer, operator surface |
| `crates/i3cm-client` | Rust client (async) |
| `crates/i3cm-core-client` | Client as drones use it (blocking): uploads with tokens, tickets and resume, idempotency keys, error classes, a bearer token swapped while running, locks by filter, filter events; a stand-in core for tests (feature `mock`) |
| `crates/i3cm-text` | Text renditions: Markdown to plain text, HTML to Markdown, and the verdict on a rendition; native and as `wasm32-wasip2` (workers, module code) |
| `crates/i3cm-sdk` | Versioned objects and conflicts as results, for module code (wasm32) and clients |
| `crates/i3cm-tools` | The Unix tools on the data: parser, engine, output |
| `crates/i3cm-cli` | The program `i3cm`: FUSE driver, tools by their Unix names, `i3cm-init`, `i3cm studio`, `i3cm scaffold` |
| `crates/i3cm-loadtest` | Load tests: the accounting example, full-text search, and the `rooms` gauge (three tenant sizes, three readers, reads, parts, pages and writes) |
| `examples/example-module` | A complete module with Rust code, hook, schedule and release workflow |
| `ui/` | Browser UI: static frame (currently with Fluent 2 Web Components), data only through the API |
| `deploy/` | Dockerfile, compose files, bundled mandatory modules |
| `docs/` | Documentation (table above) |

## Quick start

Requirements: Rust (stable, with the target `wasm32-wasip2`), Node.js 22. PostgreSQL is downloaded and run embedded for development and
tests.

```sh
make catalog          # types/ -> catalog.json
make test             # typecat tests, unit tests, integration tests against PostgreSQL, then test-text-wasm
make test-text-wasm   # i3cm-text as a wasm32-wasip2 component, its tests on the kernel's wasm engine
make doccheck         # documented endpoints, options and variables exist in the code
cargo run -p i3cm-server -- dev     # embedded PostgreSQL, tenant "dev", prints an admin token
make loadtest         # 1000 accounts, 45 accountants, 100,000 journal entries, navigation
cargo run --release -p i3cm-loadtest -- --rooms run --size small   # the rooms gauge on an embedded database
```

Production-like: `docker compose -f deploy/compose.yaml up --build`, then
`i3cm-server init-tenant <name>` inside the server container (see the operator guide).

## License

Apache-2.0

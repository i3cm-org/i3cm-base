# Architecture

i3cm is a base for function portals: business data that stays reliable, opened to agents that stay
flexible. This page explains how the parts fit together; the details are in the developer, operator and
tenant administrator guides.

```mermaid
flowchart TB
  subgraph Clients["Surfaces (all through the same API)"]
    UI["Browser UI<br/>static frame + module templates<br/>(and optional module code)"]
    Agent["Agents<br/>HTTP, tools, guide"]
    CLI["Program i3cm<br/>FUSE, Unix tools, studio load/save"]
    Studio["Studio<br/>(module, development tenants)"]
  end
  subgraph Server["Main container: i3cm-server"]
    API["REST API /v1<br/>orders, objects, views, tools, modules"]
    Core["Kernel<br/>catalog, checker, rights, path language"]
    Wasm["Module runtime<br/>WebAssembly components:<br/>operations, hooks, schedules"]
    Sched["Scheduler"]
  end
  subgraph Modules["Modules (packages)"]
    Mand["Mandatory: tasks, dms, mail"]
    Opt["Optional: office, studio, …"]
  end
  DB[("PostgreSQL<br/>object core, placements, one table per type,<br/>references, versions")]
  Files[("Data directory<br/>contents by hash, per tenant")]
  UI --> API
  Agent --> API
  CLI --> API
  Studio --> API
  API --> Core
  Core --> DB
  Core --> Files
  API --> Wasm
  Sched --> Wasm
  Wasm -->|connection| Core
  Mand -.installed into.-> Server
  Opt -.installed into.-> Server
```

## Search

People and agents may see the object model as a wiki: the file system and the viewer show objects as
Markdown pages, with attributes as frontmatter, but the index and the search work on the objects
themselves (types, attributes, texts, rooms), not on generated files. A full-text index (table
`search_doc`, one row per object, type part and text search configuration; by default `simple` for
exact words and `german_compound` for stems and compound words) holds the display name, the
attributes marked `@searchable` and the texts of each type part. It is written in the transaction of
every order that changes them, from the order's end state, so it shows what is committed and never a
state an order rolled back; a version number on each row keeps an order that commits later with an
older state from overwriting a newer one. Rebuilds (first start, changed configurations, module
upgrades) run in batches in the background and resume where they stopped. One endpoint
(`GET /v1/search`) queries all objects: words, phrases and a filter on one type's attributes combined,
ordered by relevance, with the rights of the caller checked in the same query, the way lists check
them. Deleting or moving an object does not touch the index: the search joins the object's state and
placements. `grep -w` with one word takes its files from the index; every other `grep` keeps the
trigram prefilter, so results stay exact. Attributes a type does not declare are not searchable.

## Kernel, mandatory modules, modules

* The **kernel** (`i3cm-base`) knows no business: objects, types, rooms, profiles, the path language,
  views, the file system view, the tools, the API, the UI frame, the WebAssembly runtime and the scheduler.
  Its own types are parties, accounts, groups and rooms (namespace `base:`).
* **Mandatory modules** are delivered with the kernel and active in every tenant: `tasks` (tasks and
  deadlines) and `dms` (documents). Other modules may depend on them.
* **Modules** are repositories of their own (`i3cm-org/i3cm-<name>`): types, views, profiles, rooms,
  display texts, UI templates and optional code. They are packaged and signed, installed per instance by
  the operator and activated per tenant by the tenant administrator. A module is blind to tenants; the
  kernel separates them.

## One API, many surfaces

Every action exists once, as an operation of the API. The browser UI is a static frame that fills
module templates (and optional module code) with API data; the program `i3cm` turns Unix tools and
a FUSE mount into API calls; agents use HTTP directly or the tools over HTTP (`/v1/tools/exec`). No
surface checks anything on its own: rights, required attributes and rules are checked in the server,
and a test keeps the API handlers on the store.

## Requests and transactions

A write is an **order**: a list of operations executed in one database transaction, all or nothing.
Module code runs inside it: an operation, the hooks around each operation and the calls between modules
share the transaction (explicit transactions opened by module code are units of their own); writes go in
at once, any error or trap aborts the whole order, and every order has a deadline. Follow-up work runs after the commit. Mass work runs as one order per case, so that each
failure is visible on its own.

## Rights

Rights are given by **profiles** (collections of rights) assigned to groups and accounts. A right acts at
a room, with the sign `+` or `block`, and covers every object that lies in that room or below it. An object
lies in one or more rooms (**placements**): one placement in reach of a plus right allows, a block at any
placement stops. Rights carry no conditions. Lists check the placements against the room tree in SQL and
page by key, so every page costs the same. What a caller may not read does not exist for them.

## Storage

PostgreSQL holds an object core table (id, tenant, versions, deletion), the placements of each object
(its rooms) and one table per type with
only that type's own attributes; an object carrying several types has a row in each. References live in
relation tables, searchable in both directions. Every change writes a new version of the changed parts
only. Binary contents live in the data directory, stored once per tenant by SHA-256 and size; texts are
indexed with trigrams for `grep`, and texts and searchable attributes in the full-text index.

## References and protection

Each end of a reference is either data of its object or a lookup on the other side. Linking needs
`write` where the end is data and `read` where it is a lookup; a link grants no rights
([0015](decisions/0015-references-are-directed.md)). Objects can be protected: a delete lock keeps an
object from being deleted while others use it, and freezing makes an object final. A frozen object
takes its data ends and parts with it; derived texts (renderings, OCR) may still follow
([0017](decisions/0017-objects-can-be-protected.md)).

## Module runtime

Module code is a WebAssembly component (wasmtime, component model) built against the WIT world
`i3cm:module` (`wit/module.wit`). The kernel hands it an unforgeable `connection` resource with `me`,
`get` (with reference ends), `query` (filter expressions of the aspects, paged), `ends`, `order`, `call`
and `impersonate`; `impersonate` returns a new connection in the identity of one of the module's own
carriers and only for operations marked for it. Hooks run around the operations of an order in its
identity: `before` hooks only read and may reject, `after` hooks may write in the same transaction.
Every transaction records the caller, module, function, identity and tool. Schedules run per tenant,
exactly once per period even with several main containers. Packages are signed (ed25519); the key of
i3cm-org is built in, operators add their own keys, and only an instance with both
`I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES` also accepts unsigned packages.

# Module repos

A module of i3cm can live in a repository of its own (for example `i3cm-org/i3cm-tasks`). The kernel's
type compiler `typecat` reads it next to the kernel's own types and produces one `catalog.json`.

## Limits

For module code: an order of module code (operation, hook, schedule) has 10 s (`ORDER_TIMEOUT`,
`module.timeout`; at the end of an explicit transaction each hook has 10 s from its own start), chains of hooks and calls end at depth 16 (`module.depth`), paths in filters have at
most 3 steps (`MAX_RIGHTS_STEPS`). Content module code reads or hands over (`content`, `text`,
`upload`, `put-upload`) is at most 16 MiB (`MAX_MODULE_CONTENT`, `module.content_too_large`), at
most 200 new uploads per order (`MAX_ORDER_PUT_UPLOADS`). The `report` of a lifecycle hook is
kept up to 16 KiB serialized (`MAX_HOOK_REPORT`, see [hook reports](#hook-reports)). Contents
written as base64 are not limited yet; use `put-upload`. All limits of the API with value, reason
and error: [api.md](api.md#limits).

Each call of module code leaves a line `module call` in the kernel's log with its duration
(`duration_ms`) and outcome, at `info` from 1 s on (`I3CM_MODULE_CALL_LOG_MS`, see
[configuration.md](../operator/configuration.md)), so an operator sees which operations and hooks
come close to the deadline. Arguments and answers are never logged.

Module code has no network access: the kernel offers no `wasi:http`, and the WASI socket
interfaces refuse every address and every name lookup. It reaches the outside only through the
host functions of its connection.

## Layout

```
<repo>/
  i3cm/
    module.ts          name, required modules, rooms, profiles
    types/*.ts         type classes (see types.md)
    aspects/*.ts       aspects (views)
    i18n/de.ftl        display texts, one file per language
    i18n/en.ftl
    ui/<ns>.html       <template> elements for the UI frame (see ui.md)
    ui/icons/*.svg     icons of the default views (see types.md), nothing else in this directory
  ops/                 code for operations, hooks and schedules (WebAssembly component)
```

Files may sit in any subdirectory below `i3cm/`; a file belongs to the nearest directory above it that
holds a `module.ts`. The repository is recognised by `i3cm/module.ts`.

## Imports

Module sources import the kernel through two fixed names; no copy of the kernel is needed in the module
repo:

```ts
import { ns, indexed, Ref, LocalDate, aspect } from "@i3cm/lib";   // notation: value types, decorators, aspect()
import { Person } from "@i3cm/base";                                 // types of the base module
```

```ts
// i3cm/module.ts
import type { ProfileDef } from "@i3cm/lib";
export const module = { name: "demo", requires: ["base"] };
export const rooms: string[] = ["demo"];
export const profiles: ProfileDef[] = [];
```

Every name in `requires` must be a module that is part of the same build (the kernel's `base` or
another module repo given to `typecat`); otherwise `typecat` stops with `typecat.unknown_module`. A
module name given twice stops with `typecat.duplicate_module`.

### Rooms, the park room and profiles

`rooms` declares the module's rooms as paths: `"desk"` lies under the root, `"desk/archive"` under
`desk`. A path's parent must be declared too (`rooms.bad_path`). The module sync creates missing
rooms, parents first.

Every module also gets a park room, a room outside the tree under the root, for what the module
keeps for itself (templates, data of its own). Rooms below it are declared with the prefix `park/`
(`"park/templates"`). `park` names the types that may lie there besides rooms, groups,
memberships and assignments; they belong to the module itself or to a module in `requires`
(`park.bad_type`):

```ts
export const rooms: string[] = ["desk", "desk/archive", "park/templates"];
export const park = { types: ["demo:Template"] };
```

Only the module writes in its park room: its carrier (module code with `impersonate`) and the
module sync. Creating or placing there is `park.write_reserved` for everyone else, also for a
tenant administrator; writing an existing object there is `object.not_found` for anyone who
cannot read it, as for an unknown id. Another type is `park.type_not_allowed`; nothing is placed or moved across the boundary between the park
room and the tree (`room.park_boundary`). Neither the guardian role nor rights at the root reach
the park room; tenant administrators look in through `GET /v1/park/{module}/objects`. `base:admin`
has one explicit right there: read on the module records in the park room of `base`
([types](types.md#module-records)). The sync
assigns each carrier's profiles at the park room as well, so a carrier's rights act there.

A right in a profile names its room as `"root"`, a declared path, `"park"` (or a path under it), or
a room of a module in `requires`. A right without `room` has no fixed room: it acts only at the
room where its profile is assigned. `assign` says who a profile is meant for: `"person"` (the
default), `"account"` (drones, workers, carriers) or `"data"` (assigned by module code from data,
not by hand); any other value is `profile.bad_assign`. It is a hint for user interfaces (the
generic user administration is to offer only `person` profiles); the kernel does not check it
when a profile is assigned. A module's profile does not include `base:self`, the person's own
profile, and its carriers do not hold it (`profile.reserved`).

Rights on rooms and folders: a right never names `base:Structure` (`rights.structure_type`); the
name of a room follows the right on `base:Room`, the name of a folder the right on its folder part.
A right on one of the module's folder types (a type that derives from `base:Folder`, see
[folder types](types.md#structures-and-folders)) covers the `base:Folder` part of its folders as
well: reading and writing `items` and `parent`, renaming, and one level down the folder part of
the compartments and sub-folders of folders that carry the type (never of another module's
folders in the same room); deeper levels need a right on `base:Folder` or the folder type there. A profile that opens the module's binders therefore
names the folder type alone; `base:Folder` reaches every folder in the room, whatever its type. A
block on `base:Folder` or on the folder type stops either.

### Settings, configuration and color

A module declares at most one subtype of `base:PersonSettings` (what each person sets for the
module, `settings.multiple` for a second) and at most one of `base:ModuleConfig` (the module's
configuration in the tenant, `config.multiple`); see [types](types.md#settings-and-configuration)
and the [API](api.md#settings-of-a-person).

Module code reads the settings of the person who made the request with `person-settings()`
(0.10.0, [module code](#module-code-webassembly)): those of its own module only. Its handles also
read them like any object, and only those of its own module: in an order of the person (an
operation the person runs, a hook in the person's order) a handle reads the person's settings of
its module, never those of other modules, and hooks of a module do not run on other modules'
settings. This holds per module, however the code was reached: a module that another module's
code calls (`call`, `call-data`) or whose hook runs inside another module's order reads the
person's settings of its own module, as when the person calls it directly. Settings lie only in
the person's own room (`settings.not_personal` elsewhere), so no ordinary object gets them (none
can be made any more; one from an earlier version keeps them); were one to, only that facet would
be left out; the hooks of the modules of its other types would run on it as on any object. A
carrier's handle (after `impersonate`, in schedules) does not reach the personal room. A hook on
the settings type sees the values of the order it runs in
(`PUT /v1/settings/{module}` runs the module's hooks).

The configuration lies in a room the module declares under the root (not in its park room, where
only the module's carrier writes); an `activate` hook may create it. It is an ordinary object:
tenant administrators and rights at the root reach it, and the module's profiles say who else
reads or writes it. Name both types in such a profile, the module's subtype and
`base:ModuleConfig` (`types: ["demo:Config", "base:ModuleConfig"]`): a right covers only the part
of the type it names, and `colorScheme` belongs to the `base:ModuleConfig` part. Module code reads
the configuration like any other object, with the rights of its handle. The kernel does not check
what `colorScheme` points to. A module that wants a particular kind of target checks it in a
`before` hook on linking `colorScheme` of its configuration type, as the example module does
(`{ type: "example:Config", on: "link", end: "colorScheme", phase: "before", op: "checkScheme" }`).

```ts
export const color = { start: 7 };
```

`color.start` is the number in the color scheme the module starts at, an integer from 0
(`color.bad_start` otherwise); without it 0. The kernel does not check it against the length of a
scheme: after the scheme's last number the colors go on at 0. The catalog carries `color` when the
module names it; `GET /v1/modules` and the host function `modules` (WIT 0.12.0) give it as
`{"start": n}` when the module names it and as `null` when it does not (the default, 0).

### Placement rules

`placements` lets the kernel put objects into rooms, or hang a room under another one, while a
trigger holds. The kernel evaluates the rules at the end of every order, after the operations and
their hooks and before the `commit` hooks, acting as the module's first carrier. A module with
placement rules must declare a carrier (`carriers`); without one, orders that touch objects of a
rule's type fail with `module.no_carrier`.

```ts
export const placements = [
  // a document lies in the room of its project (one step over a reference)
  { name: "docsAtProject", type: "demo:Doc", on: "project", action: "place", target: "project.room", fallback: "@demo" },
  // a state is a room
  { name: "activeTemplate", type: "demo:Template", on: "status", is: ["active"], action: "place", target: "@demo/active", fallback: "@demo" },
  // the room of an archived project hangs under the archive
  { name: "archive", type: "demo:Project", on: "status", is: ["archived"], action: "reparent", room: "room", target: "@demo/archive", fallback: "@demo" },
];
```

| Field | Meaning |
|---|---|
| `name` | name of the rule, unique in the module, without `:`; its placements have the origin `rule:<module>:<name>` |
| `type` | type of the objects the rule looks at (also a type of another module) |
| `on` | the trigger: an attribute or a data end of the type |
| `is` | only with an attribute: the values at which the rule holds; without `is` it holds once the attribute is set |
| `action` | `place` (put the object into the target room) or `reparent` (hang the room at the end `room` under the target room) |
| `target` | `@path` (a room the module declares in `rooms`, or `park`), `end` (a data end of the object on `base:Room`) or `end.end2` (one step over a data end, there a data end on `base:Room`; `end2` belongs to the type `end` reaches or a supertype, or else to a type of the rule's module attached to the object reached: one joined to that type by `@requires`, `@requiresAll`, `@imprintsOn` or `@brings`, or a subtype of it, any type of the module when `end` reaches `AnyObject`. Several such types with an end of that name are refused with reason `path.ambiguous`) |
| `room` | only `reparent`: the data end of the object on the room to hang |
| `leave` | only `place`: an expression like `target`. While the rule holds, the kernel ends the object's ordinary placement in that room (not one from a rule or a whole); it does not put it back when the rule stops holding. The carrier needs `remove` there |
| `fallback` | `@path`: where the object goes when the rule's placement would be its last one, and where a `reparent` room goes when the rule no longer holds; required unless `on` is a reference with a minimum of 1 (an attribute trigger always needs one) |

* Which objects: those the order wrote or created, those at a lookup end of a link it made or
  ended, those holding a placement of a rule (they may have lost the rule's type), and, for a rule
  with `end.end2`, every object reaching an object whose `end2` the order linked or unlinked, or
  that it deleted. A plain write of that far object (its title) evaluates nothing.
* While the rule holds, the kernel computes the rule's rooms for the object and brings the
  placements of the rule's origin to exactly that set; once it no longer holds, it takes back
  exactly these placements. Two rules into the same room keep it while one of them holds. The
  last placement of an object goes to the fallback room as an ordinary placement (not the rule's:
  it stays when the rule holds again, and whoever has `remove` there may end it); without a
  fallback the order fails with `placement.last_room`.
* A reached object without the type of `end2` (for an end of an attached type: an object that
  does not carry that type) is passed over; one with it but without a room there fails the order
  with `placement.no_target`. If objects are reached but none carries the type, the rule counts
  as not holding, as without the link: it takes back its placements and the last one goes to the
  fallback room. Example: `{ type: "tasks:Task", on: "assignees", target: "assignees.taskRoom",
  fallback: "@tasks" }` with `taskRoom` on `tasks:Tray`, a type of the module attached to accounts
  and groups (`@requires(Account, Group)`); a task given to an account without a tray stays where
  it lies or falls back.
* The carrier needs `place` in the target room on `*` or on one original type of the object it may
  read (a type the object has carried since its creation; types another module attached later,
  facets and failure types go along without a right, see
  [Deleting, freezing and moving a whole](api.md#deleting-freezing-and-moving-a-whole)) and read
  on the object; for `leave` also `remove` there by the same rule; for `reparent` read on the
  object and `remove` and `place` on `base:Room`. A missing right fails the order with
  `placement.denied` (`rule`, `art`, `room`).
  Nothing crosses the park boundary (`room.park_boundary`). A rule passes over an object in a
  person's own room (settings), and a `reparent` rule a room there: it neither places nor moves
  it, the object stays private, and the order goes on (also in the rules run of a module update).
  Explicit `place` and `move` there still answer `room.park_boundary`. A room never hangs under itself
  (`room.cycle`). A target in a park room whose module does not keep the type fails with
  `park.type_not_allowed`, a declared room missing in the tenant with `room.unknown`. These errors
  (409) leave out a `room` or `id` the caller may not read.
* Rules run once per order, over what the operations and their hooks wrote: what one rule writes
  does not trigger other rules in the same order (the next order that writes the object does).
  Hooks of phase `before` and `after` do not see the rules' placements; `commit` hooks see the end
  state with them.
* A placement of a rule belongs to the rule: `remove` on it answers `placement.owned` (`rule`).
  Placements of rules run no hooks. The order's result counts what rules and parts following
  their wholes placed or took out in `movements` (left out when none).

### Assurances

`assurances` state what must hold for every object of a type; the kernel checks them at the end
of each order for what it touched, and over the whole stock in a rules run:

```ts
export const assurances = [
  // the contracts room lies inside the project's room
  { name: "contractsInside", per: "demo:Project", room: "room", requires: "contracts" },
  // nobody who holds `guest` in the project reaches its contracts room
  { name: "guestNoContracts", per: "demo:Project", room: "room", profile: "guest", excludes: "contracts" },
];
```

* `per` and `room`: the assurance holds per object of `per`; `room` is its data end on its room.
  An object without a room at `room` is not checked.
* An assurance has either `requires`, or `profile` with `excludes`, never both
  (`assurance.bad_reference`); `profile` is a profile of the module itself (`guest` or
  `demo:guest`).
* `requires`: every room at that end lies in the subtree of the object's room.
* `profile` with `excludes`: let R be the object's room and E a room at `excludes`. No account may
  both hold `profile` at R or below it, and hold any profile of the declaring module in the circle
  of E: at E, below E, or at an ancestor of E up to and including the topmost room the module
  declares on that way (with rooms `projects` and `projects/archive`, an assignment at `projects`
  counts for a project under the archive); the root never counts, and without a declared room on
  the way every ancestor below the root counts. An account holds a profile directly or as a member
  of a group (transitively). Only assignments count, not the rights a profile gives: a profile
  that grants nothing in E still reaches E. An assignment with `profileRooms` counts at the fixed
  rooms of its profile's rights. Profiles of other modules and of `base` (administrators) do not
  count. Since R usually lies above E, assigning `profile` at R itself reaches E and breaks the
  assurance: assign it at a room inside R beside E (a "public" room of the project).
* The kernel checks an object when the order created it or linked or unlinked one of the
  assurance's ends on it, and the objects whose room lies in or above a room the order hung
  elsewhere, at which it wrote an assignment, or at which a group whose members it changed (or a
  group above it) holds assignments. A room whose attributes alone changed counts for nothing.
  Such orders take the tenant's room tree lock, so two orders that only together break an
  assurance never both commit. A broken assurance fails the order with `assurance.violated`
  (409; `assurance`, `room`, `id`, `reason`: `requires` or `excludes`; `room` and `id` only when
  the caller may read them). `POST /v1/assignments` and the rules run check them too.

### Room ends

The ends a rule or assurance reads rooms from (`end` and `end2` of `target` and `leave`, `room`,
and `room`, `requires`, `excludes` of an assurance) are room ends: only the declaring module's
code acting as one of its carriers (an operation with `impersonates`, using `impersonate(...)`, a
schedule of the module), the kernel's own rules run, or the operator's repair links or unlinks
them. An order through the API, also with a token of a carrier's account (the kernel issues none:
`token.carrier_refused`), an operation or hook of the module in the caller's identity, the
carrier of another module, a tenant administrator: all get `placement.end_reserved` (409, `rule`
or `assurance`, `end`), also when creating the object and for a room of the same order. Deleting
the room such an end points at counts as unlinking. The first end of `end.end2` is no room end.
The ends are reserved per reference, for every object that links it. While the declaring module
is not active in a tenant, its rules do not run there and its room ends are not reserved. A
module with room ends offers operations that set them as its carrier ("create project", "assign
room"); the trigger of a rule (a status) stays writable for users. An operator repairs a wrong
room end with `i3cm-server repair room-end` (docs/operator/tenants-and-modules.md).

### Changed rules

A tenant records a hash of the rules, assurances and rooms of the module it applied
(`rulesHash` on the module's `base:Module`, written only when a rules run is done). Every change
of `placements`, `assurances` or `rooms`, also a rename or a new order of the entries, makes the
next sync run the module's rules over the whole stock of each tenant, in batches of 1,000
objects, each its own order as the carrier: first it takes back placements of rules that no
longer hold or no longer exist, then it writes those of the new rules, then it checks the
assurances. A renamed rule takes back its placements and writes them anew under its new origin. A
version that drops all its rules and assurances gets such a run too: it takes their placements
back (an object's last one stays as an ordinary placement). On activation the rules run once over
what the tenant has, at the end of the activation, not per object.

Until the run of a tenant is done, the module's operations, its hooks in others' orders, and
writers of its types and of the types its rules look at (`type`, and the type of the far object
of `end.end2`, also of another module) answer `module.upgrade_pending` there, and its schedules
wait; reads go on. Orders that change rooms or rights meanwhile are checked against the module's
new assurances, so the run misses nothing. The tenant's sync record stays incomplete until the
run is done: a run cut short (a stop, a failed batch) starts over at the next start or retry.
When a tenant's stock breaks an assurance, the module stays held in that tenant
(`module.assurance_failed` in the sync's result, with the `assurance.violated` under `cause`)
without holding up the next tenant; the next sync tries again.

typecat checks the rules, and the server refuses a module with the same errors when it loads:
`placement.bad_name` (a name that is empty, repeated in the module or contains `:`),
`placement.trigger_not_datum`, `placement.bad_target` (params `field`, `reason`: unknown type or
end, a lookup end, an end not on `base:Room`, more than one step, an `@path` the module does not
declare, `room` missing on `reparent` or given on `place`, `leave` on `reparent`, rooms of the park
and of the tree in one rule), `placement.no_fallback`, `assurance.bad_reference`. typecat also
reports `assurance.broken_by_profile` (the profile of `excludes` is held by a carrier or has
rights at a fixed room) and `assurance.broken_by_rule` (a `place` rule whose `target` is the
excluded end places objects the profile reads there; other paths into the room are found only at
run time), and the warnings `placement.into_block`, `placement.no_carrier_right` and
`profile.user_moves` (a profile no carrier holds that places, removes or freezes).

## Building against the kernel

With a checkout of the kernel (`i3cm-org/i3cm-base`) at `$KERNEL`:

```sh
cd $KERNEL/tools/typecat && npm ci            # once
cd $KERNEL
node tools/typecat/typecat.mjs types --module /path/to/i3cm-tasks --out catalog.json
# several modules: repeat --module, or
I3CM_MODULES=/path/to/i3cm-dms:/path/to/i3cm-mail make catalog
```

Without `--out` the catalog goes to stdout, which is handy for a quick check. Errors come as JSON on
stderr (`error_id`, `description`, `params`) with exit code 2; TypeScript errors name the file and line.

A module this one depends on (mail needs dms) need not be checked out. `--module` also takes the
module's published package or its registry entry:

```sh
node tools/typecat/typecat.mjs types --module dms-0.4.2.tar.gz --module /path/to/i3cm-mail --out catalog.json
node tools/typecat/typecat.mjs types --module dms-0.4.2.json   --module /path/to/i3cm-mail --out catalog.json
```

* `dms-0.4.2.tar.gz` is the package `pack` writes (see [Packaging and signing](#packaging-and-signing)).
* `dms-0.4.2.json` is its registry entry. It names the package (`file`, beside the entry) and its
  SHA-256; a package with another checksum is refused (`typecat.package_checksum`).
* Every file of the package is checked against the package's `SHA256SUMS`
  (`typecat.package_checksum`). `SHA256SUMS` lies inside the package, so it shows damage, not
  origin: pin a bare `.tar.gz` by its checksum yourself (or check its signature), or give the
  registry entry.
* The package's sources (`src/`, the module's `i3cm/` directory) are unpacked for each run into a
  new private temporary directory and used like a repo. `@i3cm/<name>` imports work
  too, if the package holds an `index.ts` (see [Importing other modules](#importing-other-modules)).
* A file that is no complete package, or a package without `SHA256SUMS` or without sources, is
  refused with `typecat.bad_package`. Packages written by earlier versions of `pack` have no
  `src/` and cannot be used this way; pack them again or give the repo.

`pack` takes the same values for its `--module`.

The UI templates of all modules, and their browser code translated per file into `<dir>/<ns>/`, are
written with `--ui-out` (see [ui.md](ui.md), "Code of a module in the browser"):

```sh
node tools/typecat/typecat.mjs types --module /path/to/i3cm-mail --out catalog.json --ui-out ui/modules
```

The server reads `catalog.json` as before (`I3CM_CATALOG`); the UI frame loads `modules/<ns>.html` and,
if the module has browser code, `modules/<ns>/<ns>.js` for every active module.

## Editor support

For type checking in an editor, a module repo may carry a `tsconfig.json` that points the two names at a
kernel checkout:

```json
{
  "compilerOptions": {
    "target": "ES2022", "module": "ES2022", "moduleResolution": "Bundler",
    "experimentalDecorators": true, "strict": true, "noEmit": true, "skipLibCheck": true,
    "paths": {
      "@i3cm/lib": ["../i3cm-base/types/lib/index.ts"],
      "@i3cm/base": ["../i3cm-base/types/base/index.ts"]
    }
  },
  "include": ["i3cm/**/*.ts"]
}
```

`typecat` does not read this file; it sets the two names itself.

An example module is `examples/example-module` (types, texts, operations, hooks and module code).

## Importing other modules

Besides `@i3cm/lib` and `@i3cm/base`, the types of every module given in the same run are
importable as `@i3cm/<module>` if the module has an `i3cm/index.ts` (or `i3cm/types/index.ts`)
that re-exports them, e.g. `import { Document } from "@i3cm/dms"`.

## Names shared with other modules

A filter, a hook or module code names attributes and reference ends without their type. Several
types an object can carry may declare the same name: a module's facet and a type another module
attaches to the same host may both have an attribute `outcome` or an end `account`. Such a bare
name means the one of the module that writes it:

1. the module's own types (those it declares, and the types they extend), else
2. the types of the base, else
3. it is ambiguous: `path.ambiguous` (400).

Who writes it: for a named filter, an aspect `where`, a placement rule or assurance, a rights
path or condition or a link hook of the catalog the module that declares it; for module code
(`get`, `ends`, `query` and its paths, and an `unlink` by `end` in `order`) the module whose code
runs; for a query over HTTP (a list's `where`, `query`) the module of its entry type. So a module
loads and its names keep their meaning when another module, installed later, brings a type with
the same name. A module's own types that clash among themselves stay ambiguous
(`path.ambiguous` at load). A link hook fires only for the reference its end resolves to, not
for another module's end of the same name.

A placement rule or assurance whose end stays ambiguous (neither its module nor the base
declares the end, and two references of other modules do on the rule's type) is refused with the
rule's own error (`placement.trigger_not_datum`, `placement.bad_target`,
`assurance.bad_reference`), its `reason` starting with `path.ambiguous`: the module is refused
when installed and not loaded at a start. Earlier versions took the first end silently.

The paths of an aspect (its levels and columns) are not resolved for the aspect's module: they
are read as the caller reads the object. A view over an object where several references have an
end of the name answers 400 `path.ambiguous`, as the read of that end over HTTP does. Only
whether a sort column is numeric is decided for the aspect's module (a column whose end stays
ambiguous sorts as text).

Reads of an object's ends over HTTP name no module (unlike a query, they have no entry type):
where several references of an object have an end of the name, `GET /v1/objects/{id}/ends/{end}`
answers 400 `path.ambiguous` (params `end`, `references`), and the references of the object
(`POST /v1/objects/batch` with `references`) leave that end out and list it in
`referencesAmbiguous`, only where the caller reads one of the types that declare such an end at
the object. Writing over HTTP names the reference (`"reference": "<module>:<Type>.<end>"`); a bare
end there is `path.ambiguous` (400). Module code writes the end it reads: an `unlink` with a
bare `end` means the module's own end. A module end named like an end of `base:clonedFrom` still
hides the kernel's at its own type.

## Pages

A module declares its browser pages in `module.ts`, each for one level. The server lists the pages
a caller may see (`GET /v1/ui/pages`, [api.md](api.md#pages-of-the-user-interface)); the browser
frame only places them ([ui.md](ui.md)).

```ts
// i3cm/module.ts
import type { PageDef } from "@i3cm/lib";
export const pages: PageDef[] = [
  { name: "main", level: "work", title: "Mail", titleKey: "demo-page-main", icon: "mail.svg" },
  { name: "preferences", level: "self", title: "Preferences" },
  { name: "people", level: "useradmin", title: "People", requires: { profiles: ["clerk"] } },
  { name: "setup", level: "moduleadmin", title: "Setup",
    requires: { may: { art: "write", type: "demo:Config", room: "demo" } } },
  { name: "health", level: "operator", title: "Health" },
];
```

* `name`: `[a-z][a-z0-9-]*`, unique in the module; `admin`, `devices`, `modules`, `drones`,
  `profiles`, `module` and `invite-agent` are kept for the frame's own pages.
* `level`: `work` (the module's users), `self` (every person, for themselves), `useradmin`,
  `moduleadmin`, `tenantadmin` (tenant administrators only, whatever `requires` says; without
  `requires` every tenant administrator, also one who does not use the module) or `operator` (the
  instance operator; declared and listed, never shown in a tenant). A level is where the frame
  places a page and whom it is meant for, not a right: a `useradmin` or `moduleadmin` page without
  `requires` is listed for everyone who sees the module, so give such pages a `requires`.
* `title`, and optionally `titleKey`: a text of the module's `.ftl` files that gives the title in
  the caller's language (English where the language lacks it, `title` where no file has it). The
  text `<module>-module-title` names the module beside its pages (default: the module's name).
* `icon`: an SVG file of the module's `ui/icons/` (checked like the icons of default views,
  [types.md](types.md)). A `work` page needs one: it is the page's row in the sidebar. Other
  levels may carry one. `GET /v1/ui/pages` gives it as the address the file is served at.
* `requires` (optional): who sees the page; every condition given must hold, and at least one
  must be given (an empty `requires` is refused). `profiles`: the caller holds any of them (own
  profiles unqualified), directly or through `includes`, at any room;
  this is visibility, not a right, so a narrower condition takes `may`. Only profiles the caller
  actually holds count, as for its rights: none of a module that is not loaded, none that gives
  nothing. Guardians and tenant administrators pass `profiles` without holding any of them;
  drones and agents a person invited do not, they need one of the profiles. The exception is only for
  `profiles`: `may` and `tenantAdmin` are checked for them as for everyone (a guardian passes
  every `may` through its rights, a tenant administrator who is no guardian only those its rights
  give). `may`: the caller has
  `art` (one art, not `*`) on `type` at `room` (`root` or a room of the module). Profiles and
  types are those of the module itself, of `base` or of a module it lists in `requires`, so a page
  never outlives a module that is left out. `tenantAdmin: true`: tenant
  administrators only. Operator pages take no `requires`. Without `requires` a page is listed for
  every caller who sees the module: it is active, and the caller is a guardian, holds one of its
  profiles, reads the entry type of one of its aspects, or reads one of its rooms.

The body of a page is a template in the module's template file `ui/<ns>.html`:
`<template data-page="<ns>" data-name="<name>">`; a template without `data-name` is the page `main`.
Within a level a module's pages are listed in the order the module declares them; a module with
`work` pages declares one named `main`, which the link to the module (`#p=<ns>`) opens.
Operator pages have no template: the operator page loads no module code. A page is never a
secret (the template file is public); the server still checks every request the page makes.

A module that declares no `pages` keeps its single tool page: its template without `data-name` is
listed as the page `main` at the level `work`, titled by `data-title-key` or `data-title`, for
every signed-in account (drones included) while the module is active and brings aspects or browser
code. Declaring `pages` changes who sees the module's pages: from then on they follow the rules
above (a page without `requires` for those who see the module). The server reads the template files for
this once, when it first lists pages after a start; a changed template file counts after the next
start, as an installation does. A module that declares only an operator page declares pages: its
tool page is no longer listed.

`typecat` checks the pages and stops with `page.name` (malformed, duplicate or reserved),
`page.unknown_level`, `page.title_missing` (no title, or a `titleKey` no `.ftl` file of the module
defines), `page.operator_requires`, `page.requires_empty` (a `requires` without any condition),
`page.requires_unknown` (an unknown profile, type, art or field of `requires`), `page.bad_art`
(`*` as the art of `may`), `page.not_required` (a profile or type of a module the module does not
require), `page.foreign_room` (a room other than `root` or the module's), `page.unknown_field` and
`page.no_template` (a page other than an operator page without its template), `page.no_icon` (a
`work` page without `icon`) and `icon.missing` (an `icon` that is no checked file of the module's
`ui/icons/`). A template with
`data-name` that no page declares is the warning `page.undeclared_template` of `typecat check`, and
`work` pages without one named `main` the warning `page.no_main`. The server checks the names,
levels, titles and `requires` of the pages again when it loads a module (not the templates, not
`titleKey`, not `icon` and not unknown fields of a page; a module is never refused for a missing
icon): a module whose pages fail is left out with the error
(`GET /v1/modules`, `loadError`), the others load. An unknown field in `requires` or `may`, or an
unknown art, does not parse: the module part is refused as malformed.

## Module code (WebAssembly)

Operations and hooks are a WebAssembly component (`wasm32-wasip2`) built from the module's `ops/`
directory against the kernel's WIT world `i3cm:module` (`wit/module.wit`): the module exports
`run(conn, op, params) -> result<string, string>`; the kernel hands it a `connection` with `me`,
`get`, `query`, `ends`, `order`, `call`, `impersonate`, `rooms`, `content`, `text`, `upload`,
`put-upload` and, since 0.7.0, `call-data`, `run-worker` and `aspect-data`. One order is one database transaction;
writes go in immediately, any error or trap aborts the whole order; every order has a deadline of
10 s for its module code; a hook that runs into it answers `module.timeout` (400), as an
operation does. At the end of an explicit transaction each hook gets the 10 s from its own start:
applying the transaction is the kernel's work and does not count against them. The module code
of one end (all its hooks together, counting only the time they run) has at most 5 min
(`END_TIMEOUT`), and an end that module code calls does not run past that code's own deadline.
The kernel's own work of the end (applying the transaction, filter memberships, settling, the
placement rules) may take the time that was left until the transaction's deadline when the end
started, checked after each step (a running step is not interrupted); past it, the end stops and
the transaction is aborted as expired (`tx.expired`, see
[Explicit transactions](transactions.md#deadlines-and-rollback)).
The deadline covers the database work module code causes as well: each statement a host function
runs for it (a `query`, a slow named filter, a write waiting for a row lock) may take at most the
time the code had left when it was called (never more than a `statement_timeout` the database or
role sets); a statement still running then is cancelled and the order ends with `module.timeout`
(400) and is rolled back, as when the code itself runs into the deadline. The bound is per
statement, so a host call that runs many statements can end somewhat after the deadline. The
database transactions module code starts beside the order for its own requests (an `order` naming
an explicit transaction, `begin-transaction`, `transaction-lock`, `transactions`, `fail`; see
[Explicit transactions in module code](#explicit-transactions-in-module-code)) are bounded the same
way: each statement inside such a transaction may take at most the time the code had left when the
transaction began, so one with several statements can also end somewhat after the deadline. The
short reads before it (the transaction's owner and state, the list of `transactions`) are not
bounded. The kernel's own work is not bounded this way: neither an end (`end-transaction`:
applying, checks, lock waits; a lock it does not get still answers `order.retry`, the hooks it
runs have their own deadline as above) nor a rollback (`rollback-transaction`, and the abort of a
transaction after a failed request), which always finish.
Everything a handle reads or writes is checked against the rights of its identity.

Within one frame of module code (one operation, hook or call), the kernel keeps the raw rows that
`get`, `get-with`, `ends` and `query` read (an object's types, placements, object row,
attributes, texts, content details and hidden state; at most about 10,000 entries, an object
counting once per type part, past that it starts anew) until the frame calls a host function
other than these, `blockers` or `me`, or ends, and reads the targets of a page of `query`, of
`ends` and of the references of `get` in a few statements for all of them; the rights of the
handle are checked on every read as before, against the kept placements and hidden state.
Reading the same objects again before writing is cheap, and a read after any other host call
(`order`, `call`, `impersonate`, …) reads anew. Reads are no snapshot: a repeated `get`,
`get-with` or `query` may answer an object's attributes, types, placements and texts as first
read, while its `references`, `ends` and the objects a `query` finds are read anew, so another
order's commit in between can show in one and not the other. A second `blockers` on the same
handle with the same ids, with only `get`, `get-with`, `ends`, `query` or `me` in between,
answers from the first.

`i3cm scaffold ops --lang rust` writes a frame for `ops/` with one branch per operation declared
in `i3cm/module.ts` (see tools.md, Scaffolds).

| Function | What it does |
|---|---|
| `get(id)` | the object as JSON (readable parts only), with `references`: `{<end>: [id, …]}` for the filled reference ends, readable targets only, at most 100 per end; ends with more are listed in `referencesTruncated`. An end name several types of the object declare is the module's own ([Names shared with other modules](#names-shared-with-other-modules)); one still ambiguous is left out and listed in `referencesAmbiguous`. An object the open order deleted (and that existed before it) answers as it was before the order, marked `"deleted": true`, with `references` as its links are now (see the hooks on `delete` below), for a module that names `minKernel` 0.13.0-beta.2 or later only; for other modules, and any other deleted object, it is `object.not_found`. A write-protected object carries `protectedBy` as `GET /v1/objects/{id}` answers it (feature `object-protected-by`) |
| `query(type, filter)` | `filter` with the keys `where`, `after`, `limit`, `references`, `room`: objects matching an expression in the language of an aspect's `where` (`now()`, `today()`, `%me`, date arithmetic, names of the host type; without `where` all readable objects), readable ones only, ordered by id, paged by key (`limit` 100 by default, at most 500, at least 1); answers `{"items": [...], "next": "<id>" \| null}`; another key beside them is `query.bad_filter`. `room` (a room id, kernel feature `query-room`) keeps only objects placed in that room (of their own, by a rule or through their whole), read from the room's placements without going over the rest of its content: `query("base:Assignment", {"room": r, "references": true})` gives the assignments at room `r` with holder, profile and origin. A room the caller cannot read, or none with that id, finds nothing (as a room without such objects); a `room` that is no id is `query.bad_filter`. A `where` that is one named filter of the catalog alone (`"@ns:name"`, or `"@name"` of the type's module) may follow references as the catalog declares it; any other expression may not (`query.path_not_allowed`), also when it combines a named filter with other terms. `{"equals": {"<attr>": value, …}}`: own attributes equal to the given values, at most 200, as an array, without paging (with `limit` or `after`: `query.bad_filter`). A map of attribute values alone is the older form of `equals`; an attribute named `where`, `after`, `limit`, `references` or `room` is compared only under `equals`. `limit` is a whole number (`query.bad_filter` otherwise), clamped to 1 … 500 |
| `get-with(id, options)` | `get` with options as JSON `{"ends": ["<end>", …]}` (0.13.0, added after 0.13.0-beta.4; an empty string is `{}`): `references` names only those ends (each as `get` names it; a name the object does not have is left out), and an empty list gives no `references` at all; without `ends` it answers as `get`. Name only the ends you need: each end costs its targets' read checks. Options that are not such JSON (another key, `ends` not a list of strings) are `module.bad_get_options` |
| `room-protection(room)` | whether a room is protected against writing (0.13.0, added after 0.13.0-beta.5.2, feature `host-room-protection`), as `GET /v1/rooms/{id}` answers it for the handle's identity: `{"id", "protected", "protectedAt", "protectedBy", "_may": {"protect"}}`, `protectedBy` the nearest protected room on its path (the room itself first; [Protected rooms](api.md#protected-rooms)). It reads in the open order, so a `protect` or `unprotect` an earlier `order()` of the run made counts; it writes nothing and works on read-only handles. It answers where the identity reads the room or holds `protect` at it (a module's carrier on the module's own rooms, whose room objects it does not read); a room it neither reads nor may protect, an object that is no room or an unknown id is `room.unknown`, a value that is no id `object.bad_id`. A module compares it with its own status or skips protected rooms in repair work |
| `ends(id, end, offset, limit)` | ids of the readable objects at a reference end, in the end's order, at most 500 per call; also for an object the open order deleted, as `get` reads it (a module naming `minKernel` 0.13.0-beta.2 or later only; others get `object.not_found`) |
| `order(ops)` | operations as in `POST /v1/orders`, applied at once in the open order (the object form `{"ops", "expectVersions", "transaction"}` names an explicit transaction instead, 0.13.0: see [Explicit transactions in module code](#explicit-transactions-in-module-code)); returns `{local name: id, "conflicts": […]}` (a create with the local name `conflicts` is refused with `order.bad_local`); an order with a `clone` adds `"cloned": {local name: {"from", "parts", "omitted"}}` beside `conflicts` (as `cloned` of `POST /v1/orders`), and only there the local name `cloned` is refused with `order.bad_local`. A clone's own `ref` names the clone like the `ref` of a create. Local names (`ref`) belong to the frame that makes them: one run of an operation, a call or a hook. Later `order()` calls of the same frame use them; the caller, the operations it calls and its hooks do not see them (`order.unknown_ref`), and each frame starts with none, so an operation called twice in one order may name its objects the same. Pass ids between frames. `conflicts` lists, without judgement and without a lock, values unique per room (`@uniqueIn`) that objects of this call share with an existing object now: `error_id` (`integrity.not_unique`), `id` of the existing object (if readable), `object` (the one written), `type`, `attribute`, `room`. The check at the end of the order decides: resolve the conflict in a further `order()`, return an error of the module, or leave it and the order fails with `integrity.not_unique`. An empty list promises nothing (concurrent orders are not seen). To run imports into one channel one after another, hold the channel object first (`{"op": "hold", "id": …}`, see api.md, Orders; it needs `write` on one of the object's types): it is locked until the order ends without getting a version. Hold first, before writing anything, and several objects in a fixed order (for example sorted by id): two orders that take the same objects in opposite order wait for each other until the database ends one of them as a deadlock, and an order that already wrote something when a later order committed an object it then holds is refused with `order.retry` |
| `call(op, params)` | an operation of a module (`ns:op`), same order, same identity |
| `call-data(op, params)` | a data source (0.7.0): an operation marked `dataSource: true`, same order, same identity, read only; any other operation is refused with `module.not_data_source` before it runs. Use it to read `ns:…Data` operations of other modules: a wrong name can never reach a writing operation |
| `run-worker(name, task, inputs)` | an installed worker without tools (0.7.0), inside the order. `inputs`: records `{name, object?, ticket?, media-type?}` (0.7.0: `upload?`), objects the identity may read (the role `content` reads the content, another declared name a text) or pickup tickets (read, not used up). Answers JSON with `verdict`, `texts`, `files` (`name`, `mediaType`, `size`, `sha256`, `ticket`: attached in the same order like one from `put-upload`; also as `upload` for 0.7.0 code), `metrics`, `note`, `toolVersion`, `log`, `durationMs`. Limits: the rest of the order's deadline, 256 MiB memory, 16 MiB of outputs, one worker at a time per order, at most `I3CM_WORKER_SLOTS` (4) in a process (`worker.timeout`, `worker.out_of_memory`, `worker.too_large`, `worker.busy`); `worker.needs_tools` for a worker with tools; not on a read-only handle |
| `aspect-data(aspect, node)` | the data of an aspect's object node as raw values with the rights of the view (0.7.0), as `GET /v1/aspects/{a}/data`; reads on the order's connection, so it sees what the open order wrote so far |
| `impersonate(carrier)` | a handle acting as a carrier of this module (`system` or `<ns>:system`), for operations marked for it; a hook's handler is such an operation: a hook may impersonate when the operation its `op` names lists the carrier, also when the hook runs inside another operation. Its `order` attaches a ticket the caller passed in like any order (`"ticket": "tk_…"` in a `content` operation) |
| `rooms()` | the rooms of this module in the tenant as `{path: id}`: the declared paths (`desk`, `desk/archive`) and `park` with the paths under it; module code finds a declared room by its path here |
| `content(id)` | the bytes of an object's content (read right needed) |
| `text(id, text-type)` | a text of an object |
| `upload(ticket)` | the bytes of a pickup ticket (`tk_…`) without using it up, e.g. one a client handed to an operation |
| `content-ticket(id)` | a fresh pickup ticket for the content of an object the identity may read (0.8.0); it is created in the open order, so an `order` in the same call naming another transaction than the one the call runs in cannot use it yet (409 `ticket.invalid`, see [transactions.md](transactions.md#tickets)) |
| `room-children(room, limit, cursor)` | what lies directly in a room and the identity may read: `{"objects": [{"id", "types"}], "rooms": [{"id"}], "roomsMore", "next"}`; at most `limit` (1 to 500, else `value.out_of_range`) objects per call, pass `next` (opaque) as `cursor` (a page can be shorter and still carry `next`); child rooms only under `rooms`, with the first page, at most 500 (`roomsMore` when there are more) (0.6.6) |
| `person-settings()` | the settings of the person who made the request, for the calling module only (0.10.0): JSON `{"module", "type", "id", "version", "values"}` as `GET /v1/settings/{module}` answers (`id` null, `version` 0 and `values` `{}` before the person first wrote them), read on the order's connection with the handle's rights. Errors: `settings.not_person` (409) when the handle's account is no person (an agent, a drone, a carrier after `impersonate`), `settings.not_requested` (409) when the code does not run in a request of the person (schedules, generators), `settings.no_type` (404) when the module declares no settings |
| `qr(request)` | a QR code as SVG (0.10.0), as `POST /v1/qr`: `request` is JSON with exactly one of `{"text", "ecLevel"?}` and `{"girocode": {"name", "iban", "bic"?, "amount"?, "purpose"?, "reference"?, "remittance"?, "info"?}}` (a SEPA credit transfer, EPC069-12), the answer the SVG. Reads and writes nothing, needs no right; errors as the route (`qr.bad_iban`, `qr.bad_amount`, `qr.too_large`, …; a request over 16 KiB is `qr.too_large`); fields, limits and errors in [QR codes](api.md#qr-codes) |
| `search(request)` | full-text search (0.9.0) with the rights of the handle, as `GET /v1/search`: `request` is JSON `{"q", "types": [...], "room", "where", "cfg", "limit", "after", "prefix", "all"}` (only `q` is needed), the answer the JSON of the route with the marker of the next page in `next` (pass it as `after`). Unlike the route, module code finds the types without a default view too (`all` is `true` unless it sends `false`), and its hits carry no `defaultViews`. The index holds committed writes: what the open order wrote is found only after its commit. Errors as the route (`search.missing_query`, `value.out_of_range`, …; `search.bad_request` for a request that is not JSON) |
| `put-upload(data)` | stores bytes and returns a pickup ticket; an `order` attaches it with `{"op": "content", "id": …, "mediaType": …, "filename": …, "ticket": "tk_…"}`; not on a read-only handle |
| `create-agent-account(name, room)` | an agent account for the person who asks (0.11.0), on a handle of a carrier of the module: `base:AgentAccount` with login `agent:<12 hex>`, `purpose` `name` (1 to 100 characters, no control characters; `agent.bad_name` otherwise), `origin` `module:<module>`, that person its `sponsor`, no assignment; it lies in `room`, a declared room of the module that is not a park room (its path or its id) or a room below one (its id); `agent.bad_room` otherwise. A person sponsors at most 20 accounts of one module, switched-off ones included and deleted ones not (`agent.module_limit`). Answers the account's id. See [Agent accounts of a module](#agent-accounts-of-a-module) |
| `issue-redeem-code(account, ttl-minutes)` | a redemption code for an agent account of the module (0.11.0), for its sponsor only, inside an operation marked `secretResult` that the request started: JSON `{"invitation", "secret", "expires"}`; `ttl-minutes` 1 to 60. The code is redeemed once at `POST /v1/invitations/redeem` for a bearer token of 90 days; a new code ends the open one; refused in an operation a request with a personal tool's token started (403 `token.tool_cannot_issue`) |
| `deactivate-account(account)`, `activate-account(account)` | switch an agent account of the module off or on (0.11.0), as its carrier; on only in a request of its sponsor, and only for an account the module switched off itself |
| `revoke-tokens(account)` | ends the valid tokens and the open code of an agent account of the module (0.11.0), as its carrier; answers how many tokens were valid; refused in an order of an invited agent (404 `grant.reserved`, `reason: delegated`, `type: token`) and in an operation a request with a personal tool's token started (403 `token.tool_cannot_issue`) |
| `account-info(account)` | the state of an agent account of the module (0.11.0): JSON `{"account", "active", "sponsor", "redeemedAt", "attemptsAfterUse", "tokens", "tokenExpires", "lastUsed"}`, for the module's carrier, the guardian role and the sponsor (`agent.not_found` otherwise); also on a read-only handle and in a data source |
| `sponsor-of(account)` | the sponsor of an agent account of the module (0.11.0), with the access of `account-info`; also a sponsor deleted since, unmarked (see *Lifecycle* in [Agent accounts of a module](#agent-accounts-of-a-module)) |
| `set-sponsor(account, sponsor)` | passes an agent account of the module to another sponsor, an active person (0.11.0), as its carrier in a request of the guardian role; ends the open code, while the account's tokens and assignments stay (end them with `revoke-tokens` and `order`) |
| `modules()` | the modules this kernel has loaded (0.12.0), with the values `GET /v1/modules` gives for them (a module installed but not loaded, `"loaded": false` there, is not in the list): JSON `[{"name", "active", "mandatory", "color"}]` in catalog order; `active` whether the module is active in the handle's tenant, `mandatory` `true`, `false` or `"development"`, `color` `{"start": n}` when the module declares a start number in the color scheme and `null` when it declares none (then it starts at 0). Needs no right; also on a read-only handle and in a data source |
| `tenant-time(request)` | the time in the tenant's zone (0.12.0), the zone `today()` uses: the tenant's `timeZone`, else the server's `I3CM_TIMEZONE`, else UTC (named `+00:00`). `request` is JSON. `{}` (or an empty string) answers `{"zone", "now", "today"}`: the zone's name (`Europe/Berlin`, or an offset such as `+01:00`), now as RFC 3339 in UTC (`2026-01-15T23:30:00Z`) and the calendar day `YYYY-MM-DD` in the zone. `{"local": "YYYY-MM-DDTHH:MM[:SS]"}` answers `{"utc"}`, the instant of that wall-clock time in the zone as RFC 3339 in UTC, e.g. the end of a calendar day there (`"2026-01-16T23:59:59"` in Berlin is `2026-01-16T22:59:59Z`). When summer time starts, a time in the gap moves forward by the length of the gap (`2026-03-29T02:30` in Berlin is `01:30Z`, 03:30 summer time); when it ends, a time that exists twice is the earlier instant (`2026-10-25T02:30` is `00:30Z`). `zone` is the name as configured, an IANA name or an offset; `+00:00` when nothing is set. Errors: `time.bad_request` (not JSON, not an object, a key other than `local`, or `local` not a string), `time.bad_local` (`local` is not a time of that form, or its year is outside 1 to 9999; a zone, an offset or fractions of a second in it are refused). Needs no right; also on a read-only handle and in a data source |
| `may-with(id, art, options)` | `may` with options as JSON `{"fallback", "exceptOwn"}` (0.13.0); `exceptOwn` leaves the calling module's own explicit types out of `write`, `delete` and `freeze` on the whole object: an object whose explicit types are all the calling module's gives false; `exceptOwn: false` equals plain `may` (see below `may`) |
| `may-caller(id, art)` | `may` for the person whose request started the operation (0.13.0, kernel feature `seats`), asked only of objects the handle's identity reads: `false` for others, in a frame no person's request started (hooks, schedules, calls from another module) and for an invited agent (it never stands for a person here; the kernel itself refuses the agent's seating with `rights.denied`, `reason: delegated`, or `grant.reserved` through module code, so a module that asks `may-caller` first answers its own refusal instead). Lets a carrier check the person before it acts for them, for example before it fills a seat. Only in a frame that a person's request started (not in hooks, schedules or calls from another module), a carrier also seats and unseats that person without reading their account (feature `seat-requester`) |
| `seat-holders(room, seat?)` | the seats of `room` with their direct holders (0.13.0, feature `seats`): `{"seats": [{"name", "holders": [{"id", "type"}]}]}`, `type` `account` or `group`; with `seat` that seat only (`seat.unknown` otherwise); a room the handle's identity cannot read is `object.not_found` |
| `seats-of(carrier)` | the seats an account or group holds, itself or through its groups (0.13.0, feature `seats`): `{"seats": [{"room", "seat", "kind", "via"?}]}`, rooms the handle's identity reads only |
| `blockers(ids)` | what would stand in the way of deleting `ids` (0.13.0; ids or local names of this frame) if the open order deleted them now: `{"blockers": [{"object", "type", "field", "target", "transaction"?}], "total", "more_hidden", "hidden_settings"?, "total_capped"?}`, at most 100 blockers the handle's identity may read, as the refusal `object.referenced` names them; `target` is always named for the ids given, for another object of what would be deleted (a part) only when the handle's identity may read it, else `null` (see [Deleting](api.md#references-rights-and-deletion)). Read-only and without the right to delete: an id this order deleted already (for example the object of a `delete` hook) needs no read right and is not deleted again, the answer lists what still points at it and at the parts this order deleted with it (as for a live id); any other id the handle's identity cannot read answers `object.not_found`, as an unknown id does; the other ids are deleted on trial as the guardian role would and undone, without hooks, and the rights count only when the real delete comes. The order goes on unchanged; when a trial delete is refused for another reason (`object.frozen`, `room.not_empty`, a park or personal room the guardian role does not reach, …), that error is the answer and the order still goes on; a refusal that would name an object the identity cannot read (a lock's holders, a part, an account) answers `blockers.unavailable` instead, naming no ids, and `room.not_empty` comes without its counts. In an order of an invited agent, a delete that would end rights answers 404 `grant.reserved` (`reason: delegated`, `type`, no `op_index`), on the caller's handle too, as module code's own `order` would. An empty list answers what the order's own deletes so far leave in the way. In a request of an explicit transaction (an operation called with `?transaction=`) it answers against the state of the transaction, its earlier requests and the open order's own links included; in a transaction hook at the end, against the end state; asked outside, a link pending in an open transaction is named with its `transaction` (it holds its target until that transaction ends). Inside a transaction the delete request itself passes; the answer names what the end will refuse with `object.referenced` unless a later request removes it. Use it instead of a trial delete: an `order()` that fails aborts the whole order. The answer follows the rights of the handle: asked with a carrier (`impersonate`), it may name objects the original caller cannot read, so do not pass ids from such an answer on to the caller unchecked |
| `begin-transaction(request)` | opens an explicit transaction (0.13.0) for this module and the handle's account, as `POST /v1/transactions`: `request` is JSON `{"ttl", "expect"}` (both optional; an empty string is `{}`); answers the transaction (`id`, `state`, `deadline`, …). See [Explicit transactions in module code](#explicit-transactions-in-module-code); not on a read-only handle |
| `end-transaction(id, request)` | ends a transaction of this module and the handle's account (0.13.0), as `POST /v1/transactions/{id}/end`: `request` `{"expect", "dry_run"}` (both optional); answers the order result of the end; `tx.in_use` (409) for the transaction the open order runs in, `tx.written_in_order` (409) when the transaction holds an object the open order wrote, `tx.nested_end` (409) from module code that runs inside the end of a transaction; what it commits stays committed even when the open order fails later; not on a read-only handle; ended with a carrier (`impersonate`), an `object.referenced` of the end names blockers by the carrier's rights, so pass it on to the caller only as checked as any carrier read |
| `rollback-transaction(id)` | throws such a transaction away (0.13.0), as `POST /v1/transactions/{id}/rollback`; answers the transaction; `tx.in_use` and `tx.written_in_order` as above; not on a read-only handle |
| `transaction-lock(id, request)` | locks objects for a transaction of this module and the handle's account (0.13.0), as `POST /v1/transactions/{id}/locks`: `request` `{"objects": [...], "mode": "write"\|"read"}`; the lock holds until the transaction ends (a lock by filter is `tx.unsupported`); answers `{"lock", "mode", "objects", "expires"}`; `tx.in_use` as above, `tx.written_in_order` for an object the open order wrote; not on a read-only handle |
| `transactions(request)` | the transactions of this module and the handle's account (0.13.0), newest first: `request` `{"state"}` (optional); answers `{"items": [...]}`; also on a read-only handle |
| `fail(id, request)` | a failed attempt of processing work on object `id` (0.13.0), as `POST /v1/objects/{id}/fail`: `request` `{"type", "message", "final", "tool", "toolVersion", "log"}`; answers `{"attempts", "retries", "failed", "counted", "failureType", "retryAfter"}`. The handle's account needs read on the object and `write` on the processing type at it, or a valid lock by filter it holds on the object for that type. Counted at once in a database transaction of its own: it stays when the operation fails afterwards, and an error of `fail` does not abort the open order (the module may catch it). Each call counts (there is no `Idempotency-Key` here): one lock by filter covers one counted attempt, a repeat while that lock is valid answers `"counted": false`; to report another attempt, take the lock anew. An object the open order wrote is refused (`failure.written_in_order`, 409): its rows stay locked by the open order until it ends; report before writing the object, or in a later call. Errors as the route ([Failures of processing work](api.md#failures-of-processing-work)); not on a read-only handle |

In `order`, the `room` of `create`, `move`, `place` and `remove` (and the `from` of `move`, and the
`fallback` of `sameRoomsAs` in `create`) may also be the path of one of the module's own rooms (`"room": "example"`, `"room": "park/templates"`). `order` also takes `{"ops": [...], "expectVersions": {"<id>": <version>}}`
(0.6.5): if one of the objects changed since it was read (`_version` from `get`), the whole order is
aborted with `version.changed`, as in `POST /v1/orders`. Without `expectVersions` the last writer
wins; to protect work across several orders, lock the objects first (`POST /v1/locks`) and call the
operation with `I3cm-Lock`.

### Explicit transactions in module code

From 0.13.0 module code uses explicit transactions ([transactions.md](transactions.md)) through its
handle. `begin-transaction` opens one for this module and the handle's account: the person whose
handle it is, or the carrier after `impersonate`. It is opened at once, in a database transaction of
its own, and outlives the call: the module keeps the id (in an object of its own, or hands it to
its caller) and later calls of the same module as the same account go on with it, whether a
request, a schedule or a worker runs them. Another module, the same module as another account,
and the person's own routes do not see it (`tx.not_found`).

`order` with `{"ops": [...], "transaction": "<id>"}` runs the operations as a request of that
transaction: in a database transaction of their own, beside the open order of the call, with the
hooks they set off (filter and transaction hooks at the end, as for any request of a
transaction). What they write stays pending until `end-transaction` makes it valid or
`rollback-transaction` (or the deadline) throws it away; the open order does not see it. The
answer is `{local name: id, "conflicts": []}`: unique values of a transaction are checked at its
end. `expectVersions` of such an order join the transaction's expected versions and are checked
at its end, as in `POST /v1/orders` (the first one given per object counts).

A transaction is a **unit of its own**. Unlike an `order` or `call` in the open order, a failure of
`begin-transaction`, of an `order` naming a transaction, of `end-transaction`, of
`rollback-transaction`, of `transaction-lock`, of `transactions` or of `fail` comes back to module
code as an error it may catch, and does not abort the open order: the operation goes on, and an operation (or a schedule run) that returns normally
succeeds with what it did itself. The error still has its effect on the transaction: an error of a
request that is not a temporary conflict aborts the transaction, a failed end aborts it, unless
it answers `order.retry` (repeat `end-transaction`; see [transactions.md](transactions.md#failures)). So a schedule that works through several
objects with one transaction each catches the failed end of one and goes on with the next; the
others are committed. Conversely, the transaction does not follow the open order: what `begin`,
a request, a lock or the end did stays when the operation fails afterwards (a transaction that
module code ended stays committed even when the open order is aborted later), also when it fails by
a trap or by the order's deadline (`module.trap`, `module.timeout`). Such a run counts as failed as
before; the transactions it ended stay committed, and those still open stay open, also ones it
opened in that call: they belong to the account, not to the run, so the next run of the module as
that account finds them with `transactions` and goes on with them or rolls them back, and their
deadline rolls back what nobody takes up.

`transaction-lock` holds objects for a transaction, as `POST /v1/transactions/{id}/locks`: what the
transaction reads for its decision or writes later stays as it is until the transaction ends.

The requests and the end of a transaction run beside the open order and do not see what it wrote
so far; an object the open order created or changed stays locked by it until it ends, while the
open order waits for the request. Such a request is refused at once with `tx.written_in_order`
(409): an `order` naming a transaction that names the object, a `transaction-lock` of it, and an
`end-transaction` or `rollback-transaction` of a transaction that holds it. Any other row lock of
the open order the request would wait for (an object the order only held) ends the wait after
5 s with `order.retry` (409). Write an object either in the open order or in a transaction within
one call.

Each such request takes a database connection of its own beside the one of the open order. At
most a quarter of the server's database pool serves them at once; module code that waits more
than 2 s for one gets `server.busy` (409, catchable; repeat later).

The open transactions of an account count together (16 by default, `tx_open_max`), whichever
module or client opened them: those module code opens on a person's handle count for that person,
those it opens as its carrier for the carrier, shared by every operation, schedule and worker of
the module that acts as it. Keep transactions short and end or roll back what a run no longer
needs; the deadline (15 minutes by default) rolls back what is left.

A module operation called by route with `?transaction=<id>` (`POST /v1/modules/{name}/ops/{op}?transaction=<id>`)
runs as a request of that transaction of the caller (who opened it through `POST /v1/transactions`):
the whole operation, with every `order` its code makes in the open order (naming that id or none)
and the hooks it sets off, is pending until the caller ends the transaction. So a drone can let
module operations work inside its transaction. An operation that fails inside it aborts the
transaction, unless the error is a temporary conflict. `expectVersions` of every `order` the
operation makes there join the transaction's expected versions and are checked at its end
against the valid versions (the first one given per object counts), not when the order runs.
Module code cannot end, roll back or lock for the transaction it runs in (`tx.in_use`, an error
it may catch); an `order` naming another transaction runs beside it as above.

A hook that runs in the end of a transaction and makes a side request (an `order` naming another
transaction, `fail`) on an object the end holds locked (see
[transactions.md](transactions.md#end)) waits for it up to 5 seconds, holding a slot for side
requests, and then gets `order.retry`. A side request during the end also means that the end,
should it then run into a lock itself, aborts the transaction instead of leaving it open.

### Errors of module code

An operation or hook refuses with a JSON error object
`{"error_id": "<ns>.<what>", "description", "params", "hint", "status"}`. Give every error a `hint`
with the next step in the caller's terms. `status` (0.6.5) chooses the HTTP status: 400 (default),
404, 409 or 422; every other value answers 400, 403 included (for operations and for hooks of every
phase alike; a module hides what a caller may not see with 404, as the kernel does). Errors of
kernel functions come back as the same object with their `status`; returned unchanged by an
operation or hook, they keep it (`lock.held` stays 409, `rights.denied` 404). An error object the
module writes itself with an id of the kernel gets that id's status when the id is one of those
that answer 409 or 404 (`lock.held`, `version.changed`, `rights.denied`, `object.not_found` and
the like, whatever `status` says); 401 only for a kernel id `auth.…` with `status` 401; any other
status of a kernel id (403, 429, 500, 503) follows the rule above and answers 400. Plain text
instead of a JSON object becomes `module.error` (400). A handle of a carrier writes with the
locks and expected versions of the order that called it.

When an `order` or `call` of module code fails, the whole order is discarded at its end, whatever
the module does next (see `order` above). The module may still go on: it may read (`get`, `query`,
`ends`, `may`, `search`, …) after a failure a kernel check reported (rights, an unknown object, a
`before` hook, a stale version, a malformed order), and answer with an error of its own; that error
goes out with its own id and `status`. Only when the module returns an error with the same
`error_id` as the failed order or call (it passes it on) does the kernel's recorded error go out,
with the kernel's status and parameters. After a failure in the database itself (a lock wait that
ran out, a serialization failure) the database transaction is aborted, and every further read or
write of the order fails as well (`order.aborted`, 400), and so does the order at its end, even
when the module caught the error and returned a result: nothing of it is kept. Transactions and `fail` are the exception: a failed request,
lock or end of an explicit transaction, or a failed `fail`, leaves the open order alone (see
[Explicit transactions in module code](#explicit-transactions-in-module-code)).

The WIT package is `i3cm:module@0.13.0` (kernel 0.13): it adds explicit transactions
(`begin-transaction`, `end-transaction`, `rollback-transaction`, `transaction-lock`, `transactions`,
and `"transaction"` in the object form of `order`), `fail`, `may-with`, `blockers` (added after
0.13.0-alpha.4: a component that imports it needs a kernel that has it) and `get-with` (added after
0.13.0-beta.4, feature `get-with`: a component that imports it needs a kernel that lists the
feature) and `room-protection` (added after 0.13.0-beta.5.2, feature `host-room-protection`, the
same way); it changes no existing function. Components built against 0.12.0 keep running unchanged (`wit/compat/module-0.12.0.wit`). A
component built against 0.13.0 needs kernel 0.13 or later (`GET /v1/version` lists the feature
`module-transactions`). 0.12.0 (kernel 0.12.7) added `modules`, the loaded modules with their state
in the tenant and their color start, and `tenant-time`, now and today in the tenant's time zone and
wall-clock times there as instants (features `module-list` and `tenant-time`).
0.11.0 (kernel 0.12.4) added the functions for the agent accounts of a module
(`create-agent-account`, `issue-redeem-code`, `deactivate-account`, `activate-account`,
`revoke-tokens`, `account-info`, `sponsor-of`, `set-sponsor`; feature `module-agents`). 0.10.0 (kernel 0.12.2) added `qr` and `person-settings`, and `may` takes a third
parameter, the fallback room of `create@ns:Type` asked on a model object (`option<string>`: a room
id or the path of a room of the module; an unknown path is `room.unknown`; other arts ignore it);
`create@ns:Type` on an object that is not a room has a **changed meaning** (below). 0.9.0 (kernel
0.12) added `search`. In 0.8.0 (also kernel 0.12) files travel as pickup tickets, `content-ticket` is
new, and worker inputs and outputs name `ticket`. Components built against `i3cm:module@0.10.0`,
`0.9.0`, `0.8.0`, `0.7.0` (`call-data`, `run-worker`, `aspect-data`) and `0.6.x` keep running unchanged, with
the meaning of `may` they were built for (the kernel offers `wit/compat/module-0.12.0.wit`, `wit/compat/module-0.11.0.wit`,
`wit/compat/module-0.10.0.wit`,
`wit/compat/module-0.9.0.wit`, `wit/compat/module-0.8.0.wit`, `wit/compat/module-0.7.0.wit` and
`wit/compat/module-0.6.6.wit` beside 0.13.0); for 0.7 and 0.6 the strings `put-upload` answers and `upload` takes are tickets too,
and a 0.7.0 worker input `upload` is a ticket. Move a module to 0.8.0 when it uses
`content-ticket`, to 0.9.0 when it uses `search`, to 0.10.0 when it uses `qr`, `person-settings`
or the fallback room of `may`, to 0.11.0 when it makes agent accounts, to 0.12.0 when it reads
the module list with `modules` or the tenant's time with `tenant-time`, to 0.13.0 when it uses
explicit transactions, `fail`, `may-with`, `blockers`, `get-with` or `room-protection`.
Within 0.6, components built against earlier versions keep running too; use `0.6.2` or later for `rooms`, `content`, `text`,
`upload` and `put-upload`, `0.6.3` for `generator`, `0.6.4` for `may(id, art)` (may this handle's
identity read, write, remove or delete the object now; `false` for objects it cannot see), `0.6.5`
for `expectVersions` in `order` and `status` in errors, `0.6.6` for `room-children` (a module
clears and deletes rooms it no longer needs). Since 0.6.5 `may(id, "write")` asks for
every explicit type of the object (`"write@ns:Type"` for one of them) and `may(id, "remove")`
checks what a move checks: `remove` in one of the object's rooms on `*` or on one original type
the identity reads (see
[Deleting, freezing and moving a whole](api.md#deleting-freezing-and-moving-a-whole)), and no
block on the object or its parts. It does not ask `remove` on the other types or on the parts,
and it answers for the object's rooms together: a `remove` from one room needs the right in
that room.
`may(id, "write")` without a type asks for the right to write the whole object, that is every
explicit type it carries. Once another module attaches a part the identity may not write (a task
on a document), the answer is `false`, although the identity may still write its own part.
Module code that checks before it changes its own part asks for its own type,
`may(id, "write@<module>:<Type>")`; a client reads `_may.writeTypes`.
`examples/example-module` is a complete module (types, profiles, carrier, operations, a hook, a
schedule) with its code in Rust (`wit-bindgen`). `may(id, "create@ns:A+ns:B")` asks whether one object
carrying all the types named may be created at once, in the room asked for or beside the object asked
for: create on each type, a type needing a host finds it among the others, as for one type below
(also beside an object, with the fallback room and the whole).
`may(id, "create@ns:Type")` answers what an order would: a type that needs a host (`@requires`,
`@requiresAll`) is only ever attached, so on an object that meets the requirement it asks whether
the type may be attached there (`false` if it is attached already), and on any other object or
room `false`. A type of its own asks, on a room, whether it may be created in it. On another
object (e.g. the next task beside a completed one) the meaning depends on the WIT version the
component was built against:

* **0.10.0 (changed meaning):** whether a `create` with `sameRoomsAs` and `sameWholeAs` of that
  object would succeed: create in each room the object lies in of its own, else in the fallback room
  (without one, such an object gives `false`), and write on each of its wholes, which must not be
  frozen nor take the new part deeper than four levels. The object must be readable. On a room it
  answers also when the identity cannot read the room, as an order creating there does: `may`
  reveals no more than the order would.
* **0.9.0 and older:** whether the type may be created in the rooms that object lies in (its own and
  those through a whole); a room must be readable. This is the meaning these components were built
  for, and it stays.

`may` checks rights; an order checks more, so it can still refuse where `may` said `true`: the rules
of a module's park rooms (writing there is the carrier's), the end state of the order (cardinalities,
required references, preconditions: for `sameWholeAs` the whole may already hold the most parts its
end allows), content leases, an object the caller cannot read, and the `before` hooks of modules. Both need create on the type and on each further type whose rows get a required attribute
(a supertype such as `dms:Document` under `mail:Mail`); an order that also gives optional values
for a further type needs create on that type as well, which `may` cannot know. Only types the identity can read count;
an object it cannot read at all gives `false`. With `+`, a type needing a host also finds it
among what the others bring along. `may(id,
"read@ns:Type")` and `may(id, "write@ns:Type")` also cover the part a subtype carries (a mail is a
document); `remove@` and `delete@` hold only for a type of the object itself (`delete@` answers
for detaching that type: it checks the right on that one type, and `true` does not mean the whole
object may be deleted, which needs the rule below). `may(id, "delete")` answers as a delete of the
whole checks it:
`delete` in one of the object's rooms on `*` or on a type it has carried since its creation,
not on a type attached later, a facet or a failure type (a transition rule, see
[Deleting, freezing and moving a whole](api.md#deleting-freezing-and-moving-a-whole)). `may` also
knows
`freeze` (as the operation `freeze` needs it, by the same rule; `false` when the object or a part
cannot be frozen),
`derive` (write derived texts, also on a frozen object), `hide` (as the operations `hide` and
`unhide` need it: read on the object and `hide` on one of its types in one of its rooms, or
through its whole) and `history` (the right to read earlier
versions: the version list and states at earlier versions need it, also from module code). On a hidden object `may` gives `false` for every
art to an identity that may not hide it. `derive` and `history` give `false` for an
object the identity cannot read.

`may-with(id, art, options)` (0.13.0) is `may` with options as JSON: `{"fallback": "<room>",
"exceptOwn": true}` (both optional; an empty string is `{}`, another key or a wrong value is
`module.bad_may_options`). `fallback` is the third parameter of `may`. `exceptOwn` leaves the
explicit types of the calling module out of `write`, `delete` and `freeze` on the whole object:
a module that carries a facet of its own on a foreign object (its `X:Documents` on an
`hr:Employee`) asks whether the caller may change that object without needing a right on its
facet, which ordinary users do not hold. Only the calling module's own types are left out, never
other names, so nothing about types the identity cannot see is revealed. What stops the art on the
object as a whole (blocks on it or its parts, a part that cannot be frozen) still counts; an object
whose explicit types are all the calling module's gives `false`. `exceptOwn: false` equals plain
`may`. With another art, or with
`art@ns:Type`, `exceptOwn` is refused (`module.bad_art`).

Module code sees hidden objects as the API does (see [Hiding](api.md#hiding)). For an identity
that may not hide the object, `get` of a hidden object fails as not found, queries, lists and
searches leave it out, and writes to it fail as for an unknown id. An identity that may hide it
reads it by id; its lists take it in only when the request that started the operation carried
`?hidden=true`. A carrier reached with `impersonate` needs `hide` itself (in its profile) to read
a hidden object, for example in an `after` hook that impersonates; its lists take in hidden
objects only when the caller holds `hide` and asked with `?hidden=true`, and then only of the
types the caller may hide. Filter on `_hidden` in a query only, never in a named filter of the
catalog (`path.hidden_in_catalog` when the catalog is loaded).

`module.ts` declares the code:

```ts
export const module = { name: "example", requires: ["base"], version: "1.1.0" };  // mandatory: true for kernel-delivered
                                                                    // modules, developmentOnly: true for tools such as the studio,
                                                                    // minKernel: "0.12.2" for the smallest kernel it runs on
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["writer"] } ];
export const operations: OperationDef[] = [ { name: "greet" }, { name: "stamp", impersonates: ["system"] } ];
export const hooks: HookDef[] = [
  { type: "example:Note", on: "create", phase: "before", op: "checkNote" },
  { type: "example:Note", on: "update", phase: "after", op: "onUpdate" },
  { filter: "@done", on: "enter", op: "onEnter" },               // a note became done
  { type: "example:Doc", on: "content", op: "onContent" },       // new content (phase after by default)
  { type: "example:Doc", on: "text", textType: "example:summary", op: "onSummary" },
  { type: "example:Note", on: "link", end: "about", phase: "after", op: "onAbout" },  // a link at end `about`
  { type: "example:Note", phase: "transaction", on: ["update", "part"], op: "checkNotes" }, // once per order, all changed notes
  { type: "example:Note", on: "update", phase: "commit", op: "checkAtEnd" },           // deprecated: per object, on the end state
  { type: "example:Doc", on: "freeze", phase: "before", op: "render" },                // may still write
  { type: "example:Note", on: "hide", op: "onHidden" },          // also "unhide"; any phase, after by default
  { on: "activate", op: "setup" },                               // once per tenant, as the carrier
  { on: "upgrade", op: "setup" },                                // a new module version in the tenant
];
export const schedules: ScheduleDef[] = [ { op: "tick", rrule: "FREQ=MINUTELY" } ];
export const filters: Record<string, FilterDef> = {
  open: { type: "example:Note", where: "status in ('new', 'checked')" },  // @open, or @example:open elsewhere
  done: { type: "example:Note", where: "status = 'done'" },
};
```

* A named filter is a condition in the filter language ([api](api.md#filters))
  on a type and its subtypes; aspects (`where: "@open"`), queries and hooks refer to it, so they
  use the same rule. Named filters are part of the catalog, not objects of a tenant.
* A named filter may admit only the first `n` objects per group: `first: { n, per, order }`, for
  example a send window of at most 20 jobs per mailbox, urgent ones first:

  ```typescript
  export const filters: Record<string, FilterDef> = {
    pending: { type: "mail:SendRecord", where: "not paused" },
    readyToSend: { type: "mail:SendRecord", where: "@pending", first: { n: 20, per: ["mailbox"], order: ["now desc", "_createdAt"] } },
  };
  ```

  Here `now` is a boolean attribute of the example type `mail:SendRecord` (send at once), not the
  function `now()`.

  `n` is 1 to 1000. `per` and `order` take a name or a list of up to 3 names each: an attribute of
  the type (also of a host or an attached type; no list) or `_createdAt`; `per` also a reference
  end that reaches at most one object (`Ref` or `Ref?`; the objects at the other end form the
  groups) and `_room` (the room the object was placed in itself first). A reference end or `_room`
  orders by an id, which means nothing, and is refused in `order` (`filter.bad_first`). An order key may end in ` asc` (default) or
  ` desc`; absent values come last. Without `per` all objects form one group; without `order` they
  rank by creation; ties go by id. Objects without a value for a `per` key form a group of their
  own. Every object that matches `where` counts, also one locked by a drone or waiting to retry, so
  a job that stays in the condition until it is done makes `n` the number of jobs at work at once per
  group, as long as the order keys of the jobs stay as they are: a job created later or changed to
  rank higher overtakes one a drone already holds, and both are then at work. Order by keys that do
  not change once a job waits (`_createdAt`, a priority set at creation) where the bound must hold.
  The window is ranked over every object of the type that matches `where`, so keep `where`
  selective (pending jobs, not all jobs ever). Membership changes when other objects change (the next one moves up when one leaves), so
  the filter carries no events and no hooks: `typecat` refuses an `enter`/`leave` hook on it
  (`filter.not_bindable`). A drone follows the events of the condition without `first` (here
  `@pending`) and then locks by the window (`POST /v1/locks {"filter": "@mail:readyToSend"}`).
  "At most `n` per hour" is no window: that needs a count over time, which belongs to a mark on the
  job or to the drone.
* A named filter marked `openWork: true` (kernel feature `open-work`) finds work in progress: an
  object it finds does not become write-protected (a `protect` of its room, or taking away its
  last own placement outside a protection, answers `room.open_processing`) and is not frozen,
  neither on its own nor as a part, also not by `@autoFreeze` (`object.open_work`). The kernel
  evaluates the filter itself, without the rights of a caller, when it checks; an object that
  carries an unresolved failure type does not count (its work failed for good). The filter may use `now()`,
  but not `%me` (`filter.open_work_me` in typecat and when the catalog is loaded), also not
  through a named filter it refers to. See [open work](api.md#open-work).

  ```typescript
  export const filters: Record<string, FilterDef> = {
    unpacking: { type: "dms:Unpack", where: "_frozen = false", openWork: true },
  };
  ```

* A carrier is an agent account of the module, created on activation with the given profiles.
  In an order with `impersonate` it creates and deletes assignments (`base:Assignment` with the
  link `base:Assignment.holder`) like a tenant administrator, within its own rights (except when it
  [moves an assignment](#moving-assignments) of its module's profile) and, for
  profiles with `place`, `remove`, `grant` or a block, only in the module's own rooms; see
  [profiles and rights](../tenant-admin/profiles-and-rights.md#assignments-are-objects).
  `impersonate` is allowed only for operations listing the carrier. What the carrier writes inside
  the order of someone else (module code after `impersonate`, a hook acting as the carrier) needs
  the carrier's rights only, not those of the identity of the whole order.
  A carrier never signs in: it gets no token, device, invitation or office session
  (`token.carrier_refused`, 403; `wopi.person_only`, 403), the sign-in refuses any token it holds,
  and the start revokes its tokens and ends its office sessions. It acts only through the module's
  code.
  Every assignment created in an order of module code (an operation, a hook, also one inside a
  plain request's order, a schedule) carries `origin` `module:<m>`. The kernel sets it, and module
  code cannot set or change `origin` (`base.managed`). Such assignments are module state: they are
  never copied to an agent a person invites, so when the module ends the person's assignment, no
  copy is left behind. The person can add such a pair to their agent by hand.
* Profiles carry no conditions and no minus rights: a right with `when` (also a path that starts
  with `_room`) or with the sign `-` refuses the module at load (`module.conditions_unsupported`).
  Rights act at rooms. To give people access to a set of objects, put the objects into a room
  (`place`, `move`) and let the tenant administrator assign the profile there.
* Moving a room (`move` on the room, or linking `base:Room.parent`) needs `remove` on rooms in the
  old parent and `place` on rooms in the new one (see [api.md](api.md#rooms-and-placements)).
  Give these rights to the carrier and let users move rooms through operations that check who asks;
  user profiles keep `create`, `read` and `write`. The carrier's profile must name `place` and
  `remove` on `base:Room` itself: write on rooms does not bring them.
* An operation marked `dataSource: true` only reads, whoever calls it (REST, `call` from other
  code, a schedule): every write it tries, and every write of an operation it calls, is refused with
  `module.read_only` (`params.reason`: `"data source"`; a `before` hook gets `"hook"`).
* An operation marked `kernelOnly: true` runs only when the kernel starts it for a caller (the
  folder operations of a room kind, see [room kinds](types.md#room-kinds-and-seats)): a request,
  a schedule, a hook and a call from module code are refused with `operation.kernel_only`; it is
  neither `hookOnly`, `directOnly` nor a data source. Routes that start such operations are not
  part of this release.
* An operation marked `hookOnly: true` runs only as a hook of its module. A request
  (`POST /v1/modules/{m}/ops/{op}`), a schedule and a call from module code (`call`, `call-data`)
  are refused with `module.hook_only` (400) before it runs. Mark hook handlers this way: otherwise
  anyone who may call the module can run the handler and pass hook parameters such as `phase` of
  their own. The handlers of lifecycle hooks may be marked too. typecat refuses such an operation
  without a hook that runs it (`typecat.hook_only_unused`), as the target of a schedule
  (`typecat.hook_only_schedule`) and together with `dataSource`
  (`typecat.hook_only_data_source`). The server checks the same when it loads the catalog
  (`operation.hook_only`), a generator cannot name such an operation (`module.hook_only`), and
  the module list (`GET /v1/modules`) leaves it out of `operations`.
* An operation marked `directOnly: true` runs only when an account starts it with a request of its
  own: `POST /v1/modules/{m}/ops/{op}` or a function at a node. Any account counts: a person (also
  signed in through the browser), an agent, a drone. Module code calling it (`call`, `call-data`,
  also from its own module and also after `impersonate`), a hook, a schedule and a generator are
  refused with `operation.direct_only` (409) before it runs; module code that calls it gets that
  error object with status 409, like any kernel error ([errors of module
  code](#errors-of-module-code)). `humanOnly: true` means the same, and the account must be a
  person's: agent accounts, drones and module carriers get `operation.human_only` (409). Mark
  operations this way that act for the person beyond the tenant or that hand out rights through a
  carrier: an agent asking with someone else's rights must not reach them. The module list
  (`GET /v1/modules`) does not show the flags.
  typecat refuses with `typecat.direct_only_hook` such an operation that is also `hookOnly`, and one
  that a hook names; with `typecat.direct_only_schedule` one that a schedule names. The server runs
  the same checks when it loads the catalog and answers both with `operation.direct_only`; a
  generator cannot name such an operation either (`operation.direct_only`). See
  [0030](../decisions/0030-direct-operations-and-agent-panes-through-their-module.md).
  `typecat check` warns with `operation.grants_without_human` about an operation that impersonates
  a carrier whose profiles (with what they include) carry `grant` and that is not `humanOnly`:
  an agent a person invited could start it. An operation marked `hookOnly` is left out: no account
  starts it, it runs in the order that fires the hook, and it cannot be `humanOnly`. An operation
  a hook or schedule runs without `hookOnly` is still warned about, since a request can start it:
  mark it `hookOnly` when only hooks run it, or give requests a separate operation marked
  `humanOnly`. A schedule cannot run either kind, so let it run an operation that acts as a
  carrier without `grant`. Operations that create assignments, memberships, tokens or accounts,
  or set blocks, through a carrier must be marked `humanOnly`, or `hookOnly` when hooks run them
  (`base` and the bundled modules have no such operation today); this includes the operations that make agent
  accounts with `create-agent-account` (see [agent accounts of a module](#agent-accounts-of-a-module)). The kernel refuses to let such an operation create
  or end assignments, memberships or tokens for an invited agent anyway (`grant.reserved`, see the
  hook point below). Operations that end assignments, memberships or tokens through a carrier
  fail for an invited agent: mark them `humanOnly` (409 `operation.human_only` instead of a
  rolled-back order). `operation.grants_without_human` warns only about carriers whose profiles
  carry `grant`, not about `revoke-tokens`. An `after` hook that ends rights makes every write of
  an invited agent that fires it fail; keep such work out of hooks on types agents write. An invited
  agent in mode `read` runs only data sources (`dataSource: true`), see
  [agents a person invites](api.md#agents-a-person-invites).
* An operation marked `secretResult: true` answers a secret (a redemption code from
  `issue-redeem-code`): the kernel never keeps its answer. A repeat with the same
  `Idempotency-Key` answers `idempotency.secret_result` (409) instead of the stored answer, and a
  generator or schedule run keeps `{"secretResult": true}` as its result; the answer goes out with
  `Cache-Control: no-store`. typecat and the server refuse `secretResult` on a data source, an
  operation for hooks only and an operation behind a pane (`typecat.secret_result`,
  `operation.secret_result`): such an answer is shown or kept, not handed over once. An operation
  whose real answer is exactly `{"secretResult": true}` replays as `idempotency.secret_result`
  too. The kernel guards only its own stores: module code that copies the secret into an object
  or into another operation's answer keeps it there.
* Hooks run in the identity of the frame whose write fired them: a person's own order runs them
  as that person; module code that writes through a carrier's handle (`impersonate`) runs them as
  that carrier, and the original caller is not visible to them. A module that needs the person's
  rights checks them (`may`, `get`) before it impersonates. Filter hooks (`on: "enter"` or
  `"leave"`) are the exception: entering or leaving is decided over the whole order, to which
  several frames may have contributed, so they run once at the end of the order's operations in
  the identity of the order, not of the frame that wrote last. Who created the object is in its
  `created_by` (`get`). One mark of the caller does go along:
  an order started by an invited agent stays such an order in every hook it fires and in every
  carrier handle reached from there, at any depth. In it, nothing ends an assignment (blocks
  included), a group or a membership: a `delete`, `detach` or `unlink` of one, or a delete whose
  cascade would end one; nothing ends tokens: `revoke-tokens`, or a delete of an account with a
  valid token (`type: token`); and no room moves (`type: base:Room`). Each is refused, on the
  caller's handle as well as on a carrier's, with 404 `grant.reserved` (`reason: delegated`; `type`:
  the type (`base:Assignment`, `base:Group`, `base:GroupMembership`, `token`, `base:Room`), or for
  `unlink` the reference (`base:Assignment.holder`, `base:GroupMembership.group`,
  `base:GroupMembership.member`); `id` as well when a detach would take the type away as an implied
  one; `op_index` of the operation), whatever the carrier's own `grant`, and the whole order is
  rolled back. `blockers` asked before such a delete answers the same error without `op_index`
  and leaves the order going. Only the agent's own request gets `rights.denied`
  (`reason: delegated`). Example: the agent detaches a facet, and an `after` hook lifts a
  block through the carrier: the agent's order answers 404 `grant.reserved` and its detach is
  undone. An unlink by end of an object the carrier cannot read, a room included, answers 404
  `object.not_found` before any other check. The same order of the person goes through. Still allowed: `deactivate-account` (it only
  reduces access, and the sponsor can reverse it). Schedules, generators and workers run as the
  carrier without this mark, also when an agent's order queued their work: what they end is the
  module's responsibility, so a module must not let an agent's input decide which rights a
  schedule ends. The kernel's own work
  (revoking or deleting an account by an administrator, expiry, sweeps) is not affected. <a id="hooks"></a>Hooks get `{"phase", "on", "type",
  "id", "op"}` as parameters (`textType` for text hooks). A `before` hook gets a read-only handle and rejects the order by returning an error (a
  JSON error object `{"error_id", "description", "params"}` or text). A `before` hook does not
  run when the caller cannot read the object the operation names; the order answers
  `object.not_found`. An `after` hook may write
  with `order` in the same order, with the same rights; what it writes runs hooks again, so an
  `after` hook must stop writing once its work is done (check the state first). A chain of hooks
  and calls ends at depth 16 with `module.depth`; any failing hook aborts the whole order.
  Every write of module code runs the object hooks (`before`, `after`, `commit` (deprecated) and
  `transaction`) like a write of a client: also what an `after` or filter hook writes, what a
  handle of a carrier (`impersonate`) writes, and what an operation called with `call` writes,
  each step one level deeper, up to depth 16. Hooks on `attach` and `detach` (and the `create` and
  `delete` hooks an attach or detach runs) follow the same rule: in phase `before` they only read
  and may refuse, in phase `after` they may write.
  An `order` or `call` that fails, for whatever reason, aborts the whole order too, even when
  the module code catches the error and returns a result: what that call did before the failure is never committed
  (there are no savepoints). Ask first (`may`, `get`) instead of trying and recovering.
* Hooks on a type react to `create`, `update`, `delete`, `content` (new content of an object) and
  `text` (a new text, only `textType` if given), on objects of the type and its subtypes, in phase
  `before` or `after` (default). Attaching a type to an existing object (`attach`) runs that type's
  `create` hooks in every phase, with `op` in the shape of a create: `{"op": "attach", "id", "types":
  {"<type>": values}}`, so a check that reads `op.types[T]` holds for both; a hook that must tell
  them apart looks at `op.op` (`"create"` or `"attach"`; with `attach`, `id` is set already in
  `before`). Detaching a type (`detach`) runs the `delete` hooks of that type only (`op` is
  `{"op": "detach", "id", "type"}`); the object stays, so hooks of its other types do not run.
  A clone (`{"op": "clone"}`, see api.md, Cloning) runs the `create` hooks of every type taken over,
  for the clone and for each cloned part, in every phase. `before` and `after` get `op` in the shape
  of a create (`{"op": "create", "ref"?, "room", "types": {"<type>": values taken over}}`, `op.op`
  is `"create"`; `commit` hooks get no `op`, as for any create; values the clone operation gives in
  `types` are in `op.types` already). `op.room` names one room: the first the object lies in (with
  `sameRoomsAs` the first of several; for a cloned part the first room of its whole), `null` when
  the caller cannot read that room. What the clone leaves out is absent from `op.types`, never
  `null`: a type it leaves out has no key, and neither has an attribute marked `@noClone`, a value
  unique per attribute or an empty value. All three get the parameter `clonedFrom` beside the
  others: the id of the object's own source (for a cloned part the source part, not the source of
  the whole; only the clone itself holds the link `base:clonedFrom`). A hook gives unique values
  anew there, and resets there what belongs to the original: a clone has no hook of its own. The
  right `create` is checked after the `before` hooks, as for a create. In phase `transaction` a
  clone counts as `create`. The hooks run with the rights of the caller and learn nothing the caller
  cannot read; links and content taken over run no link, content or text hooks: a module that keeps
  sums or counters in its `link` hooks (a balance per account over the lines that link to it)
  handles the clone in its `create` hook, where `clonedFrom` is set; in `after` the links taken over
  are in place (one to a part cloned later comes with that part). Filter hooks (`on: "enter"`) judge
  a clone on the end state of the order, like any created object. `@autoFreeze` does not freeze a
  clone, so no freeze hooks run for it.
  Placing, removing and moving an object (`place`, `remove`, `move`) run no hook: they set no
  values, and the rights `place` and `remove` decide them. Limit: the hooks run for the type named
  in the operation only. Types attached or detached along with it (imprinted or implied by rules)
  run no hooks of their own; a check that must hold for them belongs on the named type.
  **Parts deleted with their whole:** a part deleted with its whole runs the `delete` hooks
  (`before`, `after`, `commit`) of each active module whose type it carries and that has such
  hooks, as if it were deleted by name: `id` is the part, `deletedWith` the object deleted, `op`
  the `delete` of it (phase `commit` gets no `op`, as for any `commit` hook). A `before`
  hook that refuses refuses the whole delete. The one exception: a part that hangs at its whole
  (the whole of the delete through which the delete reaches it) over part references of the
  module itself only runs no hooks of that module. Such a link the module guards with its own
  link hooks on its part reference (who may attach what to which whole), and the `delete` hook of
  the whole may read the whole's parts: **a module protects its own whole-part structures
  itself**, and a folder of a document module with ten thousand documents hung as parts over
  the module's own reference costs nothing extra. Every other reference counts as foreign: one of
  another module, and the kernel's (`base:Folder.of`, `base:Folder.parent`), whatever types the
  object deleted carries. So an account that may attach a type of another module to your object,
  or a type of your module to a throwaway whole, and link your object as a part over a reference
  you do not guard cannot bypass your delete guard by deleting the whole. Filing in a folder
  (`base:Folder.items`) is no part reference: deleting a folder deletes its sub-folders, never the
  objects filed in it, and runs no `delete` hooks for them; a sub-folder of your folder type is a
  part and runs yours. The hooks
  run also for a part the caller cannot read; a refusal for such a part (in `before`, `after` or
  `commit`, and a transaction hook refusing over it) is answered with the generic 409
  `delete.part_refused`, which names neither the part nor anything of the hook's error (a
  refusal that asks to repeat the request, `order.retry` or `tenant.busy`, stays one, without
  parameters). Kernel types run no module hooks. When an active module has a `delete` hook or a
  transaction hook on deletes, the parts of a deleted object are read before the hooks, one
  statement per level of parts, and the types of the parts reached over a foreign reference in
  one more; a part linked meanwhile by another order, or one whose hooks would be others now (a
  type attached or detached, a link over another reference), refuses the delete (409
  `delete.parts_changed`, send it again). Kernel objects with delete rules of their own (rooms,
  groups, memberships, assignments, save conflicts, compartments, objects the module sync
  manages) never become parts over a module's reference (409 `partOf.kernel_object`); a delete
  whose parts include a group, membership or assignment is refused the same way, and an account among the parts is held to the rules of deleting it by name
  (`deployment.active` for an approved or running deployment, `partOf.kernel_object` for a host's
  account).
  **Deleting and references:** a delete keeps the object's links, and live references from outside
  protect their target: the order is refused with `object.referenced` at its end, after the `delete`
  hooks (see [Deleting](api.md#references-rights-and-deletion)). A module whose objects point at
  what gets deleted releases those references first, or in its `delete` hook: an `after` hook may
  add `unlink` (or a `delete` of its own referencing objects) to the order; it runs with the rights
  of the caller, so it needs write on the referencing object. Name the live object as `id` of the
  `unlink` (`{"op": "unlink", "id": <live>, "end": …, "target": <deleted>}`), whichever side holds
  the reference; `unlink` hooks run for the live end only. A hook releases only references of its
  own module; references of other modules stay and refuse the delete. In the same order, module
  code of a module that names `minKernel` 0.13.0-beta.2 or later still reads the object it
  deleted (other modules get `object.not_found`, as before that release): `get` answers it as it
  was before the order, marked `"deleted": true` at the top level (also when the order changed it
  before the delete), with its `references` as its links are now, and `ends` lists them, with the
  rights the caller had before the order (never over HTTP, never in another order; an object the
  same order or its transaction created is not read after its delete). An `after` hook on
  `delete` can so release the references of its own module:

  ```rust
  // after delete of a note: its children (they hold `parent`) let go of it
  let id = args["id"].as_str().unwrap_or_default();
  let kids: Value = serde_json::from_str(&conn.ends(id, "children", 0, 500)?)
      .map_err(|e| e.to_string())?;
  let ops: Vec<Value> = kids.as_array().into_iter().flatten()
      .map(|c| json!({"op": "unlink", "id": c, "end": "parent", "target": id})).collect();
  if !ops.is_empty() { conn.order(&Value::Array(ops).to_string())?; }
  ```

  A reference that should never keep its target from being deleted is better marked `@weak`
  ([types](types.md)): the kernel ends its links itself. Links have their own events (below).
  Content and text hooks run on every way of writing: orders, `PUT …/content`, `PUT …/texts/…`,
  files written through views and the tools. A `textType` must be a text an object of the type can
  carry (`text.wrong_type`). Hooks of a module not active in a tenant do not run there.
* Hooks on `attach` and `detach` (`type` only, no `end` or `textType`, any phase, default `after`)
  run when a type is attached to or detached from an object, for every type of the object: the
  types it carries before the operation and the type named. A module thus sees a type of another
  module attached to its objects and may refuse it in phase `before`: a hook on
  `massmail:Recipient` runs when `mail:SendOrder` is attached to a mail that carries the
  recipient. Parameters `{"phase", "on", "type", "id", "typeName", "op"}`: `type` the hooked type,
  `typeName` the type attached or detached. The `create` and `delete` hooks of the attached or
  detached type itself run as before (below). In phase `transaction` the kinds `attach` and
  `detach` likewise count for every type of the object, and the entry lists the types in
  `attached` and `detached`.
* Hooks on `hide` and `unhide` (`type` only, no `end` or `textType`) run in any phase (default
  `after`) for the object the operation names, not for its parts hidden with it, also when the
  object was hidden already (or visible already, for `unhide`). They get `{"phase", "on", "type",
  "id", "op"}` with `op` `{"op": "hide", "id", "reason"?}` or `{"op": "unhide", "id"}`. A `before`
  hook reads only and refuses the order by returning an error. Hiding is no update: `update` hooks
  and filter hooks (`enter`/`leave`) do not run for it; showing an object again only writes
  `enter` events for subscribers (see [Hiding](api.md#hiding)).
* Filter hooks (`filter`, `on: "enter" | "leave"`) run after the operations of an order, for every
  object written in it that entered or left the named filter: the state when the order first
  touched the object against its state at the end (created into the filter is `enter`, deleted out
  of it `leave`, also for parts deleted with their whole; out and back within one order nothing).
  A filter of another module must be one of a module in `requires` (`filter.not_required`). Parameters `{"phase", "on", "filter",
  "type", "id"}`. Only the written objects are tested: a change of another object that a filter
  reaches over a path does not count, so a bound filter may not use `%me`, `now()`, `today()`,
  paths over references or `first` (`filter.not_bindable` when the catalog is loaded; time-driven work belongs
  to a schedule). What filter hooks write is tested again, up to depth 16 (`module.depth`).
  A `leave` caused by deleting the object adds `"deleted": true` and `"old"`, the object as the
  order's identity could read it before the delete, with its `references` as `get` shows them.
  An order keeps `old` for at most 1,000 deleted objects (as many as `_written` names one by
  one), an explicit transaction for at most 10,000 over its requests (as many parts as one
  delete takes along); the `leave` hooks of further deleted objects get `deleted` without `old`,
  and nothing fails for it. At the end of an explicit transaction, filter hooks run once on its
  end state; an object a request of it deleted leaves the filters it was in before that request
  (with `deleted` and `old`), also one an earlier request created: so module records made for an
  object within the transaction go with it ([transactions](transactions.md)).
* Hooks on references (`on: "link" | "unlink"`, `type`, `end`) run when a link at end `end` of an
  object of the type is made or ended (by link id or by end), in phase `before` or `after`, with
  `{"phase", "on", "type", "id", "end", "other", "reference", "op"}` (`id` the object at the end,
  `other` the object at the other end). `end` must be an end an object of the type can have
  (`path.unknown_step`).
  `end` is the bare end name; it cannot be qualified with a type (`ns:Type.end`). It must name
  exactly one end among the types that can be on one object with the hooked type: the type itself,
  its supertypes and subtypes, the types it requires, brings or imprints on, and the types that
  require, bring or imprint on it. A facet with `@requires(Host)` that declares `room` while the
  host declares `room` too makes `end: "room"` ambiguous for hooks on either type, and the catalog
  is refused when it is loaded (`path.ambiguous`); an end of the same name that another module
  brings does not count ([Names shared with other modules](#names-shared-with-other-modules)).
  Rename one of the ends, or hook the opposite end
  of the reference at its other type (`id` and `other` are then swapped). A `create` or `update`
  hook is no substitute: a link or unlink does not run it. `typecat check` resolves the end the
  same way, also with `--server none`.
  The links the kernel makes for a new object fire these hooks like an explicit `link` with the
  same reference, holder and target, in every phase (`before`, `after`, `commit`, and they count
  for transaction hooks): the links of a `create` with `sameWholeAs` to the wholes of the model
  object, and those of each object of a clone (to its wholes, the links taken over, and links of
  objects of the clone made before it that end at it). A `before` hook that refuses one refuses
  the `create` or the clone, so a module guarding the parts of its wholes with a link hook is asked
  for these as well. `op` is the `create` (for a clone, as hooks of a clone see it). In phase
  `before` one end of such a link does not exist yet, and the parameter `new` says which: `"id"`
  when it is the object at the hook's end, `"other"` when it is the object at the other end (for
  a clone this happens for a link held by an object of the clone made before the new one, say a
  whole's clone pointing at the clone of its part). The new object's types come from the
  operation; read only the end that exists. A clone creates its objects one at a time, a whole
  before its parts, each as a step of its own with its own hooks. A link is made in the step that
  creates its second end. So `new` names only the object created in that step; the other end,
  even one from the same clone, exists already and can be read. `new` is absent for explicit
  links and in the phases `after` and `commit`. Hooks fire for these links also when the caller cannot read the whole
  (the module protects its wholes first), before the link's own rights are checked. A whole taken
  from a model object or a clone's source is never named in the answer: a refusal of such a hook
  loses the parameters that name it, and its id in the description and hint. When the caller
  cannot read that whole, a refusal by a link hook for the link to it (also a failure of a `call`
  or `order` the hook made) is answered with one generic error instead, 409 `create.link_refused`
  (`clone.link_refused` for a clone), with nothing of the hook's error: the answer does not tell
  the caller how the module sees a whole it cannot read. Within one explicit transaction this
  holds up to its end. Links the kernel keeps itself (`base:clonedFrom`, references derived from seats)
  fire no link hooks, as before.
  A `link` with `"replace": true` (see [the API](api.md#references-rights-and-deletion)) that
  ends the links at a full end fires, for each link it ends, the `unlink` hooks of both ends like
  an explicit `unlink`, and then the `link` hooks of the new link, in every phase; the `before`
  hooks run before anything changes, and `op` is the `link`. Module code sends it in `order` like
  any other operation, to move a part whose only room comes from its whole. The rights of ending
  those links are checked before any hook runs. An other end the caller cannot read (of a link
  `replace` ends, or of a link an `unlink` by `end` ends) is named by no answer: a hook refusing
  over it is answered with the generic 409 `link.replace_refused` or `unlink.refused`. An `unlink`
  by `end` whose `target` the caller cannot read runs no link hook: it is answered as for a target
  not linked (`reference.not_found`).
* Parameters some hooks get beside the ones above:

  | Parameter | Hooks | Meaning |
  |---|---|---|
  | `new` | `link` hooks in phase `before`, for a link the kernel makes for a new object (`sameWholeAs`, clone) | `"id"` or `"other"`: the end that does not exist yet; absent for explicit links and in other phases |
  | `deletedWith` | `delete` hooks (`before`, `after`, `commit`) of a part deleted with its whole | the id of the object the delete named; absent when the object itself is deleted |
  | `clonedFrom` | `create` hooks of a clone (every phase) | the id of the object's own source |
* Phase `commit` (deprecated, use phase `transaction`; it keeps working) (any hook on a type or on
  references) runs once per hook and object at the end of
  the order, after all operations and filter hooks, with a read-only handle on the end state
  (references included): checks across several operations (schedules, fixing a record) return an
  error to refuse the whole order. Parameters `{"phase": "commit", "on", "type", "id", …,
  "triggers"}`: `triggers` lists every event of the order that called the hook for this object,
  in the order's sequence (`create` and `update` of one object in one order: one call, two
  triggers). The same event stands there twice when it happened twice: two updates of one object
  give two `update` triggers. When several hooks with the same `op` and the same `type` match one
  event, it counts once.
* Phase `transaction` (`type`, no `end`, `filter` or `textType`) runs once at the end of every
  order that changed objects of the type (or of a subtype), with the list of those objects:
  `{"phase": "transaction", "type", "changed": [{"id", "kinds", "deleted", "by"}], "page", "pages"}`.
  `by` is the account that wrote the change: the identity of the code that ran the operation (a
  module's carrier acting through `impersonate`, not the person who called the operation; a
  client's own order: its account), one id, or a list of ids when several accounts changed the
  object in the order. `by` and `me()` are both account ids (UUIDs); in a transaction hook `me()`
  is the module's first carrier, so comparing `by` with `me()` finds exactly the writes of that
  carrier.
  `kinds` lists what happened to the object in the order, each kind once: `create`, `update`,
  `delete`, `attach`, `detach` (a type attached or detached; the entry names them in `attached`
  and `detached`, sets without an order), `link`, `unlink` (a link at one of its
  ends made or ended), `content`, `text`, `freeze` (frozen by the order, also an `@autoFreeze`
  type created; only the object frozen is listed, not the parts frozen with it, and freezing
  is no change of a whole above it) and `part`: a part of the object (`@partOf`, at any level
  below it) was created, changed, deleted, linked to it or moved to another whole (the old and
  the new whole get `part`). An object created and deleted in the same order is listed with
  `["create", "delete"]` and `"deleted": true`. What is deleted along with an object (its parts,
  see [Deleting](api.md#references-rights-and-deletion)) is listed only where its `delete` hooks
  run (above: a part reached over a reference foreign to its module), with `delete`,
  `"deleted": true` and the types of those modules; otherwise `delete` stands only at the object
  the order deletes, and its wholes get `part`. A refusal of a transaction hook over such a part
  the caller cannot read is the generic 409 `delete.part_refused`. `on` narrows the hook to some kinds, one or a list
  (`on: ["create", "part"]`); without `on` every kind counts. Such a hook checks whether the
  objects fit together: it reads the end state of the whole order, including what the order
  freezes, and refuses the order by returning an error. It only reads (`module.read_only`), and it
  reads as the module's first carrier, not as the caller, with the carrier's rights. The list
  `changed` itself is not filtered by rights: it names every changed object of the type, also one
  the carrier cannot read (`get` then fails); a message of the hook should name only what the
  caller may read;
  a module with a transaction hook declares a carrier (`hook.no_carrier` when the catalog is loaded,
  `typecat.transaction_hook_carrier` in typecat). An object deleted in the order has `"deleted":
  true`; for a module that names `minKernel` 0.13.0-beta.2 or later, `get` reads it as it was
  before the order (marked `"deleted": true`, its `references` as its links are now) and `ends`
  reads its ends, if the carrier could read it before the order, as in `delete` hooks; this also
  holds at the end of an explicit transaction, for an object any of its requests deleted. For other modules it is `object.not_found`, as is an object created and deleted in
  the same order (it did not exist before). The hooks run after the filter hooks, the placement rules and
  the `commit` hooks, in the order of the module requirements (a required module first), within a
  module by type name; more than 100 objects come in pages of 100, one call each (`page` from 0,
  `pages` in all), within the order's time limit. Nothing is recorded for transaction hooks while
  no active module declares one. A hook that wants to answer the end state with a change does it in
  a filter hook of the same order or later, in an order of its own (a schedule or a drone).
* A change of a part is a change of its whole, over all levels: creating, changing, deleting a
  part or moving it to another whole gives every whole above it a new `_version` (once per order,
  however many of its parts the order changes) and reaches the wholes' transaction hooks as
  `part`. Phases `before`, `after` and `commit` of the whole do not run for it. Freezing is no
  change of a whole: freezing a part (or a whole with its parts) versions nothing above it.
  Neither is a derived text (`@derivedTexts`, written with `derive` or `write`, such as OCR or a
  rendering): it versions the part only, and its wholes get no `part`.
* Lifecycle hooks (`on: "activate" | "upgrade"`, nothing else but `op`) run once per tenant as the
  module's first carrier (a module with such hooks must declare one), inside the order that
  activates the module or brings a new version into the tenant: all or nothing, a failing hook
  refuses the activation (or leaves the module's sync of that tenant undone, retried at the next
  start or by the operator; the other modules are synced, and a module whose hooks reach another
  module still waiting for its own upgrade is tried again after it). Until the hooks have run for the
  installed version, the module's operations and schedules in that tenant answer
  `module.upgrade_pending` (409), and so do orders of others that would run its hooks and calls
  of other modules to it; the tenant itself stays open. A module with lifecycle hooks needs
  `module.version` as `MAJOR.MINOR.PATCH` (typecat: `typecat.lifecycle_version`). The hooks write with the carrier's rights, and each run is in the audit trail (action
  `lifecycle`, the carrier as identity). `upgrade` runs only for a higher version (semantic
  versioning; a version that is not one counts as higher when it differs): a recorded version
  above the installed one, as from an older container during a rolling deploy, runs nothing and
  stays recorded. A dry run of an activation does not run the hooks. `activate` gets
  `{"on", "module", "version"}`, `upgrade` `{"on", "module", "from", "to"}` (`from` the version
  the tenant last ran the hooks for). Versions come from `module.version` (in the package's
  `module.json`, which `pack --version` sets, see [Packaging and signing](#packaging-and-signing));
  the tenant records the one it ran. A mandatory module in a new tenant, and a module that was
  active before versions were recorded, run `activate` at their first sync, so write the hooks
  idempotent: find what they set up by an attribute (a purpose), not by id; leave what exists
  alone and add what is missing. Without module code on the server, an activation of such a module is refused
  (`module.no_runtime`) and a sync leaves the version unrecorded. The example module sets up
  `example:Template` objects by `purpose` this way.
* Frozen objects keep their data, also against lifecycle hooks: in the order of an `activate` or
  `upgrade` hook (sections included), an operation that would fail with `object.frozen` is left
  out and answered as if it had succeeded: it is undone together with its `before` hooks (what
  they wrote, what they noted, their lines in the audit trail), and its after and commit hooks do
  not run. This holds per operation, not per `order` call: in `[link A, update frozen B]` the link
  stays and only the update is left out. The sync and the activation report `frozenSkipped`:
  operations left out per explicit type of the object (the first by name; `*` when the object is
  unknown), from imprinting the objects left out per imprinted type. An object written twice
  counts twice. A data migration therefore never stops
  at frozen stock, and new required attributes do not reach it. Imprinting at activation leaves
  frozen objects without the new type. Every other order still gets the error. A derived text is
  written as usual (it does not fail at a frozen object with `derive`).
* <a id="hooks-under-a-protection"></a>Protected rooms bind the module's carrier as anyone (see
  [Protected rooms](api.md#protected-rooms)): a hook or an operation that writes inside a protected
  room fails with `room.protected`. The carrier holds `protect` on the module's own rooms (its
  declared rooms and its park room, and what lies below them), so an `upgrade` hook that has to
  change data there lifts the protection, writes, and sets it again in the same order:
  `[{"op": "unprotect", "room": r}, …the changes…, {"op": "protect", "room": r}]`. Everything is
  one transaction, so nobody else writes in between, and a failing hook leaves the protection as
  it was. `unprotect` of an unprotected room succeeds and says nothing: lift and set again only
  rooms whose protection the module sets itself, and read the state with `room-protection`
  (0.13.0, feature `host-room-protection`) where it has to know, for example to skip protected
  rooms in repair work. A room someone else protected stays protected: an `upgrade` hook that
  writes in rooms asks `room-protection` first and passes over the protected rooms whose
  protection the module does not set itself (also a room of its own under a protection from
  above). It notes them in an object of its own that lies outside the protection. No hook tells
  the module that a protection was lifted, so a schedule of the module asks `room-protection`
  again for the noted rooms and does there what the hook left out. That includes giving such a
  room its [room kind](types.md#room-kinds-and-seats) (feature `room-kind-later`): outside the
  hook the carrier that created the room gives it the kind with the same `update`, once the
  protection is gone, without a new version of the module. Giving a protected room its kind in the
  hook is refused like any write there (`room.protected`), also where the room itself is the
  protected one, so the hook passes over such a room rather than fail: a failing hook is undone as a
  whole and leaves the module held in the tenant (`module.upgrade_pending` for its operations, its
  schedules, orders of others that would run its hooks and calls of other modules to it) until its
  next sync. No hooks run on `protect` or `unprotect`. Placement rules run at the end of the order,
  when the room is protected again: a rule that would move a changed object across the protection
  passes it over until a later lift.
* A new version that adds `@requires` to a type (or changes what it requires) does not stop the
  type's existing objects: `@requires` is checked only for objects whose types an order changes
  (see [Types](types.md#when-requires-is-checked)). Attach the host in the `upgrade` hook; what it
  does not reach (frozen objects among them) the sync and the activation report per type as
  `requiresUnmet`, the count of objects that carry the type without what it requires once the
  hooks ran. A supertype cannot be added that way: an install that changes `extends` of a type
  with objects is refused (`install.supertype_changed`), except `base:Folder` added on top (next
  point).
* <a id="late-folder-types"></a>**A type becomes a folder type** (kernel feature
  `folder-supertype`): a new version may declare `extends base:Folder` for a type that has
  objects, drop the type's own `name` and `items` and name them in its `folderTypes` entry
  (`itemsFrom`, `nameFrom`, see [Types](types.md#late-folder-types)). Before the module's own sync
  in a tenant (and before its `upgrade` hook, which may read the objects as folders), the kernel
  gives every object of the type, deleted and frozen ones included, the parts `base:Folder` and
  `base:Structure` with the same id, takes over the links of the old reference into
  `base:Folder.items` and the old value into `base:Structure.name`, and ends the old links and
  empties the old column in the same step. It works in pages of 500 objects, each a transaction
  of its own (`function` `migration`, the kernel as the account) while the tenant is still
  syncing; a page that fails fails the module's sync, and the next sync goes on with the objects
  that still need the move. Whether it is due goes by the data, not by the version the tenant
  recorded: an object of the type without the folder part (a pending one of an open transaction
  counts as there), or with a value left in the old column or a live link left in the old
  reference (a package built again under the same version moves too). An object that carries
  `base:Folder` through another type already gets the old links added to the ones it files (each
  object once) and the old name only where its `base:Structure.name` is empty. An open explicit
  transaction with rows the move would miss or take half (an object of the type it created, a
  pending or ending link of the old reference, a pending or ending row with the old name, an
  object the move takes that it wrote or holds) fails the module's sync with
  `folder.move_blocked` (`module`, `type`); the next sync, after the transaction committed, was
  rolled back or expired, moves the objects. Each object moved gets a version (kind `migration`
  in its version list); a frozen one keeps its content as it was. The install refuses the change
  while any object of the type is a room (`folder.attach_room`), coincident ones included. In
  the sync, which also covers objects made after that check, a coincident room is merged like any
  other folder and a room without the folder part fails the module's sync with
  `folder.attach_room`. The sync report names the move per type as a change `{"id":
  "types.supertype_added", "params": {"module", "type", "supertype", "objects", "frozen",
  "items", "names"}}` (`changeEntries` of the sync); a dry run of the install names the objects
  that would get the folder part (`objects`). Activating a module that was not active moves its
  objects the same way first, under the tenant's sync lock (an instance a later one superseded
  answers `module.stale`; a module that became active meanwhile `module.active`). New compartments of the folder type are not created in the moved
  folders.
* A new version of a module in a tenant (an `upgrade`, not its first activation) lists, in the
  sync's `partsWidened`, its `@partOf`
  references declared without `@inheritsRights` (`{"part", "end", "whole", "reference"}`): their
  parts take every right on their whole now. The kernel keeps these reports (`frozenSkipped`,
  `requiresUnmet`, `partsWidened`) of the last sync that reported any of them with the tenant;
  the operator's `i3cm-server upgrade-012` shows them. A profile whose earlier rows had a condition, a minus right or a block the new
  version drops shows there as `dropped` and holds `upgrade-012 --finish` until the operator
  accepts it; the module's `upgrade` hook is the place to build replacement assignments.
* <a id="moving-assignments"></a>**Moving assignments** (kernel feature `assignment-move`). When a
  new version renames or reorganizes its rooms, the module has to give the same holders the same
  profiles in the new rooms. Its carrier usually lacks the rights of those profiles, so creating
  them would fail with `grant.beyond_own`. A new assignment within the carrier's own rights needs
  nothing more; one beyond them is allowed as a move, when all of this holds:
  * it is written by module code acting as the module's carrier (`impersonate`, or a hook or
    lifecycle hook as the carrier), not in a request made directly as the carrier's account, not
    by a carrier of another module, and not in an explicit transaction. Who called the module's
    operation does not matter: a person calling an operation that impersonates the carrier moves
    assignments just as well;
  * the profile is one of the module's own, without `profileRooms`;
  * the same order ends an assignment of the same profile for the same holder that existed before
    the order, without `profileRooms`; each ended assignment allows one new one (one for one).
    The old assignment may also end with its room: an order that deletes the old room and creates
    the new assignments is a move;
  * the old room and the new room both lie in the module's own rooms (its declared rooms under
    the root and the rooms below them) as the order leaves the tree. For the old room that also
    takes in a room an earlier version of the module declared: the tenant keeps such a room when
    a version renames or drops it, so a move out of it works. The new room lies in a room the
    current version declares. Within those rooms the new room may be a broader one: the module
    owns those rooms and its profiles, so the holder may then hold the profile over more of them
    than before, and blocks and minus rights that limited the holder at the old room do not reach
    the new one;
  * except for the carrier's own rights: when the holder is the carrier itself, or a group the
    carrier belongs to (directly or through groups), the new room is the old room or lies below
    it, so the carrier widens no right it holds itself;
  * the new mask is no wider than the old one: an old assignment with mask `read` allows only a
    new one with `read`, one without a mask allows either;
  * the new assignment keeps one holder throughout the order and still lives at its end (one the
    order ends again refuses the order, its rights acted in between);
  * a group as holder gains no member in the same order, neither directly nor through a group
    below it.

  An assignment of an agent a person invited (a delegated account) is not moved by a carrier
  (unless the carrier holds `grant` at the root): the order is refused with 404 `rights.denied`
  (`reason: delegated`), also when a tenant administrator called the operation; ending one the
  carrier cannot read answers 404 `object.not_found`. The refusal takes the whole order with it:
  leave such assignments out of the move. An invited agent calling the operation itself gets
  `grant.reserved` (see [agents a person invites](api.md#agents-a-person-invites)). Such
  assignments are copies taken when the person invited the agent and do not follow the person
  afterwards; when the module's rooms change, the person adds the new pair
  (`POST /v1/agent-invitations/{id}/assignments`) or a tenant administrator grants it.

  The order of the steps in the order does not matter: the kernel pairs new and ended assignments
  at the end of the order, a new one without a mask first, and an assignment left without a
  partner refuses the whole order with `grant.beyond_own`. A refusal without `reason` means the
  assignment was no move at all: not written by the module's code as its carrier, a profile of
  another module or with `profileRooms`, a new room outside the rooms the current version
  declares, or an explicit transaction. Otherwise `reason` says why: `partner` (no ended
  assignment left for this one: none of the same profile and holder that existed before the
  order, or it lay outside the module's current and former rooms, had `profileRooms`, had mask
  `read` while the new one has none, or is already paired with another new one), `widening` (an
  assignment of the carrier itself, or of a group it belongs to, whose new room is neither the old
  room nor below it), `ended` (the order ended the new one again), `holder` (the new one has no
  holder at the end of the order, or its holder changed), `room` (the new one's room was moved
  out of the module's rooms later in the same order), `groupMembers` (the holder is a group, and
  the order added a member to it or to a group below it). `params.id` names the refused new
  assignment.

  Everything else still applies: `grant` on `base:Assignment` at both rooms (ending the old one
  needs that `grant` at its room, not the profile's rights: a carrier takes its module's own
  assignments back without that limit), the reserved profiles (`grant.reserved`), park rooms (a
  park room is none of the module's rooms here, neither as old nor as new room), protected rooms.
  The new assignment names the room of the ended one in `movedFrom` (the kernel sets it; an order
  that sets it gets `base.managed`). `movedFrom` is an id, no reference; it stays when the old
  room is gone. The order of a move, as the `upgrade` hook passes it to `order(ops)` as the
  carrier:

  ```json
  [{"op": "delete", "id": "<old assignment>"},
   {"op": "create", "ref": "a", "room": "<new room>", "types": {"base:Assignment": {"profile": "dms:clerk"}}},
   {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": "<same holder>"}]
  ```

  `GET /v1/assignments` then lists the new one with `"movedFrom": "<old room>"`.
* <a id="groups-become-seats"></a>**Groups become seats** (kernel feature `seat-adopt`): once a room
  has its kind (set in the `upgrade` hook, or later by the carrier that created the room), the
  module turns a group that stands for a seat into that seat's group with the order operation
  `{"op": "adopt", "room", "seat", "group"}`. The members stay and hold the seat with exactly the
  rights they had: there is no step with more rights. The kernel renames the group
  `seat:<room>:<seat>`, marks it as the seat, and writes the origin of its assignments as the seat's
  (`seat:<module>:<kind>/<seat>`), so from then on the seat group, its assignments and memberships
  are the kernel's, and seat changes of later module versions apply to them. The `seat` hook runs
  once per member with `change: "add"`, and the references derived from the seat are written. Only
  module code of the kind's module running as its carrier adopts (`seat.operation_only` otherwise),
  with the rights of seating (`grant` on `base:GroupMembership` at the room, the limits of granting
  over the seat's profiles); an order of an agent a person invited adopts nothing. Refusals:
  * `seat.adopt_mismatch` (`reason`): `assignments` when the group's live assignments are not
    exactly the seat's profiles at the room (no `profileRooms`, no mask; `missing` the profiles it
    lacks, `extra` `[{profile, room, profileRooms?, mask?}]` the ones beyond); `room` when the
    group does not lie in the room; `member` when the group is itself a member of another group;
    `single` when the seat is `single` and the group has more than one member or a group as
    member; `group` when the object is no group; `members` when a member is not visible to the
    caller (as `seat` asks of its holder: readable, or the caller's own account or group), naming
    no member and no count. In `extra`, an assignment at a room the caller cannot read is left
    out; `hidden: true` says there is at least one. End the group's assignments at other rooms
    and its memberships in other groups earlier in the same order.
  * `seat.adopt_exists`: the seat has its seat group at the room already.
  * a group a module's sync registered answers as for a write on it (`base.managed`).
  * per member the checks of `seat`: `seat.holder_invalid` (`seat`, `assign`, `delegated`,
    `carrier`; also for a group that is a seat group already), and `seat.unknown`,
    `seat.retired` as for `seat`. A deactivated member is kept: `deactivated` is checked by
    `seat` only.
* A lifecycle hook with much to do (tens of thousands of objects) works in sections, each within
  the order's time limit: it answers `{"more": true, "state": …}`; the kernel commits what it did
  so far and calls it again in an order of its own, with `state` (what it handed on, at most 1 MiB
  as JSON, else `module.section_state_too_large`) and `section` (1 for the second call, 2 for the
  third, …) in its parameters; the first call has neither. It goes on until the hook answers
  without `more`, at most 10,000 calls per hook and run (`module.too_many_sections`); the count
  survives a restart. The hooks after it get their parameters without `state` and `section`.
  Until then the module answers `module.upgrade_pending`. After a restart the next sync continues
  with the hook that last answered `more`, with its last `state` and `section`; such a call also
  carries `resume` (the name of that hook's operation). If the module's new code no longer
  declares that hook, the sync fails with `module.section_hook_gone`; if a newer version arrives
  meanwhile, the unfinished sections are dropped and the new version's hooks run from the start.
  Write such hooks so that a section can run twice.
* <a id="hook-reports"></a>**Hook reports** (kernel feature `hook-report`). The answer of a
  lifecycle hook is a JSON object; the kernel reads `more` and `state` (sections, above) and
  `report`, and ignores any other field. `report` is any JSON value (an object is expected;
  `null` counts as none) that says what the hook did, for example `{"created": 12, "skipped": 3}`.
  Only the report of the last answer counts, the one without `more`; reports of earlier sections
  are ignored, so a hook in sections carries its running totals in `state` and reports them at
  the end. The kernel keeps at most 16 KiB of it, serialized (`MAX_HOOK_REPORT`); a larger report
  is replaced by `{"truncated": true, "bytes": n}` and a warning goes to the log (module, tenant,
  hook, bytes).
  Once the order that ran the hooks is committed, the kernel writes the report to the server log
  at `info` (`lifecycle hook report`, with `module`, `tenant`, `hook`, `op`, `from`, `to`,
  `report`) and puts it into the module's entry of the sync report: `modules` of the tenant's
  sync (the answer of `GET /v1/operator/modules/sync/{job}`, per tenant and in its `report`)
  carries per module `{"hook": "upgrade", "from": "1.0.0", "to": "1.1.0", "report": {…}}` (`from`
  is `null` for `activate`); an activation answers it as `hookReport`. A failed activation logs
  and reports nothing; in a sync this holds per module: a module whose sync fails has no entry and
  no log line, the other modules keep theirs. The retry runs the hooks again for reports of its
  own. A run in
  sections that resumes (after a restart or a failed sync) still carries the reports of the hooks
  that ended in sections already committed. A module whose hooks gave no report has no entry, and
  `modules` is absent when no module has one. With several hooks on the same `on`, each report is
  logged and the entry carries the last one. A hook whose operation is marked `secretResult`
  gives no report: the kernel neither logs nor keeps it. A report is a summary for the operator,
  not data: keep it to counts and short notes, and never put personal data or secrets in it.
* Schedules are module generators: they run per tenant in the identity of the module's first
  carrier, exactly once per occurrence even with several main containers (rules as for
  [generators](api.md#generators); module generators may run more often than hourly). In a
  development tenant its administrator runs a schedule once on demand with
  `POST /v1/modules/{m}/schedules/{op}/run` (same identity, parameters `scheduled` and
  `onDemand: true`; audited with who asked; refused while a run of it is in progress or when the
  carrier is deactivated).
* `generator` on a connection manages the module's own generators in the open order:
  `{"action": "create", "rrule": "...", "target": {"op": "ns:op", "params": {}}, "name": "..."}`
  (an operation of this module, running as the handle's identity: the user the code runs for, or a
  carrier after `impersonate`), `update` (`id`, `rrule`, `target`, `state`), `remove`, `list`. Use it
  for series a user started: each run has that user's rights at the time. A module offers a carrier
  for tenant generators with `forTenantGenerators: true`. Generators and their templates are
  objects only the kernel writes (`base:Generator`, `base:GeneratorTemplate`): a change through
  `generator` is a version under the order's transaction, and an order that writes either type
  directly is `base.managed`. The tenant's time zone is in `base:TenantSettings`, which only
  `base:admin` reads; module code gets the zone, now and today in it, and the instant of a
  wall-clock time there with `tenant-time` (WIT 0.12.0; `me()` answers only the account id), and
  filters compare with `today()`.

Build and run:

```sh
cd ops && cargo build --release --target wasm32-wasip2
mkdir -p ../modules && cp target/wasm32-wasip2/release/<crate>.wasm ../modules/<module>.wasm
i3cm-server serve --modules-dir ../modules
```

### Agent accounts of a module

A module that connects agents (a messaging bridge, an assistant) makes an agent account for the
person who asks, with the functions of 0.11.0 above
([0040](../decisions/0040-modules-make-agent-accounts-for-the-person-who-asks.md)):

* **Who asks:** the account that started the request, when it is an active person (not an agent
  or a drone) and asks with a token that was not made in a browser session: the device cookie, or
  a token made through it, answers `agent.token_required` (403), since page code of a module could
  send it. The person runs such an operation with `i3cm op <module> <operation> [--param
  KEY=VALUE]…` or another client with a token of their own; the module's page can tell the
  person to ([API](api.md#agent-accounts-of-a-module)). Only the operation the request started
  and calls into the same module (also through `impersonate`) know the person; hooks, schedules,
  generators, view providers and calls from other modules do not, and there
  `create-agent-account`, `issue-redeem-code` and `activate-account` answer
  `agent.not_requested` (409).
* **As whom:** the writing functions need a handle of a carrier of the module (`impersonate`;
  `module.not_carrier` otherwise) that may write (`module.read_only`). They act only on accounts
  whose `origin` is `module:<this module>` (`agent.not_found`, 404, for any other, also for one of
  another module).
* **Failures abort the order:** a writing function that fails aborts the whole order, also when the
  code catches the error and also for a bad argument or a read-only handle; the request answers
  that function's error, as for a failed `order`. The reading functions (`account-info`,
  `sponsor-of`) never abort, so a module checks with them first. Each success writes an audit line
  (`agent.create`, `agent.code`, `agent.deactivate`, `agent.activate`, `agent.revoke_tokens`,
  `agent.set_sponsor`) naming the account, never a code.
* **Codes:** `issue-redeem-code` runs only in an operation the request started that is marked
  `secretResult: true` (`module.secret_result_needed` otherwise): its answer is never kept, a
  repeat with the same `Idempotency-Key` answers `idempotency.secret_result` (409). Only the
  sponsor gets a code (`agent.not_sponsor`, 404), only for an active account (`agent.inactive`);
  `ttl-minutes` outside 1 to 60 is `invitation.ttl`. A code yields a token of 90 days; the account
  renews only with a new code from its sponsor (`POST /v1/tokens` for itself never outlives its
  current token). Neither a new code nor redeeming it ends the account's earlier tokens: each
  redemption adds one more. To replace the tokens, call `revoke-tokens` first (it also ends the
  open code), then `issue-redeem-code`. These codes do not show in
  `GET /v1/agent-invitations`.
* **Limits:** such an account never grants and has no guardian role. A profile that administers,
  grants, places, removes or blocks (itself or through what it includes) gives it nothing, also
  through a group; only the module's carrier and its sponsor make its assignments and memberships,
  never of such a profile (`grant.agent_reserved`, 404, with `reason` `admin`, `guardian`,
  `reserved` or `notSponsor`). Anyone with the right ends them. Only the kernel sets `origin` and `deactivatedBy`
  (`base.managed`).
* **A profile for another module's agent:** a module that manages agents another module made may
  give such an account one of its own profiles
  ([0045](../decisions/0045-a-module-gives-another-modules-agent-a-profile-of-its-own.md)). Your
  module's carrier (`impersonate`) creates the assignment in an `order` of your module's code, and
  all of these must hold: the profile is your module's (`<your module>:…`) and neither it nor a
  profile it includes carries `grant` (`reason` `profileGrants`); the assignment lies in a room of
  your module's own tree, a declared room outside the park or a room below one (`foreignRoom`);
  and the operation was started by a request of the account's sponsor, with a token not made in a
  browser session (`notSponsorRequest`). As under "Who asks", only the operation the request
  started and calls into the same module count, never a hook, schedule, generator, view provider
  or call from another module; a browser session answers `notSponsorRequest` here, not
  `agent.token_required`. The limits above apply too (`admin`, `guardian`, `reserved`). A
  membership, a profile of another module and every other case stay `notSponsor`. Your carrier
  ends such an assignment in any request; the carrier of the module that made the account cannot
  (it holds no rights in your rooms). `set-sponsor` leaves the assignment in place; from then on
  only the new sponsor's request makes another.
* **How many:** a person sponsors at most 20 accounts of one module (`agent.module_limit`, 409).
  Switched-off accounts count, whoever switched them off: they can be switched on again. Deleted
  accounts do not count: a module that replaces an agent deletes the old account rather than
  switching it off, and the person can make a new one. An account passed to another sponsor
  (`set-sponsor`) counts for the new sponsor only.
* **Deleting one:** an agent account of a module is an ordinary object: it is deleted with
  `{"op": "delete", "id": …}` in an `order` (or `DELETE /v1/objects/{id}`) by whoever holds
  `delete` on `base:AgentAccount` in its room. A module that deletes its own agents gives its
  carrier a profile with that right in the rooms where it puts them (for example
  `{ sign: "+", art: ["read", "delete"], types: ["base:AgentAccount"], room: "<module>/agents" }`)
  and deletes through the carrier's handle; the right reaches every agent account in those rooms,
  so the module checks with `account-info` first that it is one of its own. The sponsor deletes
  one only with such a right of her own; an administrator always can. Deleting ends the account's sponsor
  link, assignments and memberships with it; as for any delete, ending those needs the right to
  end an assignment or `grant` on a membership. `grant.agent_reserved` and `base.managed` do not
  stand in the way. A deleted account is no account of the module any more: the functions above
  answer `agent.not_found` for it.
* **Lifecycle:** when the sponsor is deactivated or deleted, so are the sponsor's module agents.
  A deleted sponsor stays named: `sponsor` of `account-info` and `sponsor-of` keep its id without
  any mark, so a module that acts on the sponsor checks first that it still exists (`get`).
  The kernel records who switched an account off (`deactivatedBy`: `module`, `sponsor` or
  `admin`). `activate-account` switches on only an account the module switched off, in a request
  of its sponsor (`agent.not_sponsor`; `agent.deactivated_outside`, 409, otherwise). An account
  switched off by an administrator or with its sponsor comes back only through an administrator,
  and never while the sponsor is inactive (`agent.sponsor_inactive`, 409). `set-sponsor` needs a
  request of the guardian role (`rights.denied`) and an active person as the new sponsor
  (`agent.bad_sponsor`); it ends the open code, but the tokens issued so far and the assignments
  stay (end them with `revoke-tokens` and `order`).

| Error | Status | When |
|---|---|---|
| `agent.token_required` | 403 | the person asks through a browser session |
| `agent.not_requested` | 409 | no person asked: a hook, schedule, generator, view provider, another module, an agent |
| `module.not_carrier` | 400 | a writing function on a handle that is no carrier of the module |
| `module.read_only` | 400 | a writing function on a read-only handle (a data source, a before hook) |
| `object.bad_id` | 400 | an account that is not a UUID |
| `agent.not_found` | 404 | not an agent account of this module, or not visible to the caller |
| `agent.bad_name` | 400 | a name empty, longer than 100 characters or with control characters |
| `agent.bad_room` | 400 | a room outside the module's own tree, or a park room |
| `agent.module_limit` | 409 | a 21st account of one module for the same sponsor (switched-off ones count, deleted ones not) |
| `grant.reserved` | 404 | `revoke-tokens` in an order of an invited agent (`reason: delegated`, `type: token`) |
| `grant.agent_reserved` | 404 | an assignment or membership the module may not make (`reason`: `admin`, `guardian`, `reserved`, `notSponsor`; for another module's account `profileGrants`, `foreignRoom`, `notSponsorRequest`) |
| `module.secret_result_needed` | 400 | `issue-redeem-code` outside an operation marked `secretResult` that the request started |
| `agent.not_sponsor` | 404 | a code or a switch-on asked by someone other than the sponsor |
| `agent.inactive` | 409 | a code for a deactivated account |
| `invitation.ttl` | 400 | `ttl-minutes` outside 1 to 60 |
| `agent.deactivated_outside` | 409 | switching on an account an administrator or the sponsor's deactivation switched off |
| `agent.sponsor_inactive` | 409 | an administrator switches one on while its sponsor is inactive |
| `agent.bad_sponsor` | 400 | `set-sponsor` to an account that is no active person |
| `rights.denied` | 404 | `set-sponsor` outside a request of the guardian role (`reason` `guardian`) |

```ts
export const carriers = [ { name: "system", profiles: [] } ];
export const operations = [
  // create-agent-account (and the account's assignments, through the carrier)
  { name: "connect", impersonates: ["system"], humanOnly: true },
  // issue-redeem-code
  { name: "pairingCode", impersonates: ["system"], humanOnly: true, secretResult: true },
];
```

### View providers

A default view can name a data-source operation as its view provider
(`@defaultView({ icon, provider: "describeMail" })`, see [types.md](types.md#view-providers)).
The kernel calls it when a mixed list (the default views, the search) shows objects of the type,
once per type with all objects of the page whose answer is not cached (possibly fewer than the
page; after a change only some). Compute each object's values from that object and what it links
to, never from the other objects of the call. The parameters:

```json
{"type": "mail:Mail", "lang": "de", "aspect": null,
 "objects": [{"id": "…", "values": {"subject": "Invoice March", "status": "open", "…": "…"}}]}
```

`lang` is the language the answer is given in (from `Accept-Language`); `aspect` is the aspect the
list was asked in (`aspect` of the request), else `null`. Field labels and messages are looked up
in them; return language-dependent values in that language too. `values` are the attributes of the
type and its supertypes that the caller may read, as the Fluent messages see them; a value whose
JSON is larger than 4 KiB (a long text, a large structure) is left out, and a call whose input
would exceed 1 MiB fails (`defaultView.provider_input_too_large`): read such values with `get` if
you need them. The operation answers, for any of these objects:

```json
{"objects": {"<id>": {"values": {"senderName": "Billing department", "attachments": 2},
                     "fields": [{"key": "sender", "value": "Billing department"}]}}}
```

* It runs in the identity of the person or agent who asked, never as the module's carrier, and it
  only reads: a write is refused with `module.read_only`, and its transaction is rolled back.
  Everything it reads goes through `get`, `query`, `ends` and the other host functions, so a
  linked object the caller may not read is not there for it (`get` fails, `references` leave it
  out); a hidden one is there only for a caller who may hide it, and in lists only when the
  request asked with `?hidden=true`. Handle missing objects as a normal case.
* `values`: text (at most 1000 characters), numbers, booleans or `null`, at most 50 per object,
  names of at most 64 letters, digits and `_`, starting with a letter. They are variables of the type's name
  and description messages, beside the attributes (a value overrides an attribute of the same
  name), masked in the Markdown like any value. Return values, not mark-up: the message decides
  what is emphasised.
* `fields`: at most 20 per object, `key` as for values, `value` a text, number or boolean
  (as text, at most 1000 characters), each key once. The label is the module's message
  `<ns>-<Type>--field-<key>` (fallbacks in [types.md](types.md#view-providers); without any, the
  key is shown). typecat does not check that the label exists.
* An object left out of the answer gets no values and no fields; an answer that names an object
  it was not given, carries other keys than `objects`, `values`, `fields`, `key` and `value`, gives
  a field key twice, is larger than 1 MiB or breaks another limit is refused as a whole
  (`defaultView.provider_bad_answer`).
* All providers of one request have 2 s together (`PROVIDER_BUDGET`); the module's deadline is
  what is left of them. Code that computes without calling the host still gives its thread back
  every 10 ms and ends at the deadline. Its frame has at most 64 MiB of linear memory. At most a
  quarter of the server's database pool (at least one) runs providers at once; a call that finds
  no free slot within the budget is a `timeout` (`defaultView.provider_busy`). Read each linked
  object once per page (several objects often share a sender or a project) and prefer one
  `query` to many `get`s. The example module's `describeNote`
  (`examples/example-module/ops/src/lib.rs`) reads 100 notes and their 10 notes above in about
  0.1 s on a test machine.
* What fails (an error, a trap, the time, a bad answer) leaves the declared view in place and
  says so in `provider` of each entry; the server logs a warning with the module's error. An
  error the module returns itself shows as `defaultView.provider_failed`, its id apart in
  `provider.moduleError` (letters, digits and `_.:-`, at most 64 characters, else `invalid`).
  Answers are reused for the same caller (and the same rights) while nothing is committed in the
  tenant, for at most 60 s, failures and timeouts for 30 s. A provider must therefore not depend
  on the clock to be right, nor on anything outside the tenant's data and the caller (another
  tenant, a drone, the outside world): the cache only notices commits of this tenant. Code
  replaced in a development tenant shows when the answers have aged out.
* A client that wants the list at once, without providers, asks with `views=declared`.
* The provider is an ordinary operation: anybody may also call it with
  `POST /v1/modules/{m}/ops/{op}`, and it then reads with that caller's rights too.

### Panes of agents

A module that runs agents in terminal panes (as drones on hosts) lets people look at a pane and type
into it through the kernel. It declares a type for the pane, with a reference to the agent account,
and two operations:

```ts
// i3cm/types/session.ts
import { ns, Ref } from "@i3cm/lib";
import { AgentAccount } from "@i3cm/base";

/** The pane of one agent; the agent creates it and links it to its own account. */
@ns("runner")
export class Session {
  title?: string;
  agent?: Ref<AgentAccount, "runner">;
}

// i3cm/module.ts
import type { OperationDef, PaneDef, ProfileDef } from "@i3cm/lib";

export const module = { name: "runner", requires: ["base"], version: "1.0.0" };
export const profiles: ProfileDef[] = [
  /** For the agents: register their own pane. */
  { name: "agent", assign: "account", rights: [
    { sign: "+", art: ["read", "write", "create"], types: ["runner:Session"], room: "root" },
    { sign: "+", art: ["read"], types: ["base:AgentAccount"], room: "root" } ] },
];
export const operations: OperationDef[] = [
  { name: "paneShow", directOnly: true },
  { name: "paneKeys", directOnly: true },
];
export const pane: PaneDef = { type: "runner:Session", show: "paneShow", keys: "paneKeys" };
```

* **What typecat checks** (the server does the same when it loads the catalog):
  * `pane.bad_type`: `pane` is not `{type, show, keys}` with three strings, or `type` is not a type
    of this module;
  * `pane.agent_ref`: the type (with its supertypes) has no reference, or more than one, to
    `base:AgentAccount` or a subtype;
  * `pane.unknown_operation`: `show` or `keys` names no operation of the module;
  * `pane.not_direct`: one of them is neither `directOnly` nor `humanOnly`.
* **The agent registers its pane:** its harness creates the object and links it to the agent's own
  account, with the agent's token. The kernel counts a link only when the agent account wrote it;
  links anybody else made to an agent are ignored. Give the agent a profile for this (as above),
  and keep one registered object per agent that a caller can read: with several, the routes answer
  `pane.ambiguous`.
* **Who may look and type:** `GET /v1/agents/{a}/pane` needs `read` on the object,
  `POST /v1/agents/{a}/pane/keys` `write` on the declared pane type (`pane.type`), not on other
  types the object carries. The kernel adds no right of its own: put the object
  where whoever starts the agent gets `write` (with the right to pass it on, if they may), and
  others what they need. Input takes a token of the caller's own, never the browser sign-in
  (`pane.token_required`), so the module's own pages can show a pane but not type into it.
* **What the operations get:** `show` gets `{agent, object}`, `keys` gets
  `{agent, object, keys, enter}`, as the kernel resolved them, in the caller's identity. They run
  only from the pane routes: the operation route and everything else answer
  `operation.pane_only`. Their answer goes back as it is; a snapshot that carries a string `text`
  is printed as such by `i3cm showpane`. Other operations run from the command line with
  `i3cm op` ([agent accounts of a module](#agent-accounts-of-a-module)).
* **How the input reaches the agent** is the module's business (an object its drone works on, a
  queue). The kernel records every input in the audit trail with its length, never its text, in the
  operation's own order (an input whose operation fails leaves no line). What the module keeps of
  an input (an object, a queue, its answer) is its own: keep secrets out of it. A snapshot leaves
  a line without content.
* Errors at the routes: `pane.no_provider`, `rights.denied`, `pane.token_required`,
  `pane.keys_too_long`, `pane.ambiguous`, `operation.human_only` (for a `humanOnly` operation and
  a caller who is no person), and the operation's own errors; see
  [api.md](api.md#panes-of-agents).

## The WIT interfaces as a package

The kernel's WIT interfaces come as one package per kernel version. Module and drone repos pin it
by version and SHA-256 and fetch it over HTTPS instead of copying the WIT files.

```sh
make wit-package                                  # in the kernel repo, or
node tools/typecat/pack.mjs wit . --out dist
```

Both write `dist/i3cm-wit-<version>.tar.gz` and `dist/i3cm-wit-<version>.tar.gz.sha256`
(`<version>` is the kernel version). The archive holds:

| File | Content |
|---|---|
| `wit/module.wit` | the current world `i3cm:module` |
| `wit/worker/worker.wit` | the world `i3cm:worker` (see [workers.md](workers.md)) |
| `wit/compat/` | older versions of `i3cm:module` the kernel still offers |
| `PACKAGES` | one line per WIT package: package id and file, e.g. `i3cm:module@0.13.0  wit/module.wit` |
| `SHA256SUMS` | the checksum of every file above |

The `wit/` tree is the one of the kernel repo, unchanged. The archive is reproducible (files
sorted, file times 0): anyone can build it from the tag and compare the checksum. The compressed
bytes depend on the zlib that Node brings, so another Node release may give another checksum; the
`.sha256` published with the release is the one to pin.

A release publishes the archive and its `.sha256` with the tag, as release assets:

```
https://github.com/i3cm-org/i3cm-base/releases/download/v<version>/i3cm-wit-<version>.tar.gz
```

Until a release carries the archive, build it from the tag with `make wit-package`.

To pin it, name the URL and the checksum, e.g. with `wit-deps` in `wit/deps.toml` of the
component:

```toml
i3cm = { url = "https://github.com/i3cm-org/i3cm-base/releases/download/v<version>/i3cm-wit-<version>.tar.gz", sha256 = "<hex from the .sha256 file>" }
```

This form has not been tried with `wit-deps` yet; check its documentation. The archive holds
`wit/worker/` and `wit/compat/` beside `wit/module.wit`, so a tool that takes the whole `wit/`
directory brings them along.


The archive's `wit/` directory holds `i3cm:module`. A worker takes `wit/worker/worker.wit` from the
same archive.

## Packaging and signing

A module is delivered as a signed package, built by `tools/typecat/pack.mjs` of the kernel:

```sh
node $KERNEL/tools/typecat/pack.mjs keygen keys/        # once: keys/signing.pem (secret), keys/signing.pub (hex)
node $KERNEL/tools/typecat/pack.mjs $KERNEL/types . \
     --wasm ops/target/wasm32-wasip2/release/<crate>.wasm --version 1.2.0 --out dist \
     [--module <repo, package or registry entry of a required module>]... [--key keys/signing.pem | I3CM_SIGNING_KEY]
```

`dist/` then holds:

| File | Content |
|---|---|
| `<name>-<version>.tar.gz` | `module.json` (the module's part of the catalog, with the checked icons and the drone forms), `drones.json` (with `i3cm/drones.json`, [Drone forms](#drone-forms)), `module.wasm`, `i18n/*.ftl`, `ui/*.html`, `ui/<name>/*.js` (browser code), `ui/<name>/icons/*.svg` (the icons of `i3cm/ui/icons/`; a file there that typecat refuses, any file that is no SVG included, stops the packing: `icon.*`), `src/` (the sources under `i3cm/`), `SHA256SUMS`; reproducible (file times 0) |
| `<name>-<version>.tar.gz.sig` | ed25519 signature over the SHA-256 of the package, hex |
| `<name>-<version>.json` | the registry entry for this package |

`module.json` names the package's version: `--version` when given, else `module.version` of
`module.ts` (`0.0.0` without either). When `module.ts` declares another version than `--version`,
`pack` warns with `pack.version_differs` and packs with `--version`; keep both the same. The kernel
takes a module's version from `module.json` only: it refuses a package without one
(`install.no_version`), a package file named `<name>-<version>.tar.gz` (the version starting with
a digit and containing a dot) or a registry entry for another version (`install.version_mismatch`),
and a registry entry for another module (`install.name_mismatch`). A file named otherwise
(`build.tar.gz`) installs with the version of its `module.json`.

A required module is given by `--module` as its repo, its package (`dms-0.4.2.tar.gz`) or its
registry entry (`dms-0.4.2.json`), see [Building against the kernel](#building-against-the-kernel).

A module depends on other code only through published crates and the kernel repository. Such a
module may build on its author's machine and on no other build host, so `pack` warns with
`pack.foreign_dependency` about every git source of its code that is not the kernel repository,
pinned.

What `pack` reads (as TOML, in every spelling TOML allows: tables, dotted keys, inline tables,
quoted keys):

| File | Read |
|---|---|
| every `Cargo.toml` under `ops/` | `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, the same under `[workspace]` and `[target.<cfg>]`, `[patch.<source>]`, `[replace]` |
| `.cargo/config.toml` (or `.cargo/config`) in `ops/` and in each directory below it | the same tables, and `[source.<name>]` with `git` |
| the repo's own `Cargo.toml`, if it declares `[workspace]` | as a `Cargo.toml` under `ops/` |
| the repo's own `.cargo/config.toml` (or `.cargo/config`) | as one under `ops/` |

Directories named `target` or `node_modules` and other hidden directories are skipped. A symbolic
link (file or directory) is followed only if it leads to a place inside the repo.

An entry with `git` passes if the URL is `https://github.com/i3cm-org/i3cm-base` (letter case, a
trailing `/` and `.git` do not matter; `http://`, SSH spellings and user names in the URL count as
another repository) and it is pinned: `rev` is a commit id (7 to 64 hex digits) or `tag` names any
tag. Anything else is named: another repository, `branch`, no pin, a `rev` that is no commit id. A
file that is no valid TOML gets one warning that it was not read. Each warning names the file and
the line of the git URL, on stderr (in a GitHub workflow also as a `::warning` annotation) and in
`warnings` of the result printed on stdout:

```text
pack: warning pack.foreign_dependency: ops/logic/Cargo.toml:5: dependency mdplain: git ssh://git@github.com/someone/private.git is not https://github.com/i3cm-org/i3cm-base (…)
```

It is a warning: the package is written all the same. The result on stdout always has `warnings`
(empty when there are none); the registry entry file carries none.

Not covered: `path` dependencies (also those that leave the repo), cargo configuration outside the
repo (the build host's own), registries other than crates.io (`registry = …`), and git sources
given on the command line or in the environment (`--config`, `CARGO_*`).

A module without code packs without `--wasm`. The release workflow of
`examples/example-module/.github/workflows/release.yml` packs and attaches the files to a GitHub
release on every tag `v*`; it needs the secret `I3CM_SIGNING_KEY` (for modules of i3cm-org the
organisation's key).

### Checking a package as the kernel loads it

`i3cm-server module check` runs the checks of the kernel's start and of an installation on module
packages, without a database. A package that passes here passes every check the kernel makes
without a database and without the instance's keys. A package that fails would be refused at
installation, or left out at the start:

```sh
i3cm-server module check dist/mail-0.14.0.tar.gz dist/dms-0.5.0.tar.gz
docker run --rm --network none -v "$PWD/dist:/check:ro" ghcr.io/i3cm-org/i3cm-kernel:v0.12.8 \
    module check /check/mail-0.14.0.tar.gz /check/dms-0.5.0.tar.gz
```

The image runs as user 10001, so the files must be readable for everybody.

Give the modules your module requires as well, as packages (`<name>-<version>.tar.gz` or `.tgz`)
or as module parts (`<name>.json`, the module's part of a catalog as `module.json` holds it, for
the catalog checks only). The base catalog is `--catalog` (`I3CM_CATALOG`). The bundled modules
(`--bundled`, `I3CM_BUNDLED_MODULES`; `--no-bundled` leaves them out) join first, and a file
named replaces a bundled module of its name. In the kernel image both are set, so the image checks
against exactly the catalog and bundled modules it starts with. The check runs:

* the checks of each package, as an installation makes them: one module, never `base`, its
  `minKernel` and `kernelFeatures`, its drone forms, its browser files in its own places, its
  version (declared in `module.json`, else `install.no_version`; a file named
  `<name>-<version>.tar.gz`, the version starting with a digit and containing a dot, for another
  version fails with `install.version_mismatch`; the file-name check applies to `.tar.gz` names
  only);
* the checks of each module part and the merge with the base catalog, as at the start. A module the
  start would leave out (`module.bad_part`, `module.kernel_too_old`, `module.kernel_feature_missing`,
  `module.conditions_unsupported`, `module.drones_invalid`, `page.*`,
  `profile.guardian_not_allowed`, or a module it requires left out) is an error here;
* the model (paths, hooks and their ends, aspects, profiles) and the translations;
* the code of every module with operations: `module.wasm` is compiled and linked against the
  kernel's interfaces (every WIT version the kernel keeps), as the start does. The named filters
  that hooks are bound to must resolve. A module part has no code, so its code is not checked;
* a check that every module a module requires is among those given (`module.requires_missing`).
  The start would load a module whose required module is missing, but no tenant could activate
  it.

Not checked: signatures and trust (the instance's keys, the packages recorded in
`module_install`), the schema changes in the database (an attribute stored with another type, the
supertypes of a type with objects), and the module sync per tenant.

The report is JSON on stdout; with an error in it, the exit status is 1. A wrong call gives exit
status 2 and no report: a file name that ends in neither `.tar.gz`/`.tgz` nor `.json`, a file that
cannot be read, or a module named twice. A package that cannot be unpacked is an error in the
report (`package.unreadable`); an error of a file names it in `params.file`.

```json
{"ok": false, "kernel": "0.12.8",
 "modules": [{"name": "base", "from": "kernel", "code": "none"}, {"name": "mail", "version": "0.14.0", "from": "mail-0.14.0.tar.gz", "code": "checked"}],
 "errors": [{"module": "mail", "error_id": "module.requires_missing", "description": "requires the module dms, which is not among the modules checked; no tenant could activate mail; give the package of dms as well"}],
 "not_checked": ["signatures and trust: …", "the database: …", "the module sync per tenant at the start …"]}
```

`code` is `checked`, `none` (no operations) or `not checked` (a module part). When the model
itself fails (for example `aspect.unknown_name`), `modules` is empty.

`typecat check --server <i3cm-server>` (or `I3CM_SERVER`) runs the same command on the parts of
the modules given with `--module`, against the catalog it built from the kernel's types and
without the bundled modules. Parts carry no code, so this checks the catalog and the model, not
`module.wasm`. A server without `module check` gets `catalog check`, which covers the model only.
The shared CI workflow of i3cm-org (`push.yml`, input `kernel-check`, on by default) packs the
module on every push. It then runs `module check` in the kernel image of the module's `minKernel`
(at least 0.12.8), with the modules from `module-deps` (packages, code checked) and `module-dirs`
(parts, code not checked). A module repository needs no job of its own for it.

### Drone forms

A module that needs a drone, a worker outside the kernel running in a container of its own, says
so in `i3cm/drones.json`: the drone forms it brings, in the drone manifest schema (format 2, the
schema of `i3cm-start`). `pack.mjs` carries the file as `drones.json` in the package and the same
section in `module.json` under `drones`.

```json
{"format": 2, "drones": {"shipper": {
  "image": "ghcr.io/i3cm-org/i3cm-backup", "size": "S",
  "egress": [{"host": "backup.example.org", "port": 443}],
  "data": "required", "dataMb": 1024, "stopGrace": 300,
  "profiles": ["backup:shipper"]
}}}
```

A form's name is a lower-case letter, then lower-case letters, digits and `-`, at most 32. Its keys
(nothing else: no capabilities, mounts, ports, environment, users or commands; settings of a drone
belong in `base:DroneConfig`):

| Key | Value |
|---|---|
| `description` | text, at most 200 characters |
| `image` | registry and name, never a tag or digest (the digest comes from the signed list); required |
| `size` | `S`, `M` or `L`; required |
| `tools` | `{"name", "image", "version"?, "size"?, "count"?, "assets"?}`; `count` 1 to 4, the counts of all tools add up to at most 4; at most 2 asset names; the names `kern`, `egress`, `drone` and `relay` are reserved |
| `egress` | fixed outbound targets `{"host", "port"}`, TLS with SNI on 443, 465 or 993; at most 10 |
| `egressDynamic` | a frame for targets that are tenant data: `{"port", "max"}`, one entry per port, the maxima adding up to at most 20 |
| `data`, `dataMb` | `none` (the default), `optional` or `required`; `dataMb` 1 to 102 400, required unless `none` |
| `hostSecret` | `true` or `false` |
| `secrets` | at most 8 names |
| `stopGrace` | seconds, 0 to 600 |
| `profiles` | the profiles the drone account needs; shown, not assigned: name them in the module's documentation, because the tenant's administrator assigns them by hand |

The kernel checks the section when the package is installed and when it loads the module
(`module.drones_invalid`, with `path` and `reason`; a module part that fails is left out, not the
start); `module.json` and `drones.json` must agree. When the module is activated in a tenant, the
kernel requests one deployment per form in the operator tenant, with a drone account in the tenant
(`drone:<module>:<form>`, no profiles, `base:Registered` with key `<module>:drone:<form>`, see
[module records](types.md#module-records)); an operator approves it and the host's controller
starts the drone ([api.md](api.md#hosts-deployments-and-the-bridge-for-drone-tokens)). Without an
operator tenant the activation only warns (`warnings` in its answer); the deployment is requested
at the first start of the server after the operator tenant exists.

## Registry

The registry (`i3cm-org/i3cm-registry`, file `registry.json`) only locates packages; trust comes
from the operator's keys, never from the registry:

```json
{ "modules": [
  { "name": "example", "version": "0.6.0", "requires": ["base"],
    "sha256": "<hex of the package>",
    "package": "https://github.com/i3cm-org/i3cm-example-module/releases/download/v0.6.0/example-0.6.0.tar.gz",
    "signature": "https://…/example-0.6.0.tar.gz.sig",
    "key": "<hex public key, informative>" } ] }
```

`package` and `signature` are URLs or file paths. The entry's `name` and `version` must be those
of the package's `module.json` (else `install.name_mismatch`, `install.version_mismatch`). The
installer refuses a package whose checksum differs from the entry or whose signature matches none
of the trusted keys (see below). An entry
without `signature` is not installed (`registry.no_signature`), also on a development instance
that allows unsigned packages (install such a package from its file); an entry the server cannot read
(a field missing or of the wrong kind) is left out with a warning in the log. Neither keeps the
other entries from being listed and installed. An unreadable entry that is the version named, or
a newer release than the one the installer would take, or the module has no other release that
can be installed, stops the installation with `registry.unreadable_entry`, so it never falls back
to an older version unnoticed.

Without a version, the installer takes the newest release of the module by SemVer (`0.10.0` after
`0.9.0`). A pre-release such as `0.10.0-rc.1` and an entry whose version is no SemVer version are
never taken as the newest (`1.0` is no SemVer version); they are installed only when named. When the module has only
pre-releases, the installation stops with `registry.only_prereleases`; when no entry of it has a
SemVer version, with `registry.bad_version`. Both name the versions found.

## Activation

A tenant has the base and the mandatory modules from its creation. In `module.ts`, `mandatory` is
`true` (active in every tenant), `false` (the default) or `"development"`: active in every
development tenant (in a new one from its creation, in an existing one after the module sync at
the next start) and in no other tenant, also not where an earlier version of it was activated;
such a module also declares `developmentOnly: true` (`typecat` refuses it otherwise,
`typecat.mandatory`), so that it cannot be activated elsewhere (`module.development_only`):

```ts
export const module = { name: "studio", requires: ["base"], mandatory: "development",
  developmentOnly: true, minKernel: "0.12.2" };
```

`typecat` writes the word `"development"` into the catalog. Kernels before 0.12.2 read `mandatory`
as true or false only: they refuse to install such a package with a parse error of `module.json`
("expected a boolean") and do not start with its files in the modules directory.

A mandatory module brings the modules it requires: every module in its `requires` chain is active
wherever it is (from 0.12.4 on), also one that is not mandatory itself; a module only for
development tenants stays out of other tenants all the same. A module that becomes mandatory with
a new version, or a mandatory module that starts to require another one, is activated by the
module sync in every existing tenant at the next start, with its chain: rooms, profiles and
carriers are created and its `activate` hooks run (in a tenant where they fail, the module is held
and the other tenants go on). The sync takes modules after the modules they require; when a
requirement is held in a tenant, the mandatory module is held there too (`module.requirement_held`)
until a later sync gets the requirement through. Write `activate` hooks of a module that may become
mandatory so that they also work in a tenant that has data already. Dropping a requirement of a
mandatory module deactivates the required module in every tenant that had it only through the
chain (its data is hidden, not removed): say so in the release notes, so tenants can activate it
explicitly.

`minKernel` names the smallest kernel version the module runs on, as `MAJOR.MINOR.PATCH`,
optionally with a SemVer pre-release (`"0.13.0-alpha.2"`, from 0.13.0-alpha.2 on; identifiers of
letters, digits and hyphens separated by dots, numbers without leading zeros, no build metadata)
(`typecat.min_kernel` otherwise; a catalog not built by `typecat` with another form is refused as
`module.bad_part`); `typecat` copies it into the catalog. A kernel older than that refuses to
install the package (`module.kernel_too_old`) and leaves the module out at start if its files are
there anyway (with the modules that require it); the start goes on. With a pre-release, versions
are ordered as SemVer: `0.13.0-alpha.1` < `0.13.0-alpha.2` < `0.13.0-beta.1` < `0.13.0`, numeric
identifiers as numbers (`alpha.10` after `alpha.2`). Without one, a pre-release kernel counts as
its release (kernel `0.12.2-rc.1` meets `minKernel: "0.12.2"`), as before: name the pre-release
when the module needs something that came with a particular pre-release. Kernels before 0.12.2 do
not know the field and ignore it; kernels from 0.12.2 to 0.13.0-alpha.1 refuse a pre-release in
it as `module.bad_part` (on install and at start).

`minKernel` also decides one answer to the module's code: `get` and `ends` answer an object the
running order deleted (marked `"deleted": true`) only for a module that names `minKernel`
0.13.0-beta.2 or later; a module that names an older version or none gets `object.not_found`
there, as on kernels before 0.13.0-beta.2. See "Deleting and references" under
[Errors of module code](#errors-of-module-code).

`kernelFeatures` (from 0.13.0-alpha.2 on) lists features the module needs, by the names the
kernel lists under `features` in `GET /v1/version` (for instance `["module-transactions"]`;
`typecat.kernel_features` for anything but a list of such names). A kernel that does not list
every one refuses to install the package (`module.kernel_feature_missing`, naming the feature) and
leaves the module out at start if its files are there anyway (with the modules that require it).
Prefer it to `minKernel` when the module depends on one capability rather than on a version.
Kernels before 0.13.0-alpha.2 ignore the field: set `minKernel` as well when the module must not
load on them, with a pre-release (`"0.13.0-alpha.2"`): a plain `"0.13.0"` is met by
0.13.0-alpha.1.

```ts
export const module = { name: "ledger", requires: ["base"], minKernel: "0.13.0-alpha.2",
  kernelFeatures: ["module-transactions"] };
```

The installer also compiles the package's code (`module.wasm`, of a module with operations) and links it against the
interfaces of the kernel it runs in, as the start does: code that imports an interface the
kernel does not offer, or offers with another type (a component built against a WIT version
the kernel does not keep), is refused with `module.code_mismatch` (params `module`, `import`,
`kernel`), code that does not compile with `module.code_invalid`; nothing is written. Code that
does not fit and is in the modules directory anyway leaves its module out at start (see the
operator guide).

Other installed modules are activated by the tenant administrator:
`POST /v1/modules/{name}/activate` checks that required modules are active, creates the module's
rooms, profiles and carriers, applies imprinting rules to existing objects, runs its `activate`
hooks, all or nothing, and reports the new rights (`red` where they reach the root room or types
of other modules). A `report` of its `activate` hooks is in the answer as `hookReport` (see
[hook reports](#hook-reports)). `?dry_run=true` gives the same answer and keeps nothing. Types of
modules not active in a tenant do not exist for it. The carriers' profiles are assigned by the
kernel, as in the module sync.

In the same order the kernel records the module as objects (see
[module records](types.md#module-records)): a `base:Module`, a `base:Profile` per profile, and
`base:Registered` on each declared room (key `<module>:<path>`), on each carrier (key: the
carrier's name, `<module>:<name>`) and on the drone account the kernel made for each of its drone
forms (key `<module>:drone:<form>`); the park room carries none, `base:Module.park` names it. So
module code tells the accounts that act for a module by this mark: a drone account the tenant made
itself (`POST /v1/drones`, login `drone:<name>`) carries none, even when it is deployed, nor does
one a tenant gave a form's login (the kernel registers only an account it created for the form); a
registered drone account is no carrier (it acts with the profiles the administrator gave it). The
tenant places, removes and moves it like any other account, and may delete it while no approved or
running deployment holds it.
Carriers and room paths share these keys: a carrier named like a declared room path is refused when
the package is loaded (`carrier.name_taken`). A room path two modules declare is one room,
registered by the module that created it. Every module sync brings the objects to the installed
package: an upgrade updates the same objects, found by name and by `base:Registered.key`; a tenant
that has none yet gets them at its next sync. The kernel still works from its own tables; the
objects show the same state. Module code never writes them (`base.managed`), and never places,
moves or deletes a registered room or carrier. It sees `base:Registered` on the rooms and carrier
accounts it can read; `base:Module` and `base:Profile` lie in the park room of `base`, which no
module profile reaches. A module type may require `base:Registered` (`@requires`) but not bring it
(`type.brings_managed`).

## Installing (operator)

* From a file: `i3cm-server module install <name>-<version>.tar.gz [--trusted <hex key>]`
  (signature in `<file>.sig`).
* From the registry: `i3cm-server module install <name>[@<version>] --registry <url or file of
  registry.json>`; the package checksum must match the registry entry, the signature one of the
  trusted keys. `I3CM_REGISTRY_TOKEN` is sent for private release assets, only over `https://`
  (plain `http://` to a loopback host aside); a registry or package URL on plain `http://` that
  would receive it is refused with `registry.insecure`.
* Trusted keys: the key of i3cm-org built into the server (`deploy/keys/i3cm-org.pub`), plus the
  operator's own keys from `--trusted`, `I3CM_TRUSTED_KEYS` (comma-separated) and
  `I3CM_TRUSTED_KEYS_FILE` (one hex key per line, `#` comments). Own keys let an instance run
  self-signed modules, e.g. its own customisations.
* An instance started with both `I3CM_ALLOW_DEVELOPMENT` and `I3CM_ALLOW_UNSIGNED_PACKAGES` also
  installs packages without a trusted signature (no `.sig`, or signed by an unknown key), with a
  warning in the log and in the result; the checksums of the package are checked all the same.
  Other instances refuse them, and the refusal names both switches. The first switch alone allows
  development tenants only.
* Over HTTP: with `I3CM_OPERATOR_TOKEN` (at least 32 characters) and `--modules-dir`, the server
  offers `GET /v1/operator/registry` and `POST /v1/operator/modules/install` (`{"name", "version"?}`),
  authenticated with that secret, separate from tenant tokens. Off without the secret. (The
  surface has further calls, for the module sync and for removing data:
  [the operator documentation](../operator/tenants-and-modules.md#the-operator-surface-over-http).)

An update changes the tables only by adding: tables and columns of the new types, attributes and
references are created, nothing is dropped. What a new version no longer declares stays in the
database but is gone for the API: values of a dropped attribute are not read, listed or written
(`attribute.unknown`), and the next version of an object no longer carries them (they stay in
the closed versions only); links of a dropped reference are not shown, not followed by
filters and not ended when one of their objects is deleted. An attribute declared again under
the same name keeps its old column: with another value type the install is refused
(`attribute.type_changed`), give it a new name. The supertypes of a type that has objects cannot
change either (`install.supertype_changed`, see [types](types.md)), except that a type may become a
folder type, whose items and name the kernel moves ([above](#late-folder-types)). Moving values
from any other dropped attribute or reference to a new one is the module's work, in an operation
run after the update.

Packages carry the module's sources (`src/`, the files under `i3cm/`); the installer puts them in
`<modules-dir>/src/<module>/i3cm/`. They serve `GET /v1/modules/{name}/sources` and source checks
of modules that depend on it (`POST /v1/catalog/check`, see api.md).

Installed modules are in force after the next start of the main container. The image bundles
modules from two places ([deploy/modules/README.md](../../deploy/modules/README.md)):

* Published packages named in `deploy/modules.lock.json`, a JSON array with one entry per module:
  `{ "name": "<name>", "version": "<version>", "sha256": "<SHA-256 of the package>" }`. The
  package is fetched from the module's release in i3cm-org
  (`https://github.com/i3cm-org/i3cm-<name>/releases/download/v<version>/<name>-<version>.tar.gz`;
  an optional `"url"` names another place below `https://github.com/i3cm-org/`), its signature
  from the same URL with `.sig`. The image build (`tools/typecat/bundle.mjs`) fetches each
  package over https, checks it against `sha256`, its signature against the key of i3cm-org
  (`deploy/keys/i3cm-org.pub`) and its files against its `SHA256SUMS`, checks that it holds the
  module of the entry and names that version in `module.json` (`pack` writes the package's
  version there when `module.ts` declares none), and unpacks catalog part, `module.wasm`, UI templates, browser code and sources
  into the bundle. A mismatch stops the build. The same lock gives the same bundled packages.
* Modules kept in `deploy/modules` until they have a published package (today `office`),
  written there with
  `tools/bundle-modules.sh` (sources and refs in `deploy/modules/SOURCES`): catalog part, UI
  templates, sources and, for modules with code, `<module>.wasm`, taken from the module's release
  package when a fourth column names it (checked against its `SHA256SUMS`), else built from `ops/`
  at the ref.

A bundled module with a higher version replaces one the operator installed at the next start
(see the operator documentation, "Upgrades").
The kernel itself carries no business types; its own tests use the test module
`tests/modules/sample`.


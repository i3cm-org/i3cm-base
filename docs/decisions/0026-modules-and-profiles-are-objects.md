# 0026 — Modules, profiles and what modules register are objects

- Status: proposed
- Date: 2026-12-08

## Context

What the kernel knows about the modules of a tenant lived only in tables of its own: which modules
are active and in which version, the profiles with their rights, the rooms and carriers a module
brought. None of it was versioned, none of it reached the audit trail or the object API, and a
backup or an export of a tenant's objects did not show it. Assignments became objects (decision
0025); the profiles they name, and the modules those profiles belong to, should follow, so that
everything that shapes the state of a tenant can be read, traced and restored like its data.

## Decision

1. Every active module, `base` and the mandatory modules included, is an object `base:Module`
   (name, version, package hash, mandatory, hash of its rules, link to its park room); every
   profile is a `base:Profile` (its rights as the package declares them, linked to its module).
   Both lie in the park room of `base`.
2. The rooms a module declares and its carriers carry `base:Registered` with a key unique in the
   tenant (`<module>:<path>`, the carrier's name `<module>:<name>`), linked to the module. The park
   room carries none: `base:Module.park` names it, and a mark on a room outside the tree could be
   read by no one. Carriers and room paths share the keys, so a carrier named like a declared room
   path is refused when the package is loaded. An upgrade finds the objects again by key and by
   the names of modules and profiles, and updates the same objects.
3. Their content comes from the signed package: only the module sync (activation, tenant setup,
   sync) writes them, in the same transaction as the kernel's tables; every other write is
   `base.managed`, a tenant administrator included. A room or carrier a module registered is
   also deleted, placed, removed and moved only by the module sync.
4. `base:admin` reads them through the object API: a read right on the three types with the park
   room of `base` as its fixed room.
5. For now the kernel's tables (`module_active`, `module_version`, `module_room`,
   `module_carrier`, `profile` with its rights and includes) stay what the kernel works from; the
   objects mirror them. A sync writes the objects a tenant lacks, so tenants of an earlier version
   get them at their first sync.

## Alternatives considered

- **Move the lookups onto the objects at once:** every request loads its rights from the profile
  tables; switching those reads in the same step as introducing the objects would change the
  hottest path and the representation together. The mirror lets the objects settle first.
- **Present the tables as read-only objects without storing them:** no double write and nothing to
  drift, but no versions, no audit and nothing in a backup of the objects, which are the reasons
  for the change.
- **Let tenant administrators edit profiles as objects:** profiles would then differ from the
  package that declares them, and the next upgrade would have to choose between the two.

## Consequences

The state of the modules is versioned and visible like other objects, at the price of writing it
twice for now. A later step makes the objects the source and drops or derives the tables:
`module_active` and `module_version` from `base:Module`, `module_room` and `module_carrier` from
`base:Registered`, `profile`, `profile_right` and `profile_include` from `base:Profile`, and
`base:Assignment.profile` becomes a link to the profile. Until then the two can differ only where
the sync skipped a record with a warning (a key taken by another object) or a record was purged;
the next sync writes what is missing. Writes through orders are refused (`base.managed`).

- Lists of a guardian include objects in rooms outside the root where the guardian holds an
  explicit right; today that is only the park room of `base`.
- A room path two modules declare is one room, registered by the module that created it.
- Only the three types are managed, not the objects they are attached to: a registered room can
  be renamed and a carrier account changed (for example deactivated) through ordinary orders.
- `base:Registered` on rooms and carrier accounts in the tree is read by everyone who reads those
  objects there (a right on `*` at the root included): it names the module and the path, the
  module record itself stays in the park room of `base`.
- An activation and a sync of another instance on a tenant that has no records yet may both try to
  write the first records; one of them fails and is repeated (the sync on its next run, the
  activation by the caller). Nothing is written twice.
- `packageSha256` is the installed package of the instance, `version` the version whose hooks
  ran in the tenant: while hooks wait for module code the two can belong to different packages.

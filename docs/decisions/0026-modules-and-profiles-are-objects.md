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
2. The rooms a module declares (its park room included) and its carriers carry `base:Registered`
   with a key unique in the tenant (`<module>:<path>`, the carrier's name), linked to the module.
   An upgrade finds them again by this key and by the names of modules and profiles, and updates
   the same objects.
3. Their content comes from the signed package: only the module sync (activation, tenant setup,
   sync) writes them, in the same transaction as the kernel's tables; every other write is
   `base.managed`, a tenant administrator included.
4. `base:admin` reads them through the object API: a read right on the three types with the park
   room of `base` as its fixed room. Queries of a guardian over types that can lie in a park room
   take the guardian's rights at rooms outside the root into account.
5. For now the kernel's tables (`module_active`, `module_version`, `module_room`,
   `module_carrier`, `profile` with its rights and includes) stay what the kernel works from; the
   objects mirror them. A sync writes the objects a tenant lacks, so tenants of an earlier version
   get them at their first sync.

## Alternatives considered

- **Move the lookups onto the objects at once:** every request loads its rights from the profile
  tables; switching those reads in the same step as introducing the objects would change the
  hottest path and the representation together. The mirror lets the objects settle first.
- **Let tenant administrators edit profiles as objects:** profiles would then differ from the
  package that declares them, and the next upgrade would have to choose between the two.

## Consequences

The state of the modules is versioned and visible like other objects, at the price of writing it
twice for now. A later step makes the objects the source and drops or derives the tables:
`module_active` and `module_version` from `base:Module`, `module_room` and `module_carrier` from
`base:Registered`, `profile`, `profile_right` and `profile_include` from `base:Profile`, and
`base:Assignment.profile` becomes a link to the profile. Until then a difference between the two
can only come from a write outside the kernel, which `base.managed` refuses. Rooms and carriers a
module registered are deleted only by the kernel; a room path two modules declare is one room,
registered by the module that created it.

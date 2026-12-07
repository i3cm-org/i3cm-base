# 0015 — References are directed: each end is data or a lookup

- Status: accepted
- Date: 2026-12-06
- Supersedes: [0005](0005-references-without-direction.md)

## Context

References had two equal ends. Linking needed `write` on one object and `read` on the other, from
either side. Whoever could write a target could link to it, and which side kept the link was a
convention only. With rights acting at rooms ([0014](0014-rights-act-at-rooms.md)), it also mattered
which object a link changes: only that object should get a new version, and only that object should
be held when it is frozen.

## Decision

1. Each end of a reference is either **data** of its object or a **lookup**, a named way back from
   the other side. The end a type declares is data; the other end is a lookup.
2. `@mutual` makes both ends data. Part references (`@partOf`) always have two data ends. The
   catalog names the kind of each end `datum` or `lookup`.
3. Linking and unlinking need `write` on each object whose end is data and `read` on each object
   whose end is a lookup (unlinking needs nothing at a lookup end). An object created in the same
   order counts as writable, and the caller's own account and groups need no `read`. Group
   memberships follow rules of their own. A link grants no rights.
4. There are no relation types of their own: a reference is a pair of ends.
5. Deleting an object still ends its links at both ends. Links themselves stop a delete only by a
   minimum cardinality or a frozen object pointing to it. Parts are deleted with their whole.

## Alternatives considered

- **Keep undirected references:** simple, but the holder of a target could not tell who may change
  links to it, and freezing an object would freeze links of others.
- **Relation objects with their own rights:** flexible, but every link would become an object to
  read, version and secure.

## Consequences

- Only data ends get a version, and they freeze with their object; lookup ends stay free.
- Modules declare a reference on the type whose data it is.
- Navigation, views and filters still run in both directions.
- The holder of a lookup end cannot remove incoming links; the object whose end is data decides.

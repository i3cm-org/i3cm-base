# 0046 — Facets move with their host when their module consents

- Status: superseded by the rule for
  [moving a whole](../developer/api.md#deleting-freezing-and-moving-a-whole)
- Date: 2026-12-16

> Superseded: moving an object now needs the right in the room on `*` or on one original type
> of the object; every other type, facets included, goes along without a right of its own.
> `@movesWithHost` stays accepted in catalogs, without effect; typecat warns
> `movesWithHost.no_effect`. The text below describes the rule as it was.

## Context

Placing an object is sharing it ([0019](0019-placements-are-equal.md)): whoever has rights in the
target room sees the object's type parts. So `place` and `remove` are needed on each explicit type
of the object, for people and for placement rules alike; only implied types go along.

A facet is a type attached to objects of another type, usually of another module (`@requires`,
`@requiresAll`, `@imprintsOn`), for example a step of a project attached to a task. Then a
placement rule of the host's module fails at every object that carries the facet
(`placement.denied`): its carrier holds `place` on the host's types, not on a facet it does not
know. The host's module cannot fix that, and handing every host module `place` on `*` would share
far more than intended.

Letting every facet that has no rights of its own in a profile move along is not sound: that is no property of the catalog,
and a foreign carrier could then share a facet's data into any room without the facet's module
having agreed.

## Decision

1. A facet's own module may mark it `@movesWithHost` in its catalog. typecat and the kernel accept
   the mark only on a facet (a type with `@requires`, `@requiresAll` or `@imprintsOn`).
2. On an object that carries a host of a marked facet, `place` and `remove` need the right on the
   object's other explicit types, not on the facet: it counts like an implied type. This holds for
   orders of people and module code and for placement rules.
3. Blocks keep their effect: a block on `place` or `remove` of the facet's type (or a supertype)
   still refuses the move.
4. Nothing else changes: reading and writing the facet need the rights on its type as before. The
   mark is not inherited. The host must be carried by a type that is not itself marked; on an
   object without it, or with no other explicit type (the host only implied), the facet counts as
   before.

## Alternatives considered

- **No change:** every host module's carrier needs `place` on each facet another module may attach;
  it cannot know them.
- **Facets without rights of their own move along:** not a property of the catalog, and no consent
  of the facet's module.
- **The host's module declares which facets move with it:** a module would decide about the sharing
  of another module's data.

## Consequences

- The facet's module decides, once, that its data goes where the host goes: whoever may see the
  host in a room may see the facet there, as far as their rights on the facet's type reach.
- A tenant administrator who wants a facet kept out of a room still blocks its type there.

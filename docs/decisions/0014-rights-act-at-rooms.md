# 0014 — Rights act at rooms; profiles carry no conditions

- Status: accepted
- Date: 2026-12-06

## Context

Rights could carry a condition (`when`) or a path from the object to the account, and a minus sign that took back what a room above gave ([0004](0004-rights-from-profiles.md)). Every condition was one more branch of every list query, a right had to be decided on the end state of an order, and who could read an object depended on data far from it. An object lay in exactly one room, so sharing it meant a condition.

## Decision

1. Rights come only from profiles assigned to accounts and groups. Writing an attribute or a reference never grants anything.
2. A right acts at a room and downwards: it covers every object with a placement in that room or in a room below it.
3. An object lies in one or more rooms (placements). One placement in reach of a plus right allows; a block at any placement stops.
4. Profiles carry no conditions and no minus rights. A module that declares one is refused at load (`module.conditions_unsupported`).
5. Who may see a set of objects is decided by putting them into a room and assigning a profile there. `place` and `remove` are rights of their own.

## Alternatives considered

- **Keep conditions beside rooms:** two mechanisms answer the same question, and lists keep paying for both.
- **Keep one room per object and copy what is shared:** copies drift apart.
- **Keep minus rights:** the deepest room that says something would win, which no longer has a meaning for an object in several rooms.

## Consequences

A right is decided from where an object lies, in one query, the same for lists and single reads. Modules that used conditions model them as rooms and move or place objects in their operations. Placing an object shares it with everyone who holds rights in that room, so `place` is given with care. How placements behave in detail is recorded in [0019](0019-placements-are-equal.md); rights of parts in [0018](0018-parts-take-the-rights-of-their-whole.md).

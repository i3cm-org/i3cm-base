# 0019 — Placements are equal; moving objects is the business of modules

- Status: accepted
- Date: 2026-12-06

## Context

With rights acting at rooms ([0014](0014-rights-act-at-rooms.md)), an object can lie in several
rooms. It must be clear who may put objects into rooms, what a room itself is, and how parts and
structural objects lie.

## Decision

1. An object has no home room. It lies in one or more rooms, all equal. The last placement is never
   removed.
2. `place` needs the right `place` in the target room and `read` on the object. `remove` needs
   `remove` in that room. `move` is both.
3. A room is an object in its parent room. A right at a room covers what lies in it and below it, not
   the room itself.
4. Parts lie where their whole lies. Rooms, groups and memberships lie in exactly one room.
5. `place`, `remove` and `grant` belong to the carriers of modules and to the administrator. People
   create, read and write, and ask modules to move things.
6. Rooms are not the business filing; a module may make them coincide ("a case is a room").
7. A block wins over a plus.

## Alternatives considered

- **A home room plus links:** one room would be special without a reason in the rights model.
- **Everyone with write may place:** placing shares an object with everyone who has rights in the
  target room.

## Consequences

- Sharing is placing, so `place` is handed out with care.
- States of a process can be rooms; moving an object changes who may see it.
- Moving an object needs the right on `*` or on one original type of it; facets and types
  attached later go along (this superseded
  [0046](0046-facets-move-with-their-host-by-consent.md)).

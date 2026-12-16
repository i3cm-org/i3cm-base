# 0025 — Assignments are objects; park rooms belong to their module

- Status: proposed
- Date: 2026-12-07

## Context

Assignments of profiles lived in a table of their own, written by two routes and by the module
sync. A module's carrier could not hand out its profiles in an ordinary order, granting had no
limit beyond the right `grant`, and deleting a room or an account left assignments behind that
pointed nowhere. Modules also need a place for what they keep for themselves (templates,
settings) that neither users nor the tenant administrator change by accident, and profiles that
are meant to be assigned at many rooms had to name one fixed room.

## Decision

1. An assignment is an object of type `base:Assignment` (profile, `profileRooms`, holder link) that
   lies in the room it acts at. It is created and deleted through orders like any object; the
   assignment routes are shorthands for such orders. The rights loaded for a request come from a
   table derived from the live assignment objects inside the same order.
2. An assignment never changes; it is ended and created anew.
3. Granting is limited: `grant` on `base:Assignment` at the room, only rights the actor holds
   there, and reserved profiles (guardian, `profileRooms`, `place`, `remove`, `grant`, block) only
   for the tenant administrator or, in the module's own rooms, its carrier. Groups and memberships
   shape rights too and need `grant`.
4. Ending a room, group or account ends what depends on it, under the same checks.
5. A right may name no room; it then acts only where its profile is assigned.
6. Every module has a park room outside the tree under the root. Only the module writes there
   (its carrier, the module sync); neither the guardian role nor a right at the root reaches it,
   a block at the root does. The administrator's look in is a recorded, rate-limited route.

## Alternatives considered

- **A host function for assignments:** a second way next to orders, with its own checks and its
  own gaps; an order already has locking, hooks, audit and the end-state checks.
- **Park rooms as ordinary rooms under the root with a block:** a guardian is never blocked, so
  the tenant administrator would still write there.

## Consequences

Who may hand on which rights follows from the rights one holds, and the derived table is checked
against a recomputation in the tests. Queries over types that can lie in a park room keep to the
root for guardians and rights at the root, which costs one placement lookup on those types only.
Tenants of an earlier version have their assignments converted to objects at the first start.

# 0034 — Earlier states need the right `history`; a frozen object pins what it points to

- Status: proposed
- Date: 2026-12-08

## Context

Every change of an object is kept as a version, and `?at=` and the version list have so far
shown earlier states to everyone who reads the object now. An earlier state can hold what was
corrected for a reason (a wrong address, a removed attachment), so reading it should be a right
of its own. A frozen object, such as a sent mail, is a record of how things were; the objects it
points to (a recipient, a project) keep changing. Whoever reads the record must be able to see
what it pointed to as it was then, without the right to read every earlier state.

## Decision

1. **`history`** is a right on a type part. The version list and `?at=` on an object, its content
   and its texts need it besides reading the part now; a part without it is left out, and with no
   part left the answer is `rights.denied`. `write` does not include it, `*` does; `base:admin`
   holds it. The current state stays readable without it.
2. **The version an object was frozen in** needs no `history`: it is the object's current state.
3. **A frozen object pins its datum ends.** `ends` of a frozen object lists the objects there as
   they were when it was frozen; each entry names the version (`at`). Lookup ends are not data of
   the object and show as they are now.
4. **`via`, one step.** An object at a datum end of a frozen object F is read in that state
   without `history` on it, when the caller reads F, the part declaring the end and the object
   now. Only the version of F that froze it pins; another version of F needs `history` on F and
   on the object. From that object there is no second step.
5. **The state of the target** is its last version committed no later than F's version, by the
   tenant's commit sequence. Order numbers follow the start of the orders and are not monotonic
   across objects.
6. **Views** show such objects as pinned leaves: their state then, no children, no files.
7. **Operations of `activate` and `upgrade` hooks** that would fail at a frozen object are left out
   and counted per type (`frozenSkipped`), so a module update never stops at frozen stock.
   Imprinting leaves frozen objects without the new type. `purge-object` refuses a frozen object.

## Alternatives considered

- **`history` implied by `write`:** whoever may correct an object would see every earlier state,
  which is what the right is meant to separate.
- **`via` for any version of the target:** a frozen object would become a detour to arbitrary
  earlier states.
- **Comparing order numbers for the target's state:** an order that began before the freeze but
  committed after it would show up in the pinned state.

## Consequences

- Roles without `history` lose `?at=` and the version list; modules must give `history` in their
  profiles where users need them.
- A pinned entry in a view cannot be opened further; clients read it through the object API with
  `via`.
- A module update may leave frozen objects as they were; the sync's `frozenSkipped` tells how many.

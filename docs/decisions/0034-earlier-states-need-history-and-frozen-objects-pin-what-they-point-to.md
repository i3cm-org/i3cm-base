# 0034 — Earlier states need the right `history`; a frozen object pins what it points to

- Status: proposed
- Date: 2026-12-09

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
   names it. The current state stays readable without it, and so do the login parts of one's own
   account at earlier versions (as they are read now).
2. **Rights of now.** Reading an earlier state is judged with the rights of now, where the object
   lies now, not where it lay then.
3. **The version an object was frozen in** needs no `history`: it is the same as the object's
   current state apart from `_version`. Rooms and placements, which stay free on a frozen object,
   are shown as they are now; derived texts too.
4. **A frozen object pins its datum ends.** `ends` of a frozen object lists the objects there as
   they were when it was frozen; each entry names the version (`at`). Lookup ends are not data of
   the object and show as they are now.
5. **`via`, one step.** An object at a datum end of a frozen object F is read in that state
   without `history` on it, when the caller reads F, the part declaring the end and the object
   now. Only the version that froze F pins; another version of F needs `history` on F and on the
   object. From that object there is no second step. Rooms and placements show as they are now.
   An object that did not hang at F answers `object.not_found`, as an object the caller cannot
   read does, so the answer does not tell whether an unreadable object hung there.
6. **The state of the target** is its last version committed no later than F's version, by the
   tenant's commit sequence. Order numbers follow the start of the orders and are not monotonic
   across objects.
7. **Views** show such objects as pinned leaves: their state then, no children, no files; their
   last change (`_changedBy`, `_changedAt`) is left out. Attribute paths over links follow the
   links of now. On ordinary nodes `_changedBy` and `_changedAt` need no `history`: they belong to
   the current state.
8. **Derived texts** are always read as they are now, also at an earlier version and through
   `via`: they are not part of what was frozen.
9. **Operations of `activate` and `upgrade` hooks** that would fail at a frozen object are left
   out, so a module update never stops at frozen stock: each operation is undone together with its
   `before` hooks (their writes, their audit lines), per operation, not per `order` call. They are
   counted as `frozenSkipped` per explicit type of the object (the first by name; `*` when the
   object is unknown); imprinting leaves frozen objects without the new type and counts them per
   imprinted type. `purge-object` refuses a frozen object.
10. **`partsWidened`.** Each new version of a module in a tenant (an upgrade, not the first
    activation) lists its `@partOf` references declared without `@inheritsRights`. It is
    repeated on every new version: the list is short and says what the kernel does now.
11. **Version list under partial `history`.** Reference rows do not name the part that declares
    them, so while a caller lacks `history` on a part it reads, link changes show as `hidden`.
12. **Known oracle, accepted.** `version.unknown` tells a caller with `history` on F whether a
    number is one of F's versions, also one that changed only a part it may not see earlier; the
    version list already shows such versions as `hidden`. The `_version` of an earlier state can
    likewise name such a change.

## Alternatives considered

- **`history` implied by `write`:** whoever may correct an object would see every earlier state,
  which is what the right is meant to separate.
- **`via` for any version of the target:** a frozen object would become a detour to arbitrary
  earlier states.
- **`history` on F alone opens the targets at F's older versions:** whoever may read the history
  of a busy, non-frozen object would walk the earlier states of everything it points to. Rejected:
  `via` is no detour around the right on the target.
- **Earlier placements at the frozen version:** placements stay free on a frozen object, so where
  it lay then is history like any other earlier state.
- **Comparing order numbers for the target's state:** an order that began before the freeze but
  committed after it would show up in the pinned state.

## Consequences

- Roles without `history` lose `?at=` and the version list; modules must give `history` in their
  profiles where users need them.
- A pinned entry in a view cannot be opened further; clients read it through the object API with
  `via`.
- A module update may leave frozen objects as they were; the sync's `frozenSkipped` tells how many
  operations were left out.
- A lifecycle `order` is no longer all or nothing at frozen objects: modules that need it check
  `_frozen` themselves.

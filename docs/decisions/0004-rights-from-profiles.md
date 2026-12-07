# 0004 — Rights come from profiles; data only decides where a right applies

- Status: superseded by [0014](0014-rights-act-at-rooms.md)
- Date: 2026-11-28

## Context

Business data often decides who sees what: the leader of a team, the members of a project. Granting rights by writing data would let anyone with write access hand out access.

## Decision

1. A tenant administrator grants rights only by assigning profiles to accounts, groups or units.
2. A profile states rights per type, optionally with a condition (`when`) or a path from the object to the account (rights paths). Data decides only where a profile's right applies.
3. Writing an attribute or a reference never grants anything a profile does not already provide. Linking needs write access on one end and read access on the other.
4. Self-service (making oneself a team leader) arises only where a module's profiles give write access to what a condition depends on; `typecat check` warns about such loops.

## Alternatives considered

- **Every rights-relevant reference requires `grant`:** business logic would have to restate rights explicitly.
- **Only the holder may pass something on (access lists):** prevents hand-overs to people who hold the right anyway, such as accounting.
- **Checking after the write whether the writer still has access:** blocks hand-overs.

## Consequences

Rights are evaluated on every query, so lists and single reads agree. Modules must design their profiles with care; the review asks about feedback loops.

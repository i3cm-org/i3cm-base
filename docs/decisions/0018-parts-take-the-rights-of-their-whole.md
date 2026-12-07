# 0018 — Parts take the rights of their whole

- Status: proposed
- Date: 2026-12-06

## Context

A part (`@partOf`) belongs to its whole: a page to its document, a line to its invoice. Giving
rights on every part type separately is tedious and easy to get wrong. Before, a module had to
declare `@inheritsRights` for parts to follow their whole.

## Decision

1. For every part reference whose whole has a named type, the rights `read`, `write`, `delete`, `freeze`, `derive` and `history`
   at the whole apply to its parts, over up to four levels of parts.
2. `create`, `place`, `remove` and `grant` do not pass to parts.
3. A block on the part's type still stops it.
4. A part whose whole may be of any type (`*`) takes no rights from it.

## Alternatives considered

- **Only where a module declares it (`@inheritsRights`):** the earlier rule; parts without the
  declaration needed rights of their own.
- **Only `read` and `write` pass:** whether `delete` and `freeze` should pass as well is the part
  that is still open.

## Consequences

- Modules that did not declare `@inheritsRights` give wider rights on their parts than before.
  `typecat` warns about it (`partOf.rights_widened`).
- The status stays "proposed" until it is settled whether `delete` and `freeze` pass to parts.

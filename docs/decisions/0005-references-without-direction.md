# 0005 — References have no direction

- Status: superseded by [0015](0015-references-are-directed.md)
- Date: 2026-11-28

## Context

A reference connects two objects. Earlier designs treated one end as the holder, which made rights and deletion depend on the side a link was written from.

## Decision

1. A reference has two ends and no holding side; rights paths may run over any reference in either direction.
2. Deleting an object removes its links at both ends; parts declared with `@partOf` are deleted with their whole.
3. A deletion is refused only when the other end would fall below its minimum cardinality.

## Alternatives considered

- **A holding type per reference:** rights and deletion would differ by the side a link was written from.

## Consequences

Paths read naturally from either side. Modules that need ownership express it with `@partOf`.

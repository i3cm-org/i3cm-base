# 0011 — No silent fallback

- Status: accepted
- Date: 2026-11-28

## Context

A service that silently switches a function off or picks another value on a bad setting looks healthy while it is not.

## Decision

1. If a setting is invalid or a prerequisite is missing, the service does not start or refuses the function visibly with an error.
2. It never switches a function off silently and never falls back silently to another value.

## Alternatives considered

- **Log a warning and carry on:** warnings are overlooked; operators believe the function is there.

## Consequences

Misconfigurations show up at start or on first use. Defaults apply only when a setting is absent, never when it is unreadable.

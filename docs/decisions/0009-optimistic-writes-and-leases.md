# 0009 — Optimistic writes with the version in the object, conflicts as results, and leases

- Status: accepted
- Date: 2026-11-28

## Context

Forms, agents and drones edit the same objects in parallel. Long transactions across requests would hold resources for minutes on machines serving many tenants.

## Decision

1. Every object read carries its version (`ETag`, `_version`); writes may say "expect version X" (`If-Match`, `expectVersions`). A stale version rejects the whole order with `version.changed` and the current state.
2. The client libraries keep the version encapsulated and return a result type (saved or conflict) that callers must handle; throwing and retrying are explicit choices.
3. Leases lock one or several objects (all or none) for writing or reading, with a time limit; breaking a lease needs `grant` and is logged. Drones claim work through the same leases.
4. An order is the transaction; there are no transactions across orders.

## Alternatives considered

- **Only pessimistic locks:** forgotten locks block others.
- **Conflicts as exceptions:** invisible in code until they fall through.
- **Long transactions with client rollback:** hold resources and congest.

## Consequences

Without an expected version, the last writer wins, which is an explicit choice. Work across several steps is protected by a lease and undone by a counter-order. Delete locks, a shared kind of lock that lets reading and writing through, came later (see [0017](0017-objects-can-be-protected.md)).

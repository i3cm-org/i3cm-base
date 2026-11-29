# 0013 — Recurring work runs as generators with an origin and an identity

- Status: accepted
- Date: 2026-11-28

## Context

Recurring tasks, monthly closings and module schedules all repeat work on a rule. Who may change such a rule, and with whose rights it runs, must be clear.

## Decision

1. A generator runs a module operation, or clones its templates, on a recurrence rule.
2. Its origin decides who changes it: a module's generators only its code, tenant generators only tenant administrators, a user's own routines only that user.
3. Each run uses the current rights of the account it runs as; tenant generators run as a carrier a module offers for them.
4. Templates are stored with the generator and are no business data; required attributes may be empty until a clone is made.
5. Repeated failures put a generator to rest with a notice.

## Alternatives considered

- **Recurring work as module code only:** tenants could not define their own routines.
- **Templates as hidden business objects:** every query would have to exclude them.

## Consequences

Module schedules are generators as well, reconciled with the catalog. Missed occurrences are not made up.

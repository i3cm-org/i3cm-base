# 0010 — Every error names the next step

- Status: accepted
- Date: 2026-11-28

## Context

Callers include people and AI agents. An error id alone makes them guess what to do; a link to documentation costs another step.

## Decision

1. Every error carries an id, a description, parameters and a `hint` with the next step.
2. Hints speak in the terms of the surface they appear on (API, command line, user interface); a build test keeps foreign terms out and fails for an error id without a hint.
3. Module code follows the same rule and may set the HTTP status of its errors (400, 404, 409, 422).

## Alternatives considered

- **Machine-readable ids only:** callers guess.
- **A documentation link instead of a hint:** one more step.

## Consequences

Adding an error means adding its hint. The user interface shows the hint below the message.

# 0001 — A REST API that describes itself, not a single RPC endpoint

- Status: accepted
- Date: 2026-11-28

## Context

Callers are user interfaces, command-line tools, module code, drones and AI agents. They need to discover what the server offers and to use ordinary HTTP tooling (caches, proxies, status codes, idempotency keys).

## Decision

1. The kernel offers resource-oriented endpoints under the `v1` prefix with standard HTTP methods and status codes.
2. The server describes itself: `GET /openapi.json` lists the endpoints, `GET /guide/agents` explains their use, and `GET /v1/catalog` describes the types and modules of the instance.
3. Writing several things together is one order (`POST /v1/orders`): one transaction, all or nothing.

## Alternatives considered

- **One JSON-RPC endpoint for everything:** hides status codes and caching behind an envelope; it solves constraints of restricted hosting that do not apply here.
- **GraphQL:** a second query language next to the filter language, and rights checks per field become hard to reason about.

## Consequences

Clients can use plain HTTP libraries. Self-description must be kept complete; a documentation check compares the documented endpoints with the routes in the code.

# 0002 — Module code runs as WebAssembly components inside the kernel

- Status: accepted
- Date: 2026-11-25

## Context

Modules bring business logic (operations, hooks). Their calls must share the caller's transaction and identity, and a faulty module must not harm other tenants on the same machine.

## Decision

1. Operations and hooks are WebAssembly components (component model, wasmtime), loaded in the kernel's process. The interface is a versioned WIT world (`i3cm:module`).
2. Module code holds a `connection` handle owned by the host: reading, writing, calling other modules and acting as declared carriers. Handles cannot be forged or passed between modules.
3. Every order has one open transaction; writes of module code go into it immediately and are visible to later steps. Each module runs with memory and time limits.

## Alternatives considered

- **Native libraries:** no isolation; a module fault or a forged context would affect every tenant.
- **One service per module over HTTP:** the caller's transaction and identity would have to be carried across processes.
- **Collecting steps with placeholders:** module code could not read its own writes.

## Consequences

Modules can be written in any language that builds components. Long-running work does not belong in an order; it goes to drones and workers.

# 0021 — Products depend only on the kernel; shared libraries live in the kernel repository

- Status: accepted
- Date: 2026-12-06

## Context

Modules, drones and tools are separate repositories. If they depended on each other, a change in one
would ripple through the others, and versions would have to be matched in many places.

## Decision

1. Module and drone repositories depend only on `i3cm-base`, pinned by commit or tag, not on each
   other.
2. What several products share lives in the kernel repository: the type library `@i3cm/lib`, the WIT
   world, the drones' client (`i3cm-core-client`), text renditions (`i3cm-text`) and the SDK for
   module code (`i3cm-sdk`).
3. Shared crates build on existing libraries (for example `pulldown-cmark`, `htmd`, `html2text`)
   rather than new parsers.

## Alternatives considered

- **A separate repository per shared library:** more versions to match, with no gain while the
  kernel is the only common dependency.
- **Modules depending on each other's code:** modules talk through the kernel (`call`), not through
  shared code.

## Consequences

- A product is built against one kernel version, nothing else.
- Shared libraries change with kernel releases; a product that needs a change proposes it to the
  kernel.
- `pack` warns with `pack.foreign_dependency` about a git dependency of a module's code (`ops/`)
  that is not the kernel repository pinned by commit or tag; it still packs.

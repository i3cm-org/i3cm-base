# 0008 — The user interface is the kernel's frame, one template per module, and module code in the browser

- Status: accepted
- Date: 2026-11-27

## Context

Every module needs views; shared parts must not drift apart, and some modules need special components such as planning charts.

## Decision

1. The kernel delivers the frame as one HTML file with its components.
2. Each module delivers exactly one template file with snippets; frame and modules do not overlap.
3. Modules may bring their own web components and browser code (TypeScript compiled when packing, delivered as ES modules). Tag names carry the module's namespace.
4. Code in the browser talks only through the frame's API with the same token; every change is an ordinary order the server checks.
5. Snippets should hold no code; the frame and `typecat check` warn about inline code.

## Alternatives considered

- **A standalone page per module:** shared parts would have to be kept in sync.
- **No module code, special components only in the kernel:** too narrow for specialised applications.

## Consequences

The frame stays small and common components move into the kernel by pull request. A content security policy restricts scripts to the frame's origin. Stored content is served so that it never runs as a page of that origin (see [0020](0020-stored-content-is-never-run-as-a-page.md)).

# 0020 — Stored content is never run as a page

- Status: accepted
- Date: 2026-12-06

## Context

Users and modules store files of any type, including HTML and SVG. The server serves them from its
own origin. A stored HTML or SVG file opened in the browser could run scripts in that origin and
reach whatever the browser keeps for it.

## Decision

1. Contents, texts, view files and view indexes are served with `X-Content-Type-Options: nosniff`
   and `Content-Security-Policy: sandbox`.
2. Downloads carry `Content-Disposition` with a cleaned file name.
3. The user interface shows stored HTML only in a sandboxed frame without scripts.

## Alternatives considered

- **Serve stored content from a separate origin:** the strongest isolation, but it needs a second
  host name for every installation.
- **Refuse HTML and SVG:** would break legitimate documents.

## Consequences

- Opening a stored HTML file directly shows it without scripts, forms or navigation.
- The frame's own content security policy (see [0008](0008-ui-frame-template-per-module.md)) is
  unaffected; module files of the frame are not served this way.

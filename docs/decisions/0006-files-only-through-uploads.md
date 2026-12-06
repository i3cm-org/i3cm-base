# 0006 — Files travel only through upload ids

- Status: superseded by [0016](0016-contents-are-blobs-per-tenant.md)
- Date: 2026-11-28

## Context

Mail originals, scans and office files reach hundreds of megabytes. Base64 inside JSON orders grows the data by a third, keeps it in memory and hits request and order time limits.

## Decision

1. One upload endpoint takes exactly one file, optionally in parts, and returns an id; it creates no object.
2. Every interface that handles files (orders, module operations, tools, the user interface) takes upload ids. Which object a file belongs to is said by an ordinary order with the id.
3. Uploads expire in a staging area unless completed and used; an upload is used once.
4. File contents are stored content-addressed (SHA-256) in a file store, not in the database.
5. Limits are documented in their own section.

## Alternatives considered

- **Base64 in orders:** memory, size and time limits.
- **Create the object first, attach the file afterwards:** a failure leaves half an object.

## Consequences

Large files stream to disk. Retrying an upload part is safe. Base64 remains accepted for small inline content only.

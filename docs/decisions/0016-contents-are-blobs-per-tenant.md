# 0016 — Contents are blobs by hash per tenant; uploading carries no rights

- Status: accepted
- Date: 2026-12-06
- Supersedes: [0006](0006-files-only-through-uploads.md)

## Context

Uploads had ids that belonged to an account and were used once. An upload is only a bag of bits: it
has no object at which a right could be checked. Reusing a stored stream needed a new upload. Large
installations will want a separate upload server.

## Decision

1. A content (blob) is bytes stored under its SHA-256 and size, separately per tenant. Contents are
   read only through an object, so rights exist only at objects.
2. The upload endpoint carries the tenant in its path and checks a signed upload token. It answers
   with the hash, the size and a single-use **pickup ticket**.
3. Attaching a ticket to an object checks the rights at that object. The hash alone attaches
   nothing, and no endpoint hands out bytes by hash.
4. A new ticket for a stored content is issued for any object the caller may read, so content is
   reused without uploading it again.
5. Uploading is the way for files. Content inline in an order (`base64`, up to 1 MiB) and writing
   content directly are deprecated and answered with a warning.
6. Contents no object names any more are removed by a collector run with its own trigger.

## Alternatives considered

- **Rights on uploads:** there is no object to check them at.
- **Attach by hash:** guessing a hash would reveal whether a content exists.
- **One store for all tenants:** saves space, but breaks tenant isolation and makes purging a tenant
  depend on the others.

## Consequences

- The same content in two tenants is stored twice.
- Tickets and upload tokens are bearer credentials; they are short-lived and limited per token and
  per tenant.
- Each storing request still asks the database whether tenant and account are active. A separate
  upload server therefore needs access to the database: it also writes sessions, blobs and tickets.

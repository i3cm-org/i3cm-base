# 0035 — Tokens and invitations are objects; the hash of their secret stays outside

- Status: proposed
- Date: 2026-12-08

## Context

Since [0025](0025-assignments-are-objects-and-park-rooms-belong-to-their-module.md) and
[0026](0026-modules-and-profiles-are-objects.md) everything that shapes a tenant's state is an
object with versions, a transaction and a commit number, so that the history of a tenant and an
incremental backup can follow its objects. Tokens and invitations were still rows of two kernel
tables (`token`, `invitation`), changed in place: issuing, revoking, using an invitation or
acknowledging a provisional token left no version and no commit number. They hold the hash of a
secret, and a sign-in or a redemption knows only that hash, not the tenant. Five kinds of rows
share the two tables: bearer tokens, devices, operator sessions, provisional tokens of the bridge
and of a controller's renewal, and in the second table device invitations and claims.

## Decision

1. Every token is an object `base:Token`, every invitation an object `base:Invitation`, in the
   park room of `base` of its tenant, with `@noFreeze`. The attributes are the columns of the
   former tables (`account`, `kind`, `label`, `expiresAt`, `revokedAt`, `fromSession`, `parent`,
   `provisional`; `account`, `createdBy`, `expiresAt`, `usedAt`, `revokedAt`, `device`,
   `deviceExpiresAt`, `claim`). Ids of accounts and tokens are id-valued attributes, as in
   `base:Host.account`, not references.
2. The hash of the secret is not an attribute. It lives in the kernel table `token_hash (hash
   PRIMARY KEY, tenant_id, kind, object_id, account)`, written in the same transaction as the
   object. The objects, their versions and so a backup of them carry no secret. The row stays when
   a token or invitation is revoked, used or expired: the sign-in still tells `auth.revoked_token`
   from an unknown token, a redemption tells `invitation.used` from `invitation.unknown`, and the
   hash exists nowhere else. The key on the hash keeps a claim's hash unique across the instance,
   as the unique hash of the former table did.
3. When a token was last used is fleeting: `token_use (tenant_id, object_id, last_used)`, not a
   version. Likewise the redemption attempts after an agent invitation was used:
   `invitation_attempt (tenant_id, object_id, attempts)`, so that repeating a used secret, which
   needs no sign-in, writes no history.
4. Only the kernel writes the two types. Every order that creates or changes one is
   `base.managed`; the routes keep their checks (who may issue, invite, revoke, the delegated-
   account denials, the last administrator). `base:admin` reads both types in the park room
   through the object API.
5. The routes keep their transactions. Inside one, a token or invitation is written under a
   transaction of its own in its tenant, numbered at its first write after the objects it changes
   are locked (as an audit line written into a second tenant already is); inside an order that has
   written already, under the order's transaction. A redemption locks the invitation's object and
   reads it again under the lock, so of two concurrent redemptions exactly one wins, as before.
6. At start the kernel moves the rows of the former tables into objects with the same ids, one
   tenant per transaction, deleting what it moved, and drops the tables once nothing is left. A
   tenant without the park room of `base` yet (a database of a version before park rooms) waits
   for its module sync, which calls the move again.

## Alternatives considered

- **The hash as an `@unique` attribute, `token_hash` derived from it:** `token_hash` could then
  be recomputed like `room_grant`. But every version of every token, and every backup of the
  tenant, would carry the hash of a valid secret, and a restore under another tenant id would
  meet the same hashes. A hash is not the secret, but it is what the sign-in compares; keeping it
  out of the objects keeps backups free of anything a sign-in accepts.
- **Dropping revoked and used rows from `token_hash`:** the hash would leave the database at
  revocation. The sign-in and redemption would answer "unknown" for a revoked token or a used
  invitation, which changes answers clients act on (a drone stops on `auth.revoked_token`), and
  agent invitations count attempts after use by the hash.
- **References to the account instead of id attributes:** every account would show its tokens as
  an end, and the sign-in path would join a reference table. Nothing reads tokens along the
  account; the routes filter by the id.
- **Writing through the object API with a kernel context everywhere:** the routes that write
  tokens (redemption, rotation, the bridge, operator sessions) hold their own transactions, some
  across two tenants. Making each an order would change their lock order; a writer that adds
  versions inside the route's transaction is the smaller change.

## Consequences

- Every issue, revocation, redemption and acknowledgement is a version with a commit number in
  its tenant: the incremental backup and the history see them. Using a token writes no version.
- `token_hash` cannot be recomputed from the objects. A restore brings the objects but not the
  hashes: restored tokens and invitations let nobody in. People
  sign in again with a new invitation; drones get new tokens.
- A database dump still holds `token_hash`: whoever reads the database reads the hashes, as before.
- Purging an account purges its tokens and invitations, with their hashes.
- A route that revokes a token another order changed after the route began answers
  `order.retry`, as orders do.

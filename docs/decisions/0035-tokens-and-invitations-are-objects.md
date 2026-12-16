# 0035 — Tokens and invitations are objects; the index of their hashes is derived from them

- Status: proposed
- Date: 2026-12-08

## Context

Since [0025](0025-assignments-are-objects-and-park-rooms-belong-to-their-module.md) and
[0026](0026-modules-and-profiles-are-objects.md) everything that shapes a tenant's state is an
object with versions, a transaction and a commit number, so that the history of a tenant and an
incremental backup can follow its objects. Tokens and invitations were still rows of two kernel
tables (`token`, `invitation`), changed in place: issuing, revoking, using an invitation or
acknowledging a provisional token left no version and no commit number. They hold the hash of a
secret, and a sign-in or a redemption knows only that hash, not the tenant. The two tables hold
eight kinds of credentials: bearer tokens, devices, operator sessions, provisional tokens of the
bridge and of a controller's renewal, and in the second table device invitations, agent
invitations and claims.

A backup of a tenant is meant to hold its tokens, devices and invitations: a backup without them
could only be used after issuing every credential again, and since the backup holds the whole
tenant anyway, leaving them out protects nothing.

## Decision

1. Every token is an object `base:Token`, every invitation an object `base:Invitation`, in the
   park room of `base` of its tenant, with `@noFreeze`. The attributes are the columns of the
   former tables:
   - `base:Token`: `hash`, `account`, `kind`, `label`, `expiresAt`, `revokedAt`, `fromSession`,
     `parent`, `provisional`;
   - `base:Invitation`: `hash`, `account`, `createdBy`, `expiresAt`, `usedAt`, `revokedAt`,
     `device`, `deviceExpiresAt`, `claim`, and for agent invitations `kind`, `label`, `mode`,
     `tokenDays`.

   Ids of accounts and tokens are id-valued text attributes, as in `base:Host.account`, not
   references (see the alternatives).
2. `hash` (`@unique`) is the SHA-256 of the secret, never the secret. A secret is about 244
   random bits; a sign-in hashes the secret it is shown and never accepts a hash, so holding a
   hash lets nobody in and allows no guessing. The objects, their versions and a backup of them
   carry the hash but never the secret. A tenant restored whole under its id lets its tokens in
   again.
3. The kernel table `token_hash (hash PRIMARY KEY, tenant_id, kind, object_id, account)` is
   derived from the objects: the index a sign-in and a redemption look the hash up in. It is
   written with each object in the same transaction, rebuilt from the objects at every start
   (after a restore too) and on demand (`i3cm-server repair token-hash`), and always equals that
   rebuild. Its row stays while the object exists, also when the token or invitation is revoked,
   used or expired: the sign-in still tells `auth.revoked_token` from an unknown token, a
   redemption tells `invitation.used` from `invitation.unknown`, and agent invitations count
   attempts after use. The key on the hash keeps a claim's hash unique across the instance, as the
   unique hash of the former table did. A hash another tenant's object holds already stays with
   that tenant: a tenant restored under another id does not take over the original's tokens.
4. The attribute `hash` is readable to whoever reads the objects: `base:admin` reads both types
   in the park room through the object API. The rights cannot hide a single attribute; given
   decision 2 a hash discloses nothing a sign-in accepts, so it stays readable.
5. When a token was last used is fleeting: `token_use (tenant_id, object_id, last_used)`, not a
   version. Likewise the redemption attempts after an agent invitation was used:
   `invitation_attempt (tenant_id, object_id, attempts)`, so that repeating a used secret, which
   needs no sign-in, writes no history.
6. Only the kernel writes the two types, through its routes and commands. Every order that
   creates or changes one is `base.managed`; the routes keep their checks (who may issue, invite,
   revoke, the delegated-account denials, the last administrator).
7. The routes keep their transactions. Inside one, a token or invitation is written under a
   transaction of its own in its tenant; inside an order that has written already, under the
   order's transaction. Such a write first locks the objects it changes, then takes the tenant's
   write turn and then its number, as an order does: numbers rise in commit order within the
   tenant. Waiting longer than 20 seconds for the write turn answers `409 tenant.busy`; finding an
   object changed by another write after the route began answers `409 order.retry`. A redemption
   locks the invitation's object and reads it again under the lock, so of two concurrent
   redemptions exactly one wins, as before.
8. The bookkeeping of the bridge and of a controller's renewal (`bridge_token`, `host_renewal`)
   stays in tables: it holds no hash and no secret, only which token was issued when and for
   what. Its tokens themselves are objects.
9. At start the kernel moves the rows of the former tables into objects with the same ids (hash,
   creation time, last use and attempts kept), one tenant per transaction. A row that cannot
   become an object (no account; an object has its id already) is kept in `credentials_unmoved`
   and logged. A tenant whose move fails keeps its rows, is logged, and is tried again at the next
   start or module sync. When no row of an existing tenant is left, the former tables are renamed
   `token_moved` and `invitation_moved` for one release. A tenant without the park room of `base`
   yet (a database of a version before park rooms) waits for its module sync, which calls the
   move again.

## Alternatives considered

- **The hash only in a kernel table, not in the objects:** backups would hold no hashes, so
  restored tokens and invitations would let nobody in and every credential would have to be
  issued again. That is the backup without credentials ruled out above, and a hash is not what a
  sign-in accepts.
- **Dropping revoked and used rows from `token_hash`:** the sign-in and redemption would answer
  "unknown" for a revoked token or a used invitation, which changes answers clients act on (a
  drone stops on `auth.revoked_token`), and agent invitations count attempts after use by the
  hash.
- **References to the account instead of id attributes:** every account would show its tokens as
  an end, and the sign-in path would join a reference table on every request. Nothing reads
  tokens along the account; the routes filter by the id. The attributes keep the change to the
  sign-in path to a different table, and `base:Host.account` set the precedent.
- **Writing through the object API with a kernel context everywhere:** the routes that write
  tokens (redemption, rotation, the bridge, operator sessions) hold their own transactions, some
  across two tenants. Making each an order would change their lock order; a writer that adds
  versions inside the route's transaction is the smaller change.
- **Dropping the former tables right after the move:** nothing would be left to compare with
  after a failed upgrade. They are renamed for one release instead.

## Consequences

- Every issue, revocation, redemption and acknowledgement is a version with a commit number in
  its tenant: the incremental backup and the history see them. Using a token writes no version.
- A backup of the objects carries the hashes; restored whole under its id, a tenant's tokens,
  devices and invitations work again. A database dump holds the hashes too, as before.
- Purging an account purges its tokens and invitations, with their hashes.
- Issuing, revoking, redeeming and acknowledging can answer `tenant.busy` or `order.retry`, as
  orders do; a client repeats the request.
- An older server does not see the moved tokens: no rolling update across this change, and going
  back means restoring the dump taken before.

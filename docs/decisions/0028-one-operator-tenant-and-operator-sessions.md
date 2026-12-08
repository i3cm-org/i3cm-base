# 0028 — The operator works in one operator tenant, with sessions the browser cookie cannot open

- Status: proposed
- Date: 2026-12-08

## Context

Until now the operator of an instance had two ways in: a shell on the host and a single secret
(`I3CM_OPERATOR_TOKEN`) for a handful of HTTP calls. Neither names a person, neither leaves a trace in
any tenant's audit, and the secret is shared by whoever runs the instance. Tools that start and drive
an instance (single-user installations and backends alike) need the operator to be a person with an
account: to create tenants, approve what runs on the hosts and, later, let a backup drone read
across tenants.

Two dangers come with it. Code of a module page runs in the browser in the same origin as the person
who signed in, so anything the device cookie opens, that code opens too. And a tenant created by the
operator must not start with a secret the operator saw, or the operator could sign in as its
administrator.

## Decision

1. Every instance has at most one operator tenant (a flag on the tenant with a unique partial
   index), created on the host with `init-tenant --operator`. It is an ordinary tenant otherwise.
   An instance from an earlier version gets one the same way after the upgrade; until then the
   parts that need it answer `operator.no_tenant`.
2. The profile `base:operator` (declared by `base`, no rights on objects) is assigned only in the
   operator tenant, only at its root, only to a person account and only by a person who holds it;
   its last assignment to an active person does not end. The kernel checks this in the same place
   as the other limits of granting, so orders, `POST /v1/assignments` and cascades are held alike.
3. Operator routes never accept the device cookie, nor a token issued through it (a token records
   whether the request that issued it was signed in by the cookie, or by such a token). They take
   the operator secret where it is set, the person's own token from the command line, or an
   operator session: a token of its own kind, valid 30 minutes, only at operator routes, opened
   with the person's own token. The kernel has no passwords and no second factor yet; presenting
   that token is the confirmation.
4. Tenants created through the operator routes carry a claim instead of a start token: the future
   administrator makes a secret (`i3cm claim new`) and gives the operator only its SHA-256; the
   kernel stores the hash like an invitation's and lets the secret be redeemed once within 7
   days. Every failure of a claim answers the same `claim.invalid`.
5. Every operator route that changes something writes a line in the operator tenant's audit with
   the person as actor, and one in each other tenant it acts in with the actor
   `operator:<login>`. Reading routes write nothing.

## Alternatives considered

- **Operator rights without a tenant (a flag on accounts anywhere):** no place for the operator's
  own drones, hosts and audit, and every tenant's administrators could be asked to hold it.
- **Accept the cookie at operator routes, guarded by `X-I3cm-Request`:** page code sets that header
  too; it only stops other sites.
- **Accept every token of the person:** page code can mint one with the cookie (`POST /v1/tokens`)
  and use it; hence the mark on tokens made through a browser session.
- **Hand the operator an invitation or start token for new tenants:** simpler, but the operator
  could sign in as the tenant's administrator; host access remains the way for that
  (`init-tenant`).

## Consequences

- The operator becomes a named person with an audit trail on both sides; `I3CM_OPERATOR_TOKEN`
  keeps working beside it. Whether the secret goes away later is open.
- In the browser the operator page needs the person's own token from the command line to open a
  session; a real re-confirmation (a second factor) would replace that step.
- `base:operator` is a position of trust close to the host: it will let its holder give a drone
  the right to read backups across tenants. That is recorded, not prevented.
- A tenant created by the operator needs one step of its future administrator ahead of time.

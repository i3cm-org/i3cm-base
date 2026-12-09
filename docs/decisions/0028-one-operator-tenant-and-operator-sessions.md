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
   An instance from an earlier version gets one the same way after the upgrade; none is made on
   its own, because only the host can choose the person who will hold `base:operator`. Until it
   exists, the parts that will need it (backup reading, hosts, installing through objects; later
   steps) are to answer `operator.no_tenant`. A tenant whose creation fails half-way is removed
   again, so a retry is never blocked by a half-made operator tenant.
2. The profile `base:operator` (declared by `base`, no rights on objects) is assigned only in the
   operator tenant, only at its root, only to a person account and only by a person who holds it;
   its last assignment to an active person does not end. The kernel checks this in the same place
   as the other limits of granting, so orders, `POST /v1/assignments` and cascades are held alike.
   Purging with the operator secret or on the host is not held back: whoever has those can do
   everything anyway.
3. The operator routes for people (session, tenants, a tenant's new claim, the operator pages)
   never accept the device cookie, nor a token issued through it (a token records whether the
   request that issued it was signed in by the cookie, or by such a token). They take the operator
   secret where it is set, the person's own token from the command line, or an operator session:
   a token of its own kind, valid 30 minutes and never longer than the token it was opened with,
   ended with that token, only at those routes, at most five per person, ended by
   `DELETE /v1/operator/session`. The kernel has no passwords and no second factor yet; presenting
   the own token is the confirmation. Sessions are no way in for the protection of the last
   administrator. Installing, the module sync, purging and removing blobs stay with the secret:
   they act on the whole instance or remove data for good.
4. Tenants created through the operator routes carry a claim instead of a start token: the future
   administrator makes a secret (`i3cm claim new`) and gives the operator only its SHA-256; the
   kernel stores the hash like an invitation's and lets the secret be redeemed once within 7
   days. Tenant, claim and audit stand or fall together. Every failure of a claim answers the same
   `claim.invalid`, and so does any redeemed secret that is not an invitation (`inv_…`), so the
   answer never tells a claim from an unknown secret. A tenant none of whose claims was redeemed
   gets a new one from the operator (route or host); a claimed one does not.
5. The routes for people that change something, and listing the tenants (a read across the
   instance), write a line in the operator tenant's audit with the person as actor, and one in
   each other tenant they act in with the actor `operator:<login>`. Listing the modules' operator
   pages is not audited: it reads the catalog only, the same for every caller, and names no
   tenant.
6. A single-user installation is configuration, not a mode of its own: an `I3CM_PUBLIC_URL` of
   `http://localhost` or `http://127.0.0.1` drops `Secure` from the cookie, and a sign-in by the
   cookie, or any redeem, counts only with a local `Host` header from an allowed peer. Outside a
   container that is loopback; inside one the server cannot tell this machine from others, so
   without `I3CM_SOLO_PEERS` it refuses (fail closed; `*` lets any peer through on purpose). The
   real guard is publishing the port on `127.0.0.1`; `Host` and the peer check only keep a browser
   from being led there under another name.
7. `GET /v1/version` names only the features built: `cli-out`, `operator-tenant`, `solo-http`,
   `ui-pages`. Those of later steps join when they are built.

## Alternatives considered

- **Operator rights without a tenant (a flag on accounts anywhere):** no place for the operator's
  own drones, hosts and audit, and every tenant's administrators could be asked to hold it.
- **Create the operator tenant on its own at the upgrade:** someone must hold `base:operator`,
  and only the host can say who.
- **Accept the cookie at operator routes, guarded by `X-I3cm-Request`:** page code sets that header
  too; it only stops other sites.
- **Re-confirm with the device:** the device cookie is exactly what page code holds, so it cannot
  be the confirmation.
- **Accept every token of the person:** page code can mint one with the cookie (`POST /v1/tokens`)
  and use it; hence the mark on tokens made through a browser session.
- **Hand the operator an invitation or start token for new tenants:** simpler, but the operator
  could sign in as the tenant's administrator; host access remains the way for that
  (`init-tenant`).
- **Audit every operator route, reads included:** the operator pages are the catalog, the same for
  everyone; a line per page load would bury the lines that matter.
- **Open purge, gc and the module sync to people as well:** they act on all tenants or remove data
  for good; the secret, held on the host, stays the gate for them.
- **Check no peer in a container without `I3CM_SOLO_PEERS`:** works out of the box, but a port
  published on all interfaces would then let anyone on the network sign in over plain HTTP.

## Consequences

- The operator becomes a named person with an audit trail on both sides; `I3CM_OPERATOR_TOKEN`
  keeps working beside it. Whether the secret goes away later is open.
- The operator page does not open sessions yet: it still takes the operator secret. Until a real
  re-confirmation (a password or a second factor) exists, a session is opened with the person's
  own token, which also opens the routes directly; for command-line use the session adds nothing,
  in a browser it keeps a long-lived token out of the page after the first step, so that token
  should be short-lived.
- `base:operator` is a position of trust close to whoever runs the host: it will let its holder
  give a drone the right to read backups across tenants. That is recorded, not prevented.
- A tenant created by the operator needs one step of its future administrator ahead of time, and
  the hash must reach the operator unchanged: whoever swaps it gets the tenant.
- A token's mark exists only from this version on: older servers running beside the new ones issue
  tokens without it, so they must not run once an operator tenant exists.
- A single-user installation in a container needs `I3CM_SOLO_PEERS` before people can sign in
  through the browser.

# 0029 — Hosts and deployments are objects of the operator tenant; drone tokens cross over a bridge with acknowledgement

- Status: proposed
- Date: 2026-12-08

## Context

Drones run in containers of their own on hosts that a controller (`i3cm-start`) drives. What runs
where is the operator's business, not a tenant's: a tenant decides what its drone does
(`base:DroneConfig`), the operator decides that it runs, on which host and with which outbound
targets. The controller needs the desired state of its host and, now and then, a new token for a
drone. But the drone's account lives in the tenant it serves, where the controller holds no right,
and a controller that is taken over must not be able to collect tokens at will. A module that needs
a drone has to say so in its package, so that the operator approves what the signed package asks
for and nothing more.

## Decision

1. `base:Host` and `base:Deployment` are objects in the park room of `base` in the operator tenant,
   without freeze, written only through the operator routes (`base.managed` for every order, as
   for the module records). The operator tenant's administrators read them through the object API.
   References across tenants (the deployment's tenant and drone account) and to the host are kept
   as ids in plain attributes, not as references: a reference never crosses a tenant.
2. Every change writes an audit line in the operator tenant (person or controller account as
   identity) and raises one instance-wide generation of the desired state. It never falls; a
   controller compares it with the highest it has seen.
3. A deployment is `requested` when a module with a drone form is activated in a tenant (mandatory
   modules at a tenant's setup and at the module sync). The kernel creates its drone account in
   the tenant (`drone:<module>:<form>`, no profiles), takes the only host when there is exactly
   one, and copies the form's fixed outbound targets. An operator approves it (`approved`, which
   needs a host), may shorten the outbound targets but not extend them, and stops it (`stopped`).
   `running` is the kernel's: it follows the first acknowledged token. An operator may also create
   a deployment for a drone account the tenant made itself. A deployment that does not run and
   whose drone account was deleted gets a new account when it is approved or at the module sync,
   so a tenant cannot block it by deleting the account. What the desired state says of a
   deployment's form follows the package as it is loaded now: `formTrusted` is computed when it is
   read, and only the approved outbound targets the current form still asks for are handed out.
4. The controller's account is an agent account of the operator tenant, named by the host. It
   reaches only the routes under `/v1/operator/hosts/me/…`. Nobody else can give it a profile, a
   group membership or a token (`grant.reserved`), nobody deletes it (`host.active`), so it reads no
   object and revokes no token but its own. It renews its own token once a day: the new token is
   provisional until its first use, which ends the old one. Replacing a host gives it a new
   account: the old one is deactivated, its tokens and those of the drone accounts of the host's
   deployments end, its lock is released, and the deployments get a booked host change. Every step
   of the controller takes the host's lock and checks under it that its token is still valid and
   its account still the host's, so a request that waited while the account was replaced is
   refused.
5. The bridge issues a token for the drone account in the deployment's tenant when the reason the
   controller names fits what the kernel records itself: `start` before any acknowledged token,
   `due` when no valid token of the drone expires later than 14 days from now (and one was
   acknowledged before), `replace` after a host change booked later than the last acknowledged
   token, `recover` once after an operator set `recoverAllowed` (the mark falls with the next
   acknowledged token, whatever its reason).
6. The token is provisional: a token row with a mark and an expiry of 10 minutes. The drone's other
   tokens stay valid until it is acknowledged, by the controller or by the drone's first sign-in
   with it; then it gets its full lifetime (90 days) and the others end. Acknowledging a token that
   is acknowledged already succeeds. A repeat while it is provisional names the same reason and
   replaces it. Stopping a deployment or moving it to another host ends its open provisional
   token. A tenant's administrator issues no new token for the drone of an approved or running
   deployment (`deployment.active`): it would leave the drone without one.
7. Limits: 6 acknowledged tokens per deployment and 24 hours (the cap); at most 5 replacements of
   one provisional token, not counted against the cap; fresh issues, acknowledged or left to lapse,
   at most twice the cap.
8. Every step on one deployment (bridge, acknowledgement, the operator's changes) takes the host's
   lock where a controller acts, then the same deployment lock, and reads the deployment again
   under it. Issue, acknowledgement and the operator's changes write their lines in both tenants
   in one database transaction, the drone's tenant first, then the operator tenant (the same order
   for every step that touches both, so two steps never wait on each other crosswise). The token
   is in neither, and the answer is never stored for an idempotency key.
9. The desired state follows the names the controller reads strictly (format 1): `tenant` is the
   tenant's name (it goes into container names), `form` is `<module>:<form>`, `tokenId` the last
   acknowledged token, `restartWindow` `"always"`, `{"from", "to"}` in UTC or `null`, `config` an
   empty object for now. The lock is held by a `holder` the controller names (default: its token)
   for 5 minutes; a controller sends one per process. The report is kept as the host's last report
   only; a value that looks like a token of this kernel is refused.
10. A module's drone forms are the `drones` section of the drone manifest schema (format 2). The
    package carries the file `drones.json` and `module.json` carries the same section under
    `drones`, so the kernel finds it in the catalog part it loads anyway; the two must agree. The
    kernel checks the section at install and at load (`module.drones_invalid`), including what the
    schema cannot express (tool counts, one dynamic frame per port, their sum).

## Alternatives considered

- **Kernel tables for hosts and deployments:** simpler queries, but state that matters would not
  be objects, outside the audit, the object API and the backup.
- **References for host, tenant and drone:** a reference cannot point into another tenant, and
  host references would make the controller's account need read rights on the objects.
- **Revoke the old token at issue:** a lost answer or a token file the drone cannot read yet would
  stop a running drone; acknowledgement keeps it running.
- **Trust the reason the controller names:** a controller taken over could then fetch tokens at
  will; the kernel's own record decides.
- **`module.json` naming the file only:** the kernel would need the package files at activation;
  carrying the section in `module.json` keeps it in the catalog part that is checked against the
  kept package at every start.
- **Replace a host by rotating its token only:** keeps the account, but a compromised controller's
  account would live on with its history and its lock; a new account cuts it off cleanly. Routine
  renewal is the controller's own, once a day.
- **Count only acknowledged tokens:** an unacknowledged `start` could then be repeated every 10
  minutes without end; hence the limit on fresh issues.
- **Repeat with any reason that fits:** harmless in effect, but a controller that changes its
  reason mid-way is confused or taken over; the same reason keeps the trail readable.
- **The holder from the token only:** cannot tell two processes with one token apart; hence
  `holder` in the body.
- **An operator route to delete a deployment whose drone was deleted:** the kernel can make a new
  account itself, and the deployment keeps its history.
- **Several generations, one per host:** every change to an install would have to raise all of
  them; one instance-wide number never falls and is enough to compare.

## Consequences

- A taken-over controller gets, for approved deployments of its host, tokens whenever a reason
  fits: `start` before the first acknowledgement, `due`, `replace` after a host change, `recover`
  after the operator's mark. It can acknowledge them itself, which ends the drone's legitimate
  tokens. The limits bound it (at most twice the cap of fresh tokens a day, each provisional for
  10 minutes unless acknowledged against the cap); replacing the host ends it.
- A module activated before the operator tenant exists requests its deployments at the next start.
- Replacing a host interrupts all its drones until their `replace` tokens are acknowledged.
- Ids instead of references: deployments of a purged tenant that were requested or stopped stay
  behind (left out of the desired state) until an operator cleans them up.
- A tenant's administrator cannot rotate the token of a deployed drone; the operator sets
  `recoverAllowed` instead.
- Deleting a drone account or purging a tenant waits until an operator stops its deployments.
- The kernel does not yet check budgets of hosts, the images of a deployment or signed forms
  beyond recording `formTrusted`; the controller does.

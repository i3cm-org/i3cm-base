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
   a deployment for a drone account the tenant made itself.
4. The controller's account is an agent account of the operator tenant, named by the host. It
   reaches only the routes under `/v1/operator/hosts/me/…`; no profile and no group membership can
   be given to it (`grant.reserved`), so it reads no object and revokes no token but its own.
   Replacing a host gives it a new account: the old one is deactivated, its tokens and those of the
   drone accounts of the host's deployments end, and the deployments get a booked host change.
5. The bridge issues a token for the drone account in the deployment's tenant when the reason the
   controller names fits what the kernel records itself: `start` before any acknowledged token,
   `due` when no valid token of the drone expires later than 14 days from now (and one was
   acknowledged before), `replace` after a host change booked later than the last acknowledged
   token, `recover` once after an operator set `recoverAllowed`.
6. The token is provisional: a token row with a mark and an expiry of 10 minutes. The drone's other
   tokens stay valid until it is acknowledged, by the controller or by the drone's first sign-in
   with it; then it gets its full lifetime (90 days), the others end, and it counts against the cap
   of 6 acknowledged tokens per deployment and 24 hours. A repeat while it is provisional (with any
   reason that fits) replaces it, at most 5 times, without counting against that cap; fresh issues,
   acknowledged or left to lapse, are limited to twice the cap. Stopping a deployment or moving it
   to another host ends its open provisional token. Every step on one deployment (bridge,
   acknowledgement, the operator's changes) takes the same lock and reads the deployment again under
   it. Issue and acknowledgement
   write a line in both tenants in one database transaction, the drone's tenant first, then the
   operator tenant (the same order for every step that touches both, so two steps never wait on
   each other crosswise). The token is in neither, and the answer is never stored for an
   idempotency key.
7. The desired state follows the names the controller reads strictly (format 1): `tenant` is the
   tenant's name (it goes into container names), `form` is `<module>:<form>`, `tokenId` the last
   acknowledged token, `restartWindow` `"always"`, `{"from", "to"}` in UTC or `null`, `config` an
   empty object for now. The lock is held by a `holder` the controller names (default: its token)
   for 5 minutes. The report is kept as the host's last report only; a value that looks like a
   token of this kernel is refused.
8. A module's drone forms are the `drones` section of the drone manifest schema (format 2). The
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
- **Several generations, one per host:** every change to an install would have to raise all of
  them; one instance-wide number never falls and is enough to compare.

## Consequences

- A taken-over controller gets, for approved deployments of its host, only tokens that are due
  anyway: at most twice the cap of fresh tokens a day, each provisional for 10 minutes unless
  acknowledged against the cap.
- A module activated before the operator tenant exists requests its deployments at the next start.
- Deleting a drone account or purging a tenant waits until an operator stops its deployments.
- The kernel does not yet check budgets of hosts, the images of a deployment or signed forms
  beyond recording `formTrusted`; the controller does.

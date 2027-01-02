# 0032 — Agents a person invites get a copy of the person's rights, never administration

- Status: proposed
- Date: 2026-12-08

## Context

People want to hand their own agents (a coding agent, an assistant) part of their work without asking
a tenant administrator for an account and assignments each time. Two things must not happen: the
agent must not become a way to rights the person could not hand on (granting, administration, a
guardian role), and the person's later rights must not leak to an agent invited long ago. Agents that
work for a team keep the existing way: an account and small assignments from an administrator, none
of the person's rights.

## Decision

1. A person holding `base:agentInviter` (assigned at the root, to person accounts only) invites an
   agent with `POST /v1/agent-invitations`. One kernel order of the person creates the agent account
   (`sponsor` the person), its record `base:Delegation` (`mode`, `state`, `label`, `person`,
   `agent`) and the copy. Account and record lie in the park room of `base` and only the kernel
   writes them. An agent account with a record, in any state, is a **delegated account**.
2. The rights are a **copy at the moment of invitation**, not a delegation that follows the person:
   one direct `base:Assignment` per pair (profile, room) acting for the person, own and through
   (nested) groups, `profileRooms` kept, duplicates once, `origin` `agentCopy`, author the person.
   Not copied: memberships, park rooms, the person's own room (also as a fixed room of the
   profile), profiles that declare `assign: "person"` (themselves or through a profile they
   include), and assignments a module manages. Only an explicit `"person"` counts: the user
   administration reads a profile without `assign` as `person`, but counting that default here
   would leave almost nothing to copy; profiles meant for data are made by module code and so are
   module-managed anyway. An assignment counts as
   module-managed when its `origin` is `module:<m>` or `rule:<m>:<r>`, or its creating order came from
   module code; the kernel now stamps `origin` `module:<m>` on every assignment created in an order
   of module code, taken from the module whose code makes that part of the order (also a hook inside
   a plain request's order). Older assignments made by module code without the stamp also count as
   module-managed (the safer reading).
3. **Exclusions** are enforced where rights are loaded, in both modes, permanently, whoever made the
   assignment: no `grant`, no guardian role, none of `base:admin`, `base:operator`,
   `base:installer`, `base:agentInviter`, `base:backupReader`, and no profile that carries `grant`
   itself or through what it includes; such an assignment gives nothing at all. The copy also leaves
   them out, so they do not show in the lists. Blocks that act for the person act for the agent.
   The module sync names agents whose copied profile later gained `grant`.
4. **Read mode** is a mask on the assignment (`mask: "read"`, stored as `room_grant.read_only`), not a
   profile of its own: only `read` of the profile's plus rights acts. A read agent runs only data
   sources, and an assignment for it needs the mask (`agent.read_only`).
5. Orders of a delegated account, also module code acting for it through `impersonate`, never create or end
   assignments, memberships or tokens (`rights.denied` for its own request, `grant.reserved` under a
   carrier). Nobody adds it to a group. Only its person, a tenant administrator and the kernel make
   or end its assignments; the person adds only pairs they hold now with the same `profileRooms`,
   minus the exclusions, without needing `grant`. These checks run inside the order's transaction,
   under the locks of the invitation, the person and the agent, in the same order redeeming and
   deactivating the person take them. A delegated account never breaks a lock of someone else and
   takes a lock only with the right it protects (none in read mode). Its routes are limited by a
   deny list by path prefix (tokens, devices, invitations, agent invitations, assignments, drones,
   workers, installations, generators, settings, operator, hosts, deployments, backup, registry
   writes), plus module activation and typing into a pane. A person has at most 20 agents that are
   not revoked (`agent.limit`).
6. The invitation is a row of the existing invitation table (`kind = 'agent'`), not an object: it
   lives 1–60 minutes (default 60), is redeemed once (attempts after use are counted) and yields a
   bearer token of 1–365 days (default 90). `renew` extends valid tokens by the asked days (default
   90), at most 365 days from now; an expired token needs a new invitation. Revoking is one order:
   the invitation ends, the account is deactivated, its tokens are revoked, all its assignments end,
   the record says `revoked`.
7. Deactivating the person deactivates their agents (assignments stay). Deleting the person ends the
   agents' `agentCopy` assignments and sets the record to `personDeleted`; `sponsor` and
   `Delegation.person` are kept when the person is deleted, so the record still names who invited
   the agent. The sponsor reactivates a deactivated agent with
   `POST /v1/agent-invitations/{id}/reactivate` while the person is active and holds
   `base:agentInviter`; a tenant administrator uses the same route, because the account lies in a
   park room that the ordinary object routes do not write.
8. Orders of a delegated account record the person (`on_behalf_of` in `txn` and `txn_audit`). The
   secret goes only into the answer of the invitation; it is kept as a hash, never stored for an
   idempotent repeat, never in an audit line, URL or log.

## Alternatives considered

- **A live delegation that follows the person's rights:** simpler to keep current, but every right
  the person gains later would reach agents invited for other work, and an agent would gain
  administration the day its person does. The copy is visible, can be shortened, and `copyWider`
  shows when the person has lost something the agent still has.
- **Excluding administration only when copying:** an administrator or a module update could still
  hand such a profile to an agent later. Enforcing the exclusions where rights are loaded makes them
  hold however the assignment came about.
- **A separate read-only profile per agent:** would need a profile per copied profile. A mask on
  the assignment keeps the profiles as they are.
- **The invitation as a `base:Invitation` object:** the existing invitation table already has
  hashing, single use, rate limits and expiry; an object would add versions without a reader. The
  cost: an invitation row has no version history and is not in the objects' audit trail; its life
  is recorded only through the orders around it (inviting, revoking).
- **Dropping only `grant` from a profile that carries it** instead of the whole profile: the agent
  would keep the rest of a working profile. But a profile is assigned as a whole and judged as a
  whole; a partial profile would be a new profile nobody declared. The whole profile goes, and the
  administrator assigns a profile without `grant` where the agent should work.
- **Reactivating through the ordinary account update:** the account lies in the park room of
  `base`, which the ordinary object routes do not write, and the checks (person active, record
  active) would have to live in the order code. One route keeps them in one place.
- **Renewing an expired token:** an expired agent is a lapsed credential; a fresh invitation shows
  the copy again and asks the person to hand over a new secret, so expiry means something.

## Consequences

- An agent starts with at most what its person could do at the invitation, never administration or
  granting. A tenant administrator may give it more, within the same exclusions.
- **Risk:** the copy does not follow the person. An agent keeps rights its person loses later
  (leaving a project, a group) until the person or an administrator ends them. `copyWider` shows it
  to the person and to administrators (`GET /v1/agent-invitations?person=<id>`); administrators
  taking rights from a person must check that person's agents. Deactivating or deleting the person
  is the exception: their agents stop at once.
- A working profile that also carries `grant` gives an agent nothing; administrators assign a
  profile without `grant` instead.
- Modules that hand out rights through a carrier should mark such operations `humanOnly`; typecat
  warns (`operation.grants_without_human`) and the kernel refuses them for delegated accounts anyway, for creating or ending rights.
- `room_grant` gains `read_only`, `txn`/`txn_audit` gain `on_behalf_of`; a backup that writes the
  rows of `txn` should carry `onBehalfOf`, and a restore must accept rows without it.
- Room locks for agents and creating tokens from module code are not offered; both stay refused.
- An invited agent gets an upload token only with a right to write or create somewhere, never in
  read mode. Other accounts keep getting one without a right: a caller may hand the ticket to
  module code that attaches it as a carrier.

## Amendment (0.13)

Point 7 changed: deactivating the person leaves their agents working, so work an agent does for
others does not stop with its person. An order that confirms `agents` (`"confirm": ["agents"]`)
deactivates them with the person, as before. Deleting the person is unchanged.

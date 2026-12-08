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
   Not copied: memberships, park rooms, the person's own room, profiles with an explicit
   `assign: "person"` or `"data"`, and assignments a module manages. An assignment counts as
   module-managed when its `origin` is `module:<m>` or `rule:<m>:<r>`, or its creating order came from
   module code; the kernel now stamps `origin` `module:<m>` on every assignment created in an order
   of module code.
3. **Exclusions** are enforced where rights are loaded, in both modes, permanently, whoever made the
   assignment: no `grant`, no guardian role, none of `base:admin`, `base:operator`,
   `base:installer`, `base:agentInviter`, `base:backupReader`, and no profile that carries `grant`
   itself or through what it includes; such an assignment gives nothing at all. The copy also leaves
   them out, so they do not show in the lists. Blocks that act for the person act for the agent.
   The module sync names agents whose copied profile later gained `grant`.
4. **Read mode** is a mask on the assignment (`mask: "read"`, stored as `room_grant.read_only`), not a
   profile of its own: only `read` of the profile's plus rights acts. A read agent runs only data
   sources, and an assignment for it needs the mask (`agent.read_only`).
5. Orders of a delegated account, also module code acting for it through `impersonate`, never create
   assignments, memberships or tokens (`rights.denied` for its own request, `grant.reserved` under a
   carrier). Nobody adds it to a group. Only its person, a tenant administrator and the kernel make
   or end its assignments; the person adds only pairs they hold now, minus the exclusions, without
   needing `grant`. A delegated account never breaks a lock of someone else. Its routes are limited
   by a fixed deny list (tokens, devices, invitations, agent invitations, assignments, drones,
   workers, module activation, installations, generators, settings, operator, backup).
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
  hashing, single use, rate limits and expiry; an object would add versions without a reader.

## Consequences

- An agent can always do less than or as much as its person could at the moment of invitation,
  never administration; a person who loses rights must shorten their agents' copies themselves
  (`copyWider` tells them).
- Modules that hand out rights through a carrier should mark such operations `humanOnly`; typecat
  warns (`operation.grants_without_human`) and the kernel refuses them for delegated accounts anyway.
- `room_grant` gains `read_only`, `txn`/`txn_audit` gain `on_behalf_of`; a backup that writes the
  rows of `txn` should carry `onBehalfOf`, and a restore must accept rows without it.
- Room locks for agents and creating tokens from module code are not offered; both stay refused.

# 0040 — Modules make agent accounts for the person who asks; secret answers are never kept

- Status: proposed
- Date: 2026-12-09

## Context

A module that connects agents to the system (a messaging bridge, an assistant) has to give each
agent an account of its own. Before, only a tenant administrator could make one, or a person
invited an agent and gave it a copy of their own rights ([0032](0032-agents-a-person-invites-get-a-copy-of-their-rights.md)).
The module needs a third way: it makes the account itself, for the person who asks, hands that
person a short-lived redemption code, and keeps the account's rights small. Three things must not
happen: a module that makes accounts becomes a way to rights nobody granted, a redemption code
lands in a store where others read it later (the answer of an operation is kept for repeats with
the same `Idempotency-Key`), and an account lives on after the person it works for is gone.

## Decision

1. **Host functions** (WIT `i3cm:module@0.11.0`; 0.10.0 stays as a compatible world):
   `create-agent-account`, `issue-redeem-code`, `deactivate-account`, `activate-account`,
   `revoke-tokens`, `account-info`, `sponsor-of`, `set-sponsor`. The writing ones need a handle that
   may write and a carrier of the module (through `impersonate`); `account-info` and `sponsor-of`
   also answer on the caller's own handle. A failure of a writing function aborts the whole order,
   as a failed `order` does, even when the module catches the error; each success writes an audit
   line (`agent.create`, `agent.code`, `agent.deactivate`, `agent.activate`,
   `agent.revoke_tokens`, `agent.set_sponsor`) naming the account, never a secret.
2. **The person who asks** is the account that started the request, when it is an active person
   (not a delegated account, not a drone, not an agent). Only the operation the request started and
   calls into the same module (and its `impersonate` handles) carry it; hooks, schedules, view
   providers and calls from other modules do not, and then `create-agent-account` and
   `issue-redeem-code` answer `agent.not_requested`.
3. **The account:** `base:AgentAccount` with login `agent:<12 hex>`, `purpose` the name the module
   gives (1–100 characters), `origin` `module:<module>`, the person who asks its `sponsor`, no
   assignment. It lies in a room of the module's own tree (a declared room that is not a park room,
   or a room below one). Only the kernel sets `origin`, and it never changes (`base.managed`). An
   agent account with that `origin` and without a `base:Delegation` record is a **module agent**.
4. **Redemption codes** are `base:Invitation` objects ([0035](0035-tokens-and-invitations-are-objects.md)), shared with the agent invitations of a person: kind `agent`, mode `module`, 1–60 minutes,
   redeemed once at `POST /v1/invitations/redeem`, a bearer token of 90 days. Only the sponsor gets
   one, only for an active account; a new code ends the open one. They are not agent invitations of
   a person: `/v1/agent-invitations` neither lists nor counts them.
5. **`secretResult`:** an operation marked `secretResult: true` in the catalog has its answer never
   kept. The idempotency store keeps the marker `{"secretResult": true}`; a repeat with the same key
   answers `409 idempotency.secret_result` (ask for a new code). A generator or schedule run keeps
   the marker as its result. `issue-redeem-code` works only inside an operation the request started
   that is marked so (`module.secret_result_needed`).
6. **Limits of a module agent** (enforced where rights are loaded, whoever made the assignment):
   no `grant`, no guardian role, none of the kernel's administrative profiles, no profile that
   carries `grant`, `place` or `remove` itself or through what it includes; blocks from other
   assignments still act. Its assignments and memberships are made only by the module's carrier and
   by its sponsor (not delegated); never with a profile that moves, blocks, grants or administers
   (`grant.agent_reserved` with `reason`). Ending them stays open to anyone with the right. A module
   agent never creates assignments, memberships or tokens for others (it has no grant).
7. **Lifecycle:** deactivating the sponsor deactivates the sponsor's module agents in the same
   order. They do not come back by themselves: `activate-account` needs an active sponsor
   (`agent.sponsor_inactive`). `revoke-tokens` ends the account's valid tokens and its open codes.
   `set-sponsor` (only in a request of the guardian role, the new sponsor an active person) passes
   the account on and ends its open codes. `account-info` answers state, sponsor, redemption time,
   attempts after use, valid tokens, their last expiry and last use — to the module's carrier, the
   guardian role and the sponsor.

## Consequences

- A module that wants this declares a carrier and operations with `impersonates`; the code
  operation needs `secretResult: true`. Modules built against 0.10.0 keep running unchanged.
- Rights of a module agent are smaller than those of a person and never grow by its own hand;
  whoever wants more for it assigns it explicitly, as the carrier or the sponsor.
- The answer of a code operation cannot be fetched a second time; a client that lost it asks for a
  new code, which ends the first.

## Alternatives considered

- **One host function taking a JSON request** (`agent-account(request)`) instead of eight: fewer
  WIT changes later, but no typed parameters and errors that only show at run time. Separate
  functions in a new WIT version, with the old one kept, follow how every earlier function came.
- **Reusing agent invitations of a person** (`/v1/agent-invitations`, a `base:Delegation`
  record, a copy of the person's rights): the module's agents are not the person's delegates and
  must not carry the person's rights; their codes would count for the person's limit and show in
  the person's dialog. Hence a mode of their own on the shared `base:Invitation`, and no record.
- **Keeping the answer and hiding it from the replay** (store it encrypted, or only for the same
  token): a secret in a store is a secret to protect, rotate and purge. Keeping only a marker
  costs the client a new code after a lost answer, which is cheap.
- **A requester from any frame** (also hooks and schedules, the identity of the order): a hook of
  another person's order would make accounts for that person without their asking.
- **Letting the module's own profiles decide** what such an account may do: a module could then
  hand its agents `grant` through its carrier. The limits are the kernel's, as for drones.

## Also checked, nothing to build

- **A filter over a list end** (`children.empty()`, `x.exists()`) already works in queries, named
  filters and locks by filter; it is a path, so events and hooks refuse it (`filter.not_bindable`,
  reason `path`). A test now covers it.
- **A placement rule on a type of a module it requires**, with its target a room of its own, is
  already allowed: the room end belongs to the declaring module's carrier, so neither the
  administrator nor the carrier of the type's module removes the placement. A test now covers it.

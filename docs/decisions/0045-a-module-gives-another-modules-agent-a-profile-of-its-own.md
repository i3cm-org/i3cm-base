# 0045 — A module gives another module's agent account a profile of its own, at the sponsor's request

- Status: proposed
- Date: 2026-12-16

## Context

This record amends point 6 of [0040](0040-modules-make-agent-accounts-for-the-person-who-asks.md).
Under 0040 the assignments and
memberships of a module agent (an agent account whose `origin` is `module:<m>`) are made only by
a carrier of module `<m>` and by the account's sponsor. That keeps the account's rights in the
hands of the module that made it and of the person it works for.

Modules now work together on such accounts. One module makes and connects the agents (a
messaging bridge); another manages them (it shows their panes, keeps their state). The second
module needs to give each agent a profile of its own, for example the right to register its pane
in the second module's rooms. Its carrier may not: the account was made by another module. The
sponsor could make the assignment by hand, but then the person would have to know the second
module's profiles and rooms, which is the module's business, not theirs.

Opening this to the second module must not let it give another module's agent more than the
person asked for. The danger lies in three places: what the profile gives
(rights that pass on rights), where it acts (rooms the module does not own), and who wanted it
(module code running for someone other than the sponsor, or without anyone asking).

## Decision

1. **The exception.** A carrier of module `x`, writing in an order of `x`'s own code, may assign
   one of `x`'s own profiles (named `x:…`) to the module agent of another module when all three
   conditions below hold. It is an assignment only, never a membership: a membership would give
   the agent whatever a group holds, which the module does not control.
2. **The profile passes on no rights** (`reason` `profileGrants`): neither the profile nor one it
   includes carries `grant`. Under 0040 such a profile would be refused anyway (`reserved`) and
   would give a module agent nothing. The exception states the condition itself and names it, so
   that it does not rest on a limit made for another purpose: if that limit were ever loosened,
   an agent could pass `x`'s rights on to accounts the sponsor never asked for. A module's carrier
   gets `profileGrants` here, not `reserved`. The other limits of 0040 stay
   as they are: no profile that administers, carries the guardian role, places, removes or blocks
   (`reason` `admin`, `guardian`, `reserved`).
3. **In a room of `x`'s own tree** (`reason` `foreignRoom`): the assignment lies in a room `x`
   declares outside its park room, or in a room below one, the same rooms in which a module's
   carrier may hand out its reserved profiles. A profile's rights act at the room of the
   assignment, so the agent gains rights in `x`'s rooms and nowhere else. A module has no say
   over the rooms of the module that made the agent, nor over the rest of the tenant.
4. **Started by the sponsor's own request** (`reason` `notSponsorRequest`): the operation of `x` that
   writes the order was started by a request of the account's sponsor, an active person, asking
   with a token not made in a browser session. The kernel knows this person the same way it does
   for `create-agent-account`: the module runtime takes it from the request that started the
   operation and hands it only to that operation and to calls into the same module (also through
   `impersonate`). Hooks, schedules, generators, view providers and calls from another module
   never carry it; neither does a request made by an agent a person invited or through a browser
   session (there the answer is `notSponsorRequest`, not `agent.token_required`). The module cannot name it in its
   order: the runtime sets it anew for each `order` of module code. Without this condition any
   person, or any module code triggered by them, could hand someone else's agent rights its
   sponsor never agreed to; the browser session is left out for the reason 0040 gives: page code
   of a module runs in it and could ask without the person knowing.
5. **Every other case is refused as before** (`grant.agent_reserved`, `reason` `notSponsor`): a
   profile of another module, a membership, a handle that is not `x`'s carrier, an order written
   outside `x`'s code. The carrier of the module that made the agent and the sponsor keep exactly
   the rights 0040 gives them; nothing changes for accounts that are not module agents.
6. **Ending such an assignment** is not restricted further: as 0040 says, anyone with the right
   ends a module agent's assignments, and the carrier of `x` holds that right in its own rooms.
   The sponsor's request (point 4) is not needed for ending: ending only takes rights away and so
   cannot be used against the sponsor, and the module must be able to clean up when an agent
   leaves it without waiting for the sponsor. The conditions on profile and room (points 2 and 3)
   hold already, since the assignment could only be made under them.
7. **A change of sponsor** (`set-sponsor`) leaves the assignment in place, as it leaves all
   others (0040). Whoever holds the right ends it: `x`'s carrier, an administrator, or the
   guardian whose request changed the sponsor (the module that made the agent then writes the
   order on that request's handle, since its own carrier holds no rights in `x`'s rooms). From
   then on only the new sponsor's request makes such an assignment. The limit of 20 module agents
   per sponsor and module stays.

## Consequences

- A module that manages agents made by another module declares an operation that impersonates
  its carrier and is meant for the sponsor; it assigns its own profile in its own room in that
  operation. The person asks once through the module that manages the agent.
- The error says which condition failed (`profileGrants`, `foreignRoom`, `notSponsorRequest`), so
  a module can tell its user what to do.
- Each order of module code now carries the requester of its frame; the check reads it only for
  an assignment to a module agent of another module.
- The carrier of the module that made the agent holds no rights in `x`'s rooms and cannot end the
  assignment as itself; see point 7.
- The assignment carries `origin` `module:x`, so an administrator tells it apart in the list of
  assignments.
- The conditions are checked when the assignment is made, not again later. A new version of `x`
  that widens the profile (without `grant`, `place`, `remove` or a block, which would make it give
  the agent nothing) widens what the agent holds without the sponsor asking again; a room of `x`
  that is moved elsewhere in the tree keeps the assignment, which still acts only at that room.
  Both lie within what `x`'s carrier may do anyway.

## Alternatives considered

- **A field in the order or a parameter naming who asked:** module code could name anyone. The
  requester comes from the request, through the runtime.
- **Allowing it in any room the module may grant in:** the agent would gain rights in rooms of
  the module that made it, or in the tenant at large, which neither that module nor the sponsor
  expect from a module that only manages the agent.
- **Letting the module that made the agent delegate the right to assign** (a declaration in its
  catalog): more general, but it makes the rights of an agent depend on a third party's
  declaration. The sponsor's own request is simpler to reason about and needs no new catalog
  entry.
- **Requiring the sponsor's request for ending too:** a module could then not clean up after an
  agent's sponsor stopped using it, and ending only takes rights away.

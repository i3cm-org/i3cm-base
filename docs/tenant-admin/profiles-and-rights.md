# Profiles, rooms and rights

## Rooms and placements

Every object lies in one or more rooms; each is a placement. A new object lies in exactly one room,
the one it is created in. Rooms lie in their parent and form a tree under the root room; modules
bring their own rooms below the root, created on activation (`GET /v1/rooms` lists them by name).

The order operations change where an object lies:

| Operation | Effect | Needs |
|---|---|---|
| `place` | one more placement | `place` in the target room |
| `remove` | ends a placement | `remove` in that room |
| `move` | `place`, then `remove` from the old room | both |

- An object keeps at least one room: removing the last placement is refused (`object.last_room`).
- `GET /v1/objects/{id}` names the rooms under `rooms`, as far as the reader may read them.
- Rooms, groups and group memberships lie in exactly one room (`object.fixed_room`). A room is
  moved with `move`; its whole subtree goes with it. `base:Room` is not attached to or detached
  from an existing object.
- Parts lie where their whole lies, and may have rooms of their own in addition. A placement that
  comes from the whole is not removed on its own (`placement.owned`).
- A room is deleted only without child rooms and without live objects that lie only there
  (`room.not_empty`). Objects that also lie elsewhere lose that placement.
- A room a module declared (it carries `base:Registered`) is neither deleted nor moved, placed or
  taken out of its parent (`base.managed`); only the module sync does that. It can still be
  renamed.

The operations in full: [Rooms and placements](../developer/api.md#rooms-and-placements).

## Profiles

A profile is a collection of rights; the word "role" is kept for business roles in a context (a team
leader of one team). Profiles come with the modules (`profiles` in `module.ts`) and are listed by
`GET /v1/profiles`. A right names a sign (`+` or `block`), kinds (`read`, `write`, `create`,
`place`, `remove`, `delete`, `grant`, `freeze`, `derive`, `history`, `hide`, `protect`, or `*` for all of them), types
(or `*`) and, usually, a room. A right without a room acts only where its profile is assigned.
`create` and `delete` on a type do not suffice to attach or detach it on an existing object: the
profile also needs `read` (or `write`) there; otherwise `object.not_found`.

- `freeze`: freeze an object with its parts; from then on its data stay as they are.
- `derive`: write derived texts (renderings, OCR), also on a frozen object. It allows nothing
  else. Workers that write such texts for objects that get frozen need it from the start: `write`
  writes derived texts only until the object is frozen.
- `hide`: hide an object with its parts and show it again, and see the hidden objects one may
  hide (by id always, in lists and search with `?hidden=true`). For everyone else, a hidden object
  behaves as if they could not read it: they neither see nor change it. Hiding keeps the object,
  its versions and its placements; a frozen object can be hidden too. `*` includes `hide`:
  `base:admin` and every profile with `*` on a type may hide objects of that type and see hidden
  ones. A module can give this right to a profile, for example one for reviewing spam; the kernel
  only provides the mechanism. Profiles come from the modules, so a tenant administrator cannot
  add `hide` to one. To let someone review hidden objects, assign a profile that holds `hide` on
  the types concerned (a module profile that holds `hide`, or one with `*`) at the room where the
  objects lie, as with any assignment (see below). The right acts like the others: only on those
  types and only downwards from that room.
- `protect`: protect a room against writing and lift the protection again (see
  [Protected rooms](#protected-rooms)). A right on rooms (`base:Room`), checked at the room
  itself, so a right at a room above covers it. `*` includes it, and the guardian role
  (`base:admin`) holds it; a module's carrier holds it on the module's own rooms.
- `history`: read earlier versions: the version list of an object and its state, content and
  texts at an earlier version. Without it a person reads the current state only, and the version
  an object was frozen in; objects a frozen object points to are read in their state then through
  that object. `base:admin` holds it, `*` includes it, `write` does not. Give it in the profiles
  of the people who need the versions tab.

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"profile": "dms:clerk", "carrier": "<group or account id>"}' $SERVER/v1/assignments
```

assigns a profile to a group or an account. Assigning needs the right to grant rights in the
assignment's room (the root when none is given); a room that does not exist is `room.unknown`.

## Assignments are objects

An assignment is an object of type `base:Assignment` (`profile`, `profileRooms`, and the link
`holder` to the account or group) that lies in the room it acts at. `POST /v1/assignments` and
`DELETE /v1/assignments/{id}` are shorthands for an order that creates or deletes one; a module's
carrier does the same in an ordinary order with `impersonate`:

```json
{"ops": [
  {"op": "create", "ref": "a", "room": "<room id>", "types": {"base:Assignment": {"profile": "dms:clerk"}}},
  {"op": "link", "reference": "base:Assignment.holder", "from": "a", "to": "<group or account id>"}
]}
```

- An assignment carries no other type (`assignment.alone`) and never changes: to
  change it, delete it and create another (`assignment.fixed`).
- Creating or deleting it needs `grant` on `base:Assignment` at its room.
- Nobody hands on more than they hold: each plus right of the profile must be one the actor holds
  at that room (`grant.beyond_own`, also for a carrier). One exception: a module's code, acting as
  the module's carrier, may move an assignment of one of the module's own profiles beyond its own
  rights: in one order it ends an assignment of that profile and creates one for the same holder,
  with no wider mask, both rooms in the module's own rooms (its declared rooms under the root and
  the rooms below them; the old room may also be one an earlier version of the module declared).
  This also works when a person calls the module operation that does it; who may call such an
  operation is the module's decision. The new room may be a broader one of those: the holder then
  holds the profile over more of the module's rooms than before, and blocks and minus rights that
  limited the holder at the old room do not reach the new one. The carrier's own assignments, and
  those of groups it belongs to, only move to the old room or below it: the carrier widens no
  right of its own. An order that also adds a member to the holding group (or a group below it) is refused. The carrier still
  needs `grant` on `base:Assignment` at both rooms, and reserved profiles stay reserved. The new
  assignment names the old room in `movedFrom`; `GET /v1/assignments` lists it: a moved
  assignment has `movedFrom` set and `origin` `module:<m>`. The exact conditions are in
  [moving assignments](../developer/modules.md#moving-assignments).
- Some assignments are reserved (`grant.reserved`): a guardian profile and `profileRooms` (each
  right at its own fixed room) only by a tenant administrator at the root; a profile with `place`,
  `remove`, `grant` or a block only by a tenant administrator, or by the module's carrier in the
  module's own rooms; any assignment at a park room only by the module sync. `base:operator`
  only in the operator tenant of the instance, at its root, to a person account (no group, agent
  or drone), by a person who holds it and may grant rights there; its last assignment to an
  active person does not end (`operator.last`). It gives no rights on objects; it opens the
  operator routes ([operator documentation](../operator/tenants-and-modules.md#the-operator-tenant)).
  It belongs to the instance, not to a tenant: whoever holds it creates tenants and will approve
  what runs on the hosts, for every tenant. A tenant administrator therefore never assigns it, not
  even as `base:admin`; in your tenant every attempt answers `grant.reserved`. You do not need it
  to run your tenant.
- Groups and memberships shape rights as well: creating, renaming or deleting them needs `grant`.
- A member holds what its group holds, and what every group above it holds. Adding a member to a
  group, or taking one out, is therefore held to the same two limits for each assignment of the
  group and of the groups above it (`grant.beyond_own`, `grant.reserved`): who may not hand on
  a profile may not let someone into a group that has it, nor out of a group with a block.
- Group and member of a membership never change (`membership.fixed`): delete the membership and
  create another.
- Deleting a room ends the groups, memberships and assignments in it; deleting a group or an
  account ends its memberships and assignments. Each of them is checked like a deletion of its own.

`GET /v1/assignments` lists assignments with their `room`, `profileRooms`, `mask` (`read` or null),
`origin` (`agentCopy`, `module:<m>`, `rule:<m>:<r>` or empty) and `movedFrom` (the room a module's
carrier moved the assignment from, or null).

### Agents people invite

`base:agentInviter` lets a person invite agents of their own with a copy of their rights. It is
assigned at the root to person accounts only (`grant.reserved` otherwise) and gives no rights on
objects. The copy is a set of direct assignments of the agent account with `origin` `agentCopy`,
taken when the person invites: what acts for the person through their own assignments and their
groups, each pair of profile and room once. It does not follow the person later: a right the person
gains does not reach the agent, and a right the person loses stays with the agent until someone
ends that assignment (the person's list, and a tenant administrator's
`GET /v1/agent-invitations?person=<id>`, then say `copyWider`). Not copied are memberships, park
rooms, the person's own room, profiles meant for people (`assign: "person"`, also through a profile
they include), assignments module code or a rule made, and the exclusions. Everything else goes
over, in mode `own` also `delete`, `freeze`, `place` and `remove`.

The exclusions apply to every assignment of such an agent, however it came about: it never acts
with `grant`, the guardian role, `base:admin`, `base:operator`, `base:installer`,
`base:agentInviter`, `base:backupReader`, or any profile that carries `grant` (also through a
profile it includes). Such an assignment gives it nothing. A block that acts for the person acts for
the agent too. An agent invited read only (`mode: "read"`) holds assignments with the mask `read`:
only the `read` of the profile acts, and an assignment without the mask is refused
(`agent.read_only`). Only the person, a tenant administrator and the kernel make or end assignments
of such an agent; anyone else, even with `grant`, gets `rights.denied`. Nobody makes it a member of a
group (`grant.reserved`).

### Agent accounts of modules

A module that connects agents (a messaging bridge, an assistant) may make agent accounts for the
person who asks it to. Such an account has `origin` `module:<module>`, the person is its `sponsor`,
and it lies in a room of the module. It is no copy of the person's rights: it starts without any
assignment, and only the module's carrier and the sponsor give it profiles and memberships (with the exception
below). You
cannot give it any (`grant.agent_reserved`), but you can end them, as any assignment.

There is one exception. A module that manages agents made by another module may assign one of its
own profiles to such an account, in one of its own rooms, and only in an operation the sponsor
started themselves with an access token (a browser session does not count). Such a profile never
passes on rights. The assignment shows in that module's room like any other, with `origin`
`module:<that module>`; you, the sponsor or that module can end it.

- It never holds a profile that administers, grants, places, removes or blocks, also not through
  a group: such a profile gives it nothing.
- A person sponsors at most 20 accounts of one module.
- Deactivating or deleting the sponsor deactivates the sponsor's module agents.
- Switching one off yourself is an ordinary update (`"deactivated": true`); the kernel records
  that it was not the module (`deactivatedBy` `admin`), and then the module cannot switch it on
  again. Only you switch it on again (`"deactivated": false`), and only while its sponsor is
  active (`agent.sponsor_inactive`).
- `GET /v1/assignments` shows its assignments with `origin` `module:<m>` where the module's carrier
  made them.

## How rights act

Rights come only from assignments of profiles. Nothing else gives a right: no attribute, no
reference, no filter.

- **Downwards from the room.** A right at room R covers every object with a placement in R or in a
  room below R. A right at the root room covers everything.
- **One placement is enough.** An object that lies in several rooms is in reach when one of its
  rooms is. Putting an object into a room therefore shares it with everyone who holds rights there.
- **A block stops.** A block at any placement of the object stops the action, whatever else allows
  it. A block binds the callers that hold the profile carrying it (through their account or one of
  their groups), not everyone, and never a guardian such as `base:admin`. To seal objects for
  everyone, put the block into every profile that grants the kind on the type, or refuse the change
  in a `before` hook of the module, which runs for every identity.
- **Write covers read** for granted rights. A block stops exactly the kinds it names, so
  `block write` leaves an object readable.
- **The room of an assignment.** A carrier of an assignment may read the room the assignment lies
  in. An assignment at the root without a room given (`profileRooms`) lets each right of its
  profile act at the room the profile names; a right without a room acts nowhere then. An
  assignment at a room makes every right of the profile act at that room. `POST /v1/assignments`
  takes it as `room` (default: the root); `GET /v1/assignments` lists it.

Profiles carry no conditions and no minus rights. A module whose profile has a `when` condition
(also a path that starts with `_room`) or a right with the sign `-` is refused when it is loaded
(`module.conditions_unsupported`). To give a group of people access to a set of objects, put the
objects into a room and assign the profile there.

## Protected rooms

A room can be protected against writing, for example an archive whose content must stay as it is
for a while. `POST /v1/rooms/{id}/protect` protects it, `POST /v1/rooms/{id}/unprotect` lifts the
protection (or the order operations `protect` and `unprotect`); both need `protect` on rooms at the
room and change nothing when the room is protected (or not) already. `GET /v1/rooms/{id}` tells
whether a room is protected, through which room (`protectedBy`: itself or the nearest protected
room above it), since when, and whether the caller may change that (`_may.protect`). The root room
is never protected (`room.root_fixed`).

- **The path of a protected room grants reading only.** Where a protected room lies on the path of
  an object's placement (the room itself or a room above it), that placement gives `read`,
  `history` and `derive` and nothing else: no `write`, `create`, `place`, `remove`, `delete`,
  `grant`, `freeze` or `hide`. Lifting the protection is the only write the room allows. The
  refusal is `room.protected` (403), naming the protecting room (`room`) and the kind (`art`).
- **Everyone is bound**, persons, agents, drones, the modules' carriers and the guardian role
  (`base:admin`) alike: an administrator lifts the protection first. Only the kernel itself is not
  bound (setting up the tenant, the module sync, its own scheduled work). A module's carrier may
  lift and set again the protection of the module's own rooms, for example in an upgrade.
- **Only the object's own placements count.** An object is write-protected when none of its own
  placements (created, placed or moved there) lies outside every protected area and at least one
  of its placements lies in one. A placement a module's placement rule made, or one the object
  has through its whole, in an unprotected room does not lift the protection. An object with an
  own placement outside is written through the rights there. `GET /v1/objects/{id}` names the
  protecting room in `protectedBy`.
- **Nothing moves in or out.** Putting an object into the protected area and taking it out are
  refused, as are creating a room below it and renaming, moving or deleting the protected room or
  a room below it. A room above it may still be moved; the protection goes with the room. A
  write-protected object is not placed into any other room either, an unprotected one included.
- **Assignments stay.** Assignments in the protected area keep acting (for reading), but none is made,
  ended, or filled or emptied as a seat until the protection is lifted; a holder cannot take
  itself off a seat there either. The life of an account goes on, though: when an account or a
  group is deleted, its assignments, memberships and seats end with it, also in a protected area.
  Deactivating an account ends none of them.
- **Placement rules wait.** A module's placement rule that would move an object into or out of
  the protected area, or move a room there, passes the object over; lifting the protection lets
  the rules place it then. Should a rule fail for such an object at that point, the object stays
  where it is and the protection is lifted all the same; the rule acts again the next time the
  object is written. After a restore from a backup, the objects passed over are no longer known:
  the rules act on them only when they are next written or the module's rules change.
- **Orders already running.** Rights are read when an order starts: an order that began before the
  protection was set may still finish its writes, as after a right withdrawn while it ran.
- **Frozen stays frozen.** Freezing is refused under the protection; objects frozen before stay
  frozen, and lifting the protection changes no object. Hidden objects stay visible to who may
  hide them; hiding and showing again are refused.
- **Office sessions.** A save from an online office into a protected room is refused like a save
  after the right to write was withdrawn: it is kept as a save conflict with the reason `denied`.
- Protecting and lifting write no version of the room; each change is a line in the audit trail
  (`protect`, `unprotect`) with the identity that acted. Nothing is written per object, so a room
  of any size is protected at once.

## Types and kinds

A right on a type covers that type's part of every object carrying it, also of objects of a
subtype: a right to read documents reads mails as documents (they show in document lists, with
their document attributes, texts and content), but not what only mails have (sender, recipients,
headers); that needs a right on mails.

- A block on `read` or `write` of a supertype stops that supertype's part of an object. A block on
  `delete`, `place` or `remove` stops the whole object, whichever of its types or supertypes it
  names, and a block on a part stops deleting its whole.
- `place` and `remove` are needed in the room the object goes into or leaves, on `*` or on one
  type the object has carried since its creation and that the holder may read (the same
  transition rule as for deleting, below). Types attached later (by another module), facets and
  failure types need no right of their own: they go with the object, and a right on them moves
  nothing. An object created with several types moves by the right on one of them; to keep
  holders of that right from moving it, block `place` or `remove` on another of its types. A
  right on a supertype does not place or remove an object of a subtype. A block on any type of
  the object still stops the move.
- Attaching an existing object as a part needs read on it and `place`, by the same rule, in
  each room of the whole where the object does not lie yet. A part created in the same order
  needs only `create`.
- **Parts take the rights of their whole.** Whoever may `read`, `write`, `delete`, `freeze`,
  `hide`, `derive` or `history` a whole may do so with its parts (`@partOf`), over up to four levels of
  parts, without a right on the parts' types. A block on a part's type still stops it. `create`,
  `place`, `remove` and `grant` do not pass to parts. This holds for every part reference to a whole
  of a named type (not for a whole of any type, `*`), also
  where a module did not declare `@inheritsRights` before. The rights pass to the part's type that
  declares the part reference (and to its supertypes and subtypes), not to further types the same
  object carries: when an object is a part through a facet (a type attached to it), the whole's
  rights reach the facet's data, not the data of the object's other types. Those need rights on
  their types; a right in a room of the whole reaches them, since parts lie in every room of
  their whole.
- Deleting or freezing a whole object needs `delete` (`freeze`) in one of its rooms (also one
  it lies in through its whole or a placement rule) on `*` or on one type it has carried since
  its creation and that the holder may read (a transition rule until profiles name no types
  for it). Types attached later, facets and failure types do not count: a right on them only
  detaches them, and they need no right of their own to go with the whole. A profile that
  gives `delete` on such a type at `root` (to clear marks or work) therefore deletes no
  objects. Blocks, `@noFreeze` and the modules' `delete` hooks still stop it. See
  [Deleting, freezing and moving a whole](../developer/api.md#deleting-freezing-and-moving-a-whole).

## Rooms and the people who move them

Writing data never grants rights: setting a reference (making someone a team leader, assigning a
task) needs `write` on each object whose end is data and `read` on each object whose end is a lookup
(both ends are data for mutual and part references); an object created in the same order counts as writable, and
your own account and groups need no `read`. Rooms are the exception, since a right
at a room covers what lies below it.

- Moving a room under another parent needs `remove` on rooms (`base:Room`) in the old parent and
  `place` on rooms in the new one, and read on the new parent. Write on a room renames it but does
  not move it.
- These rights belong to the modules' carriers and to `base:admin`. A carrier's profile names
  `place` and `remove` itself. Give them to a person only by exception: that person can then pass
  on what lies in a room.
- The root room is never moved (`room.root_fixed`), and a room is never hung below itself
  (`room.cycle`).

The module's profiles decide who may write which object, and the tenant administrator decides who
gets a profile and at which room.

### Placement rules and assurances

A module may place objects by rules: a document lies in the room of its project, an archived
project's room hangs under the archive. Such placements belong to the module; removing one answers
`placement.owned`, and it ends by itself once the rule no longer holds.

The references a rule or assurance reads rooms from (a project's room, its contracts room) decide
where the module puts objects and who may reach them. If anyone could change them, the module's
guarantees would not hold, so only the module sets them, through its own operations ("assign
room"), and a tenant administrator gets `placement.end_reserved` when linking or unlinking them, or
when deleting a room one points at. What triggers a rule (a status) stays yours to change.

A module may also declare assurances, for example that nobody who is a guest in a project reaches
its contracts room. A guest assigned at the project's room itself reaches everything below it,
contracts included, so assign the guest profile at a room inside the project beside the contracts
room. An assignment or group membership that would break an assurance is refused with
`assurance.violated`; its `params` name the assurance, the object and `reason`. To make it, first
end the other assignment or membership that, together with it, breaks the assurance (an
assignment of the module's profiles at or above the excluded room). If a module's reference
points at the wrong room, the operator repairs it (`i3cm-server repair room-end`).

Objects a caller may not read do not exist for them: the API answers `not found`, never `forbidden`.

## Park rooms

Every active module has a park room: a room outside the tree under the root, for what the module
keeps for itself (templates, data of its own). Neither rights at the root nor a tenant administrator reach
it through the object API (one exception: `base:admin` reads the module records in the park room of
`base`, below); a block at the root does. Only the module writes there: its carrier
(with `impersonate`) and the module sync. Creating or placing there is `park.write_reserved`,
also for a tenant administrator; writing an existing object there is `object.not_found` for
anyone who cannot read it, as for an unknown id. Objects do not cross between a park room and the
tree (`room.park_boundary`); a new object is created from a template instead.

A tenant administrator looks into a park room with

```sh
curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/park/<module>/objects?limit=100"
curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/park/<module>/objects/<id>"
```

Each look is recorded in the audit (`park.read`); the further pages of a list (`after` = `next` of
the previous page) within ten minutes count as one look. More than sixty looks of one account in a
minute are refused with `park.rate` (429). Each server process counts on its own: where an instance
runs several containers, an account gets up to sixty looks a minute from each of them.

The park room of `base` holds what the kernel records about the modules of the tenant: one
`base:Module` per active module (name, version, package hash, whether it is mandatory) and one
`base:Profile` per profile (its rights as the module declares them). The rooms and carriers a
module brought carry `base:Registered` with a key such as `mail:inbox` (a carrier's key is its
name, such as `mail:sender`); a park room itself carries none, `base:Module` names it. `base:admin`
reads `base:Module` and `base:Profile`, and `base:Registered` on rooms and carrier accounts in the
tree, through the ordinary object API, without a look being recorded; the registered rooms inside a
module's park room are seen through `GET /v1/park/{module}/objects`:

```sh
curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/types/base:Module/objects"
curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/types/base:Profile/objects"
curl -H "Authorization: Bearer $TOKEN" "$SERVER/v1/types/base:Registered/objects"
```

Only the module sync writes them: creating, changing, attaching, detaching, linking, unlinking or
deleting them in an order is `base.managed` (409), and so is deleting, placing, removing or moving a
room or carrier the module registered. The room or the carrier account itself can still be renamed
or changed. Tenants created before 0.12.2 get these objects at the first module sync after the
upgrade; their module rooms and carrier accounts show one new version then.

## Settings of people

Each person has a personal room, made the first time the person saves settings or the kernel keeps
a refused office save for them: a room outside the tree under the root, like a park room, where the
kernel assigns the person the profile `base:self` (read, write, create and history on the settings
of every module; read on their save conflicts). It holds the person's settings, one object per
module, and their open save conflicts, which the person reads but cannot change; deleting an
account with open save conflicts needs a confirmation. Settings are a person's own choices (a signature, notifications, a
favourite color scheme), not data of the tenant: the kernel keeps them out of administration, so a
person can trust that what they set for themselves stays theirs.

A tenant administrator does not reach the personal room: not as a guardian, not with rights at the
root, not through the look into park rooms. Nor can they take it away from the person: unlike park
rooms, the room is not covered by a block at the root. Assigning a profile there gives
`rights.denied` (the room is not yours), `base:self` anywhere else `grant.reserved`; nothing is
placed or linked as a part into or out of the room (`room.park_boundary`). Deleting a person's
account deletes the room and the settings with it, also when the account goes as a part of another
object; deactivating the account keeps them. Agents and drones have no settings.

Settings are not secret from the operator: they are in the database and its backups until the
account is purged. Credentials do not belong in them.

A module's configuration in the tenant (its subtype of `base:ModuleConfig`, at most one object) is
an ordinary object in a room of the module: you read and change it like any other object, and the
module's profiles say who else may.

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

The operations in full: [Rooms and placements](../developer/api.md#rooms-and-placements).

## Profiles

A profile is a collection of rights; the word "role" is kept for business roles in a context (a team
leader of one team). Profiles come with the modules (`profiles` in `module.ts`) and are listed by
`GET /v1/profiles`. A right names a sign (`+` or `block`), kinds (`read`, `write`, `create`,
`place`, `remove`, `delete`, `grant`, `freeze`, `derive`, `history`, or `*` for all of them), types
(or `*`) and a room.

- `freeze`: freeze an object with its parts; from then on its data stay as they are.
- `derive`: write derived texts (renderings, OCR), also on a frozen object. It allows nothing
  else. Workers that write such texts for objects that get frozen need it from the start: `write`
  writes derived texts only until the object is frozen.
- `history`: read earlier versions. `base:admin` holds it; it is not yet enforced on reads of
  versions.

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"profile": "dms:clerk", "carrier": "<group or account id>"}' $SERVER/v1/assignments
```

assigns a profile to a group or an account. Assigning needs the right to grant rights in the
assignment's room (the root when none is given); a room that does not exist is `room.unknown`.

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
  in. An assignment without a room lies in the root room; each right of its profile acts at the
  room the profile names. An assignment at a room (`room` on the assignment) makes every right of
  the profile act at that room. `POST /v1/assignments` takes it as `room` (default: the root); `GET /v1/assignments` lists it.

Profiles carry no conditions and no minus rights. A module whose profile has a `when` condition
(also a path that starts with `_room`) or a right with the sign `-` is refused when it is loaded
(`module.conditions_unsupported`). To give a group of people access to a set of objects, put the
objects into a room and assign the profile there.

## Types and kinds

A right on a type covers that type's part of every object carrying it, also of objects of a
subtype: a right to read documents reads mails as documents (they show in document lists, with
their document attributes, texts and content), but not what only mails have (sender, recipients,
headers); that needs a right on mails.

- A block on `read` or `write` of a supertype stops that supertype's part of an object. A block on
  `delete`, `place` or `remove` stops the whole object, whichever of its types or supertypes it
  names, and a block on a part stops deleting its whole.
- `place` and `remove` are needed on each explicit type of the object (or on `*`). A right on a
  supertype does not place or remove an object of a subtype.
- Attaching an existing object as a part needs read on it and `place` in each room of the whole
  where the object does not lie yet. A part created in the same order needs only `create`.
- **Parts take the rights of their whole.** Whoever may `read`, `write`, `delete`, `freeze`,
  `derive` or `history` a whole may do so with its parts (`@partOf`), over up to four levels of
  parts, without a right on the parts' types. A block on a part's type still stops it. `create`,
  `place`, `remove` and `grant` do not pass to parts. This holds for every part reference to a whole
  of a named type (not for a whole of any type, `*`), also
  where a module did not declare `@inheritsRights` before. **Open question:** whether `delete` and
  `freeze` should pass to parts as well is not settled yet; this is how the 0.12 branch behaves.
- Deleting an object needs `delete` on `*` or on each type the object carries (implied types go
  with the types that imply them).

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

Objects a caller may not read do not exist for them: the API answers `not found`, never `forbidden`.

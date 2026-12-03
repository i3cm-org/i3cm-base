# Profiles, rooms, rights paths

## Rooms

Every object lives in exactly one room. Rooms form a tree under the root room; modules bring their own
rooms below the root, created on activation (`GET /v1/rooms` lists them by name). Rights given on a room
apply to its sub rooms. Objects change rooms with the order operation `move`.

## Profiles

A profile is a collection of rights; the word "role" is kept for business roles in a context (a team
leader of one team). Profiles come with the modules (`profiles` in `module.ts`) and are listed by
`GET /v1/profiles`. A right names a sign (`+`, `-` or `block`), kinds (`read`, `write` (a granted
write includes read; a `-` or `block` stops exactly the kinds it names, so `block write` leaves an
object readable), `create`, `place`, `remove`, `delete`, `grant`), types (or `*`) and a room.

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"profile": "dms:clerk", "carrier": "<group or account id>"}' $SERVER/v1/assignments
```

assigns a profile to a group or an account. Assigning needs the right to grant rights.

## Conditions

A right can carry a condition `when`: it applies only to objects for which the condition holds. The
condition uses the same filter language as views (states, dates, paths to the caller, named filters
of the module), so a step of a workflow can be a state that both a view and a right ask for. Paths to
the caller turn business roles into rights without a separate mechanism:

| Case | Right | Condition |
|---|---|---|
| team leader | `write` on `hr:LeaveRequest` | `applicant.team.leader = %me` |
| project lead | `write` on `pm:Milestone` | `project.lead = %me` |
| assignee | `read`, `write` on `tasks:Task` | `assignees = %me` |
| approval step | `write` on `hr:LeaveRequest` | `status = 'submitted' and applicant.team.leader = %me` |

A condition may start at the object's room: `_room.roomProject.projectMembers = %me` gives the members
of a project a right on everything that lies in the project's room; moved out, the right is gone. With
`*` as the type such a right covers every type in the room, but for rooms, groups, group memberships
and accounts it only reads: changing, creating or deleting those needs a right that names them, so
a member cannot move a subroom (and the rights that hang on it) elsewhere. Any other condition needs
named types. A
block may carry a `_room` condition as well (a reader of all deadlines who is member of a project does
not see those in the project's room). Two room levels up take four steps and are refused: a module
keeps a reference from the inner room to its project. Putting an object into such a room shares it. `applicant._createdBy = %me` holds for
objects whose applicant the caller created.

`%me` is the calling account and every group it belongs to. A path has at most three steps and may run
over any reference; conditions give `read`, `write` and `delete` on existing objects, and `create`
and `place` on the end state of the order: a conditional `create` is decided after all operations of
the order, on the object as it then is (with its links), so "create documents below a step whose
lead I am" is one order of `create` and `link`. `remove` and `grant` need unconditional rights. A
`block` may carry a condition too: it stops `read`, `write`, `delete` or `remove` of exactly the
objects the condition holds for (a booked entry, a signed contract), whatever else allows them, on
every way of reading (object, lists, views, events, module code); a block with a condition on
`create` or `place` is refused when the catalog is loaded (`profile.conditional_sign`). A block
binds the callers that hold the profile carrying it (through their account or one of their
groups), not everyone: it does not stop a caller without that profile, and never a guardian such
as `base:admin`. To seal booked entries for everyone, put the block into every profile that grants
the art on the type, or refuse the change in a `before` hook of the module, which runs for every
identity.
A block on `read` or `write` of a supertype stops that supertype's part of an object; a block on
`delete` or `remove` stops the whole object, whichever of its types or supertypes it names, and a
block on a part stops deleting its whole. A right on a type covers that type's part of every object carrying it, also of
objects of a subtype: a right to read documents reads mails as documents (they show in document
lists, with their document attributes, texts and content), but not what only mails have (sender,
recipients, headers); that needs a right on mails. Moving an object needs `remove` and `place` on
each of its types (or on `*`), and so does linking a part to a whole in another room, since the part
moves with it (a part created in the same order needs `create` or `place` where the whole is).
Deleting an object needs `delete` on `*` or on each type the object carries (implied types go with the types that imply them).

Writing data never grants rights: setting a reference a path runs over (making someone a team
leader, assigning a task) needs only write on one object and read on the other, like any reference.
Rooms are the exception. Tying a room to an object over such a reference (a project's room), or
untying it, needs `remove` on rooms in that room and write on the object; moving a room under
another parent needs `remove` on rooms in the old parent and `place` on rooms in the new one. Write
on a room does not move it. These rights belong to the modules' carriers and to `base:admin`; give
them to a person only by exception, since that person can then pass on what lies in a room.
Rights come from profiles alone. The module's profiles decide who may write which object (who may
change a team's leader is whoever may write the team), the tenant administrator decides who gets a
profile, and the data (who leads which team) decides where it applies. A module author should not
give write on objects that the module's own conditions depend on to the people those conditions
favour; otherwise they could put themselves into a condition by editing data. `typecat check` warns
(`rights.self_service`) when a profile may write what its own condition reads, and notes it when
another profile of the module may; a profile meant to administer such data says why with
`selfService: "…"` and is not reported.

Objects a caller may not read do not exist for them: the API answers `not found`, never `forbidden`.

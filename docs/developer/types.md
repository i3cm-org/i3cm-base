# Type notation

Types are TypeScript classes in `types/<module>/`. `typecat` reads them statically; nothing is
executed. A module directory contains `module.ts` (name, required modules, rooms, profiles) and
`i18n/<lang>.ftl` (Fluent display texts).

```ts
@ns("fibu")
export class JournalLine {
  @partOf entry!: Ref<JournalEntry, "lines", "1..n">;  // part of an entry; an entry has 1..n lines
  account!: Ref<LedgerAccount, "lines">;
  side!: Enum<"debit" | "credit">;
  amount!: Money;
}
```

* Optional attributes use `?`; all others are required.
* `extends` makes a subtype. It inherits attributes, references, `@hasContent` and `@texts` along
  the chain; in the catalog a subtype shows `content: null` and only its own text types, and the
  checker resolves content and texts through the ancestors. The supertypes of a type are fixed
  once objects carry it, in any tenant (deleted objects still kept count): an install that adds,
  removes or changes `extends` anywhere in its chain is refused with `install.supertype_changed`.
  The existing objects would have no row in a new supertype, so writing its attributes would
  fail with `type.not_attached`. To give existing objects more data, declare a new type with
  `@requires` and attach it to them in the module's `upgrade` hook. The one exception is
  `base:Folder` added on top of the chain (a type becomes a folder type, kernel feature
  `folder-supertype`): the module sync gives the existing objects the folder part, see
  [late folder types](#late-folder-types). Not for a type any of whose objects is a room,
  coincident ones included (`folder.attach_room`).
* `Ref<T, "end", "card">` references an object carrying type `T`; the second argument names the
  opposite end, the optional third one its cardinality (`"0..n"` by default, also `"1..n"`,
  `"0..1"`, `"1"`). Cardinality at this end follows the form: `Ref` = 1, `Ref?` = 0..1,
  `Ref[]` = 0..n (`@min(n)` for more). `AnyObject` as target accepts every object.
* Names at a type are its attributes, its own reference ends and the opposite ends of references
  pointing to it, including those of its supertypes. A name may occur only once within a module
  and against the base; equal names from unrelated modules are allowed and told apart by
  qualification in paths (``person.`verein:memberships` ``). Names starting with `_` are reserved,
  and so are the end names `clonedFrom` and `clones` of the kernel's reference `base:clonedFrom`
  at every object (`reference.reserved_end`; see [Cloning](api.md#cloning)).
* Class decorators: `@ns`, `@abstractType`, `@requires(A, B)` (one of), `@requiresAll(A, B)`
  (a type with `@requires`, `@requiresAll` or `@imprintsOn` is attached to objects of its host
  types: a *facet*; see [When `@requires` is checked](#when-requires-is-checked)),
  `@brings(B)` (every object of this type is also a B), `@imprintsOn(A)` (every A is also of
  this type), `@hasContent(mediaType?)`, `@texts("name:mediaType", ...)`, `@noGrep("name", ...)` (text
  types not searched by `grep`, e.g. the OCR layer of a scan), `@noSearch("name", ...)` (text types
  left out of the full-text search; independent of `@noGrep`; a name not declared with `@texts` is
  `typecat.unknown_text`), `@uniqueIn("room", "attr")`
  (attribute `attr`, own or inherited, unique per room among the objects that carry this type:
  `@uniqueIn("room", "contentHash")` on a subtype of a document makes only objects of the subtype
  count, not every document in the room; a second one gives `409 integrity.not_unique`),
  `@identifying("attr", ...)` (attributes of the class's `@uniqueIn("room", attr)` whose value stays
  taken while an object holding it is deleted, as `@identifying` on an attribute; another name is
  `typecat.bad_identifying`, in the catalog `type.bad_identifying`),
  `@derivedTexts("name", ...)` (text types of the class or a supertype that are derived from the
  object, such as a rendering or OCR: written with the right `derive`, also on a frozen object;
  every other text type is content and freezes with the object; a name not declared with `@texts`
  is `text.derived_unknown`), `@autoFreeze` (an object created with this type is frozen at the end
  of the creating order; not on types with `@requires`, `@requiresAll` or `@imprintsOn`, which
  is `autofreeze.attachable`, nor on structural types of the base), `@noFreeze` (an object is not frozen while it or a
  part of it carries a type so marked, `409 object.no_freeze`; the base's rooms, groups,
  memberships and accounts carry it and are never frozen; on a facet or a part type it marks work
  still to do, such as a job a drone works off or an error: the object is frozen once it is
  detached; a facet with `@noFreeze` that can be attached to an `@autoFreeze` type of its module,
  or a subtype of one, is the warning `nofreeze.on_autofreeze`; known limits: the warning looks
  at `@autoFreeze` types of the facet's own module only, and a `@noFreeze` type of the base that
  is a part (`@partOf`) of a module's type holds the whole open as well, so such a whole is not
  frozen while that part hangs at it). `@autoFreeze` and `@noFreeze` in one line of inheritance
  are `freeze.conflict`.
  `@movesWithHost` (only on a facet, a type with `@requires`, `@requiresAll` or `@imprintsOn`;
  elsewhere `movesWithHost.not_facet`, in the catalog `type.moves_with_host_not_facet`) has no
  effect any more; typecat warns `movesWithHost.no_effect`. It stays accepted so that catalogs
  carrying it keep loading. Moving an object needs `place` or `remove` on `*` or on one original
  type of the object; every other type, facets included, goes along without a right of its own
  ([Deleting, freezing and moving a whole](api.md#deleting-freezing-and-moving-a-whole)). A
  block on any type of the object still stops the move.
  `@retries(n)` marks a processing type (work a drone or a schedule does: an order subtype, or
  the result type of work on frozen objects): the kernel counts its failed attempts and after `n`
  (1 to 20, `@retries()` 3; else `failure.bad_retries`, not on an abstract class,
  `failure.abstract`) attaches its failure type `<Type>Failure`, which typecat generates (a
  `base:Failure`; a class of that name is `failure.name_taken`, a class extending
  `base:Failure` `failure.declared`). `@failureContext("name")` (only with `@retries`, else
  `failure.context_without_retries`) groups the failures of several processing types of the
  module in the failure list; see [Failures of processing work](api.md#failures-of-processing-work).
  The generated failure type is a type of the module like any other: a profile of the module names
  it in its rights by its full name (`{ art: ["read", "delete"], types: ["ex:ReviewFailure"], room:
  "root" }`), which lets its holders see and resolve those failures in the failure list.
  `@defaultView({...})` and `@iconWeight(n)` describe how objects of the type show in mixed lists
  (see [Default views](#default-views)).
  Cloning (see [Cloning](api.md#cloning)): `@noClone` on a facet (a type with `@requires`,
  `@requiresAll` or `@imprintsOn`, or a subtype of one) leaves it out of a clone: a job or a
  protocol belongs to the original, not to its copy. On a type that is no facet (a task that can be
  attached to any object) it leaves the type out when the object carries a type of another module
  not so marked; an object of the module's own types alone is cloned whole. Without a mark a clone
  leaves out every facet marked `@noFreeze` and every facet a named filter of a module names as its
  `type`; `@keepOnClone` (only on a facet, else `keepOnClone.not_facet`) keeps a facet of the latter
  kind, never one marked `@noFreeze` (`clone.conflict`). Types that are no facets are never left out
  by default. `@notClonable` on any type refuses the clone of an object that carries it (`409
  object.no_clone`), for every caller, the module's carrier too; a part of such a type is left out
  of the clone of its whole. All three are inherited by subtypes; `@keepOnClone` together with
  `@noClone` or `@notClonable` in one line of inheritance is `clone.conflict`. The catalog carries
  them as `noClone`, `keepOnClone` and `notClonable`.
* Attribute decorators: `@indexed`, `@unique` (per tenant), `@uniqueIn("room")` (per room, checked
  on the end state of an order; a deleted object holds neither kind of value: a new object may
  take it), `@identifying` (with `@unique` or `@uniqueIn("room")` on a single value, else
  `typecat.bad_identifying`, in the catalog `type.bad_identifying`: a value by which the module
  recognises what it has seen, such as a message id or a content hash; it stays taken while an
  object holding it is deleted, until the object is removed for good, so the next fetch does not
  bring a deleted mail in again; a new object with it gets `409 value.not_unique` with
  `deleted: true`; a restore of deleted objects, once there is one, checks it anew), `@searchable` (the value goes into the full-text search with weight
  B; `@searchable("A")` to `@searchable("D")` choose the weight, A ranks highest; only on string,
  text, enumeration, date and formatted attributes, else `typecat.bad_searchable`, in the catalog
  `type.bad_searchable`; an enumeration is indexed by its display label), `@noClone` (a clone does
  not take the value over; on a required attribute `typecat check` warns `noClone.required`: the
  clone fails with `value.required` unless a hook or a later `update` of the order sets it; a
  required `@unique` or `@uniqueIn` attribute of a part is left empty by every clone of its whole
  as well, `typecat check` warns `unique.required_part`: a `create` hook of the type must fill it);
  reference decorators: `@partOf`, `@inheritsRights` (with `@partOf`;
  redundant, `typecat check` notes `inheritsRights.redundant`), `@mutual`, `@ordered`, `@min`,
  `@noClone` (a clone of the holder does not take the link over; it sits at the end the type
  declares, the one it holds; not on a `@partOf` reference, `noClone.part_of`), `@weak` (the
  reference protects no target from being deleted: the delete ends its links, and the holder gets
  a version, see [References, rights and deletion](api.md#references-rights-and-deletion); not on
  `@partOf`, `weak.part_of`, nor where an end needs a link, `weak.required`: a required single
  reference, `@min(1)` or more, or with `@mutual` a target cardinality of `1` or `1..n`).
  `@rightsRelevant` is no longer needed and ignored (`typecat check` warns).
* References are directed: both ends are named, but each end is either a **datum** of its object
  or a **lookup**. The end that declares the reference (the holder) is a datum: the link is part of
  the holder's data, linking and unlinking need write on it, and the holder gets a version. The
  opposite end is a lookup: a search aid, linking to it needs read only, unlinking needs nothing
  there, and the target gets no version (see the API reference, "References, rights and
  deletion"). `@mutual` makes both ends data (write on both, both get a version); `@partOf` does
  so as well (`@mutual` next to `@partOf` is redundant, `typecat check` warns
  `reference.mutual_implied`). The catalog names the kind of each end (`"kind": "datum"` or
  `"lookup"`). Declare a reference on the object whose data it is: a document that concerns a
  project declares `concerns`, the project only finds its documents. `@partOf` makes the object a part of
  the referenced whole: parts lie in every room the whole lies in (they may have
  rooms of their own in addition) and are deleted with it. A part always takes the rights the
  caller has on the whole (catalog `"inheritRights": true` on every `@partOf`): `read`, `write`,
  `delete`, `freeze`, `hide`, `derive` and `history`, never `create`, `place`, `remove` or `grant`; over a
  chain of parts up to four levels; a block on the part's type still stops it. These rights reach
  the part's data of the type that declares the `@partOf` reference (and of its supertypes and
  subtypes), not of every type the part carries: when a facet `projects:Step`
  (`@requires(tasks:Task)`) declares a `@partOf` reference `project`, rights on the project reach
  the step's `projects:Step` data but not its `tasks:Task` data. Rights on `tasks:Task` in the rooms of the project reach that part (a part
  lies in every room of its whole). Freezing a whole
  freezes its parts. A change of a part versions its whole, at every level above it (see the API
  reference, "References, rights and deletion"). `typecat check` warns `partOf.rights_widened` for a `@partOf` without
  `@inheritsRights` (these parts gained delete and freeze, and read and write where they had
  none; the catalog marks such a reference `"rightsWidened": true`, and the module sync lists
  it under `partsWidened` when a new version of the module reaches a tenant, not at its first
  activation; `i3cm-server upgrade-012` names them per tenant too), and refuses a declared chain of parts deeper than four levels
  (`partOf.too_deep`; a type that is a part of itself is fine and inherits to the fourth level). The server holds such data
  to the same depth: a link that would put a part of the same type as its whole more than four
  levels below the topmost whole of that type is refused with `partOf.too_deep` (409); chains that
  are already deeper stay, only new links are checked.
* An object is a part of at most one whole. `@partOf` goes on a single reference
  (`Ref<T, End>`), never on a list (`Ref<T, End>[]`): `typecat` and the server refuse it with
  `reference.part_of_list`. A type may declare several part references (a note that is a part of
  a document or of a box), and a facet may add one, but each object has at most one live whole
  over all of them at the end of an order (409 `object.second_whole`, see
  [Parts](api.md#parts) in the API reference).

## Value types

| Notation | Stored as | JSON |
|---|---|---|
| `string`, `boolean`, `Int`, `Decimal<P,S>` | text, boolean, bigint, numeric | string, bool, number, string |
| `Text<"TXT"\|"MD"\|"HTML">` | jsonb | `"..."` or `{"format": "MD", "content": "..."}` |
| `LocalDate`, `DateTime`, `Time`, `Duration` | date, timestamptz (UTC), time, text | ISO 8601 strings |
| `Enum<"a"\|"b">` | text | string |
| `Money` | jsonb | `{"amount": "12.50", "currency": "EUR"}` |
| `Formatted<"email"\|"url"\|"iban"\|"phone">` | text | string, checked on write |
| `Recurrence` | text | RRULE (RFC 5545), e.g. `FREQ=MONTHLY;BYDAY=1MO` |
| `Struct<{...}>` | jsonb | object with primitive fields |
| `T[]` | array (jsonb for structured values) | array, ordered, duplicates allowed |

## Display texts

`i18n/<lang>.ftl` holds `<ns>-<Type>-name` and `<ns>-<Type>-description`; variables are the
attributes of the type and its supertypes. The API picks the language from `Accept-Language`.
`<ns>-<Type>--view-description` is the description of the default view (Markdown, see
[Default views](#default-views)). `<ns>-<Type>--field-<key>` labels a field of a
[view provider](#view-providers).

## Default views

A type can bring a **default view**: how an object of it shows in a mixed list (the hits of the
search, the header of a viewer, any list of objects): an icon, the display name, a description in
Markdown and the views it can be opened in. It only shows; what is found is decided by the search.

```ts
@ns("mail")
@defaultView({
  icon: "mail.svg",                                                    // i3cm/ui/icons/mail.svg
  iconRule: { attr: "status", map: { open: "mail-open.svg", done: "mail-done.svg" } },  // optional
  views: ["mail:threads", "mail:mailbox"],                             // optional
  provider: "describeMail",                                            // optional, see below
})
@iconWeight(500)
export class Mail { … }
```

```ftl
mail-Mail-name = { $subject }
mail-Mail--view-description = From **{ $sender }**, received { $receivedAt }
```

* `icon` (required; `icon.missing` without it) names an SVG file of the module's `i3cm/ui/icons/`.
  Any other field than `icon`, `iconRule`, `views` and `provider`, or one of the wrong shape, is
  `defaultView.bad_definition`. `iconRule` picks another file by the value of a single-valued
  enumeration of the type or a supertype (not of a part, a reference target or a list); every key
  of `map` is a value of that enumeration (`defaultView.icon_rule` otherwise); a value without an
  entry in `map` shows `icon`. The server serves the files without a token under
  `/v1/ui/modules/{path}` as `<ns>/icons/<file>.svg` (the base's under `base`), only those in the
  catalog, after checking them against the same allowlist once more.
* `typecat` checks every file of `ui/icons/` against an allowlist and refuses it otherwise: only
  `.svg` files with names of letters, digits, `-`, `_` and `.`, no directories or links
  (`icon.not_svg`), at most 32 KiB (`MAX_ICON_BYTES`, `icon.too_large`), well-formed SVG with
  `svg` as its root and the elements of plain vector icons (`svg`, `g`, `path`, `circle`,
  `ellipse`, `line`, `polyline`, `polygon`, `rect`, `title`, `desc`, `defs`, `symbol`, `use`,
  `clipPath`, `mask`, gradients and `stop`; no `script`, `style`, `image`, `foreignObject`, `a`,
  animations, text outside `title`/`desc`, DOCTYPE or CDATA: `icon.element`), presentation and
  geometry attributes only (no `style`, no event handlers: `icon.attribute`), references only
  inside the file (`#id`, `url(#id)`, checked after character references are decoded; `xmlns`
  only the SVG and XLink namespaces: `icon.external`). A colour other than `currentColor`, `none`,
  `inherit`, `transparent` or `url(#id)` is the warning `icon.color`: the frame decides the colour
  (see [ui.md](ui.md)). A file named in `icon`, `iconRule` or an aspect's `icons` that is not a
  checked file of the module is `icon.missing`. The checked files travel in the catalog (`icons`
  of the module).
* `@iconWeight(n)`, 0 to 1000 (default 0, else `defaultView.icon_weight`), orders the entries of
  an object (and with them its icons), highest first, then by type name.
* `views` names aspects of the module or of a module in its `requires` (`defaultView.view_unknown`)
  whose entry type is the type or a supertype (`defaultView.view_type`), each once
  (`defaultView.view_duplicate`). An entry offers a view only where the view would show the object
  to the caller: the module of the view is active, the object carries the entry type (or a
  subtype), matches `entry.where`, is readable and not deleted. Its label is the display name of
  the view (`<aspect>--label-_name`).
* The name is the display name (`<ns>-<Type>-name`). The description is the message
  `<ns>-<Type>--view-description` with the attributes of the type and its supertypes as variables
  (as `-name`), else that of the nearest supertype, else empty; `-description` stays plain text
  for trees and type lists. It is Markdown (paragraphs, lists, emphasis, code; no images, tables,
  HTML or links to objects). Every placeable comes out as text: a backslash goes before each ASCII
  punctuation character of its output and any run of white space (line breaks included) becomes
  one space, so a value cannot emphasise, link or start a block; the mark-up comes from the message
  alone. Functions (`TIME($receivedAt)`) and selectors (`{ $status -> [in_progress] … }`) see the
  value as it is; only what they put out is masked. A language that names the type needs the
  description too (`defaultView.text_missing`). An aspect overrides it as the name:
  `<ns>-<aspect>--<ns>-<Type>--view-description`. The description is looked up in the language
  asked, first for the type, then for each supertype (nearest first), with an aspect's override
  before each; only if none is found there, the same in English; else it is empty. A placeable
  that may be empty does not belong inside emphasis (`**{ $a } { $b }**` shows the asterisks when
  `$a` is empty): emphasise each value on its own.
* An aspect may give its own icon per type (`icons`, see [Aspects](#aspects-views)). Asked in that
  aspect, it replaces the type's icon and `iconRule`, for the type and its subtypes; each type
  keeps one icon, the icons of an object's types stand side by side.
* A subtype without its own `@defaultView` has the one of its nearest supertype; its own replaces
  it completely (icon, `iconRule`, `views`). `@iconWeight` is inherited on its own: a subtype
  without one has the weight of its nearest supertype that names one, else 0. Types brought along
  (`@brings`, `@imprintsOn`) have entries of their own.
* Types without a default view are left out of the lists and do not count in the search unless the
  caller asks for `all=true` (they then show in the general view: no icon, the name, no
  description, no views). A type whose content should be found needs a default view.
* The base brings default views for `base:Room`, `base:Person`, `base:Company`, `base:Group`,
  `base:PersonAccount`, `base:AgentAccount`, `base:DroneAccount` and `base:GroupMembership`
  (names and assignments only, no secrets); `base:DroneConfig` has none.

The API: `GET /v1/objects/{id}/default-views` and `POST /v1/objects/default-views` (see the API
reference).

### View providers

The declaration fills a default view from the object's own attributes. To show values of other
objects (the sender's name instead of its id) or computed ones (a count, a sum), a default view
names a **view provider**: an operation of the module's code that assembles display values and
fields for a page of objects (see [0031](../decisions/0031-view-providers-assemble-default-views-with-the-callers-rights.md)).

```ts
@defaultView({ icon: "mail.svg", provider: "describeMail" })
export class Mail { … }
// module.ts
export const operations: OperationDef[] = [ { name: "describeMail", dataSource: true } ];
```

```ftl
mail-Mail--view-description = { $hasSender ->
        [yes] From **{ $senderName }**
       *[other] An e-mail
    }{ $attachments ->
        [0] {""}
        [one] , one attachment
       *[other] , { $attachments } attachments
    }
mail-Mail--field-sender = Sender
```

* `provider` names an operation of the module that declares the type (`op` or `ns:op`; the catalog
  keeps `ns:op`), marked `dataSource: true` and not `hookOnly`: `defaultView.provider_unknown` for
  any other name, `defaultView.provider_not_data_source` for an operation without `dataSource: true` or with
  `hookOnly`. The server
  checks the same when it loads the catalog. A subtype without its own `@defaultView` inherits the
  provider with the rest; it is then called with the subtype's name as `type`.
* The kernel calls it once per provider and type with the objects of a request whose answer is
  not cached (of a page of the search, of up to 200 ids of `POST /v1/objects/default-views`;
  possibly fewer than the page), in the **caller's identity**, read only, and rolls its
  transaction back. What it reads goes through the host functions and their rights: a linked
  object the caller may not read does not exist for it, nor does a hidden one in a list (see
  [modules.md](modules.md#view-providers), also for how to write one).
* Its `values` become variables of the name and description messages (next to the attributes,
  overriding one of the same name) and are masked in the Markdown like any placeable. Its `fields`
  are display fields `{key, label, value}` in plain text; the label is the message
  `<ns>-<Type>--field-<key>` of the type or its nearest supertype (an aspect overrides it as
  `<ns>-<aspect>--<ns>-<Type>--field-<key>`), in the language asked, else in English, else the key.
* Without an answer (the provider fails, writes, answers what it was not asked, or runs out of
  time) the entry is the declared default view, and its `provider` says why. Write the messages so
  that they read well without the provider's values: a variable the provider did not set shows as
  `{$name}` in a placeable, while a selector on it falls back to its default variant
  (`{ $hasSender -> [yes] … *[other] … }`, as above).
* The example module's `example:Note` names `describeNote`: the title of the note above it and
  the number of notes below it.

## Structures and folders

`base:Structure` is the abstract kernel type of rooms and folders; it holds their `name`. Rights
never name it (`rights.structure_type`): a right on `base:Room` covers the name of a room, one on
`base:Folder` (or on the folder's folder type) the name of a folder; lists over `base:Structure`
ask each object for the part it carries. A module type does not derive from `base:Structure`
(`type.structural_subtype`); a module's folder type derives from `base:Folder`:

```ts
/** @ns acme */
export interface Binder extends Folder {}
```

`base:Folder` has `parent` (`@partOf`, the parent folder), `of` (`@partOf`, the object a top folder
belongs to, reverse end `_ownFolders`), `items` (`@weak`, what it files, reverse end `_folders`)
and `compartment` (set by the kernel). `of` points to any type and so passes no rights; a folder
type that wants the rights of its object declares its own narrower `@partOf` reference. Folders
nest without a depth limit; rights reach parts over four levels, as everywhere.

A module names its folder types in `module.ts`:

```ts
export const folderTypes: FolderTypeDef[] = [
  { type: "Binder",
    compartments: [{ key: "contracts", title: { en: "Contracts", de: "Verträge" } }],
    accepts: ["Contract"] },
];
```

`type` is a type of the module that derives from `base:Folder`; `compartments` are sub-folders
the kernel creates with every new folder of the type (named by the English title, shown in the
caller's language); `accepts` limits what the folder and every folder below it file; `upload`
names an operation of the module for uploads (no route uses it in this release); `itemsFrom`
and `nameFrom` serve a type that becomes a folder type in an update (below). A declaration that does
not fit is `folderTypes.bad_definition`. A profile for people with write on every `base:Folder` is
reported as a warning (`rights.folder_broad`).

<a id="late-folder-types"></a>**A type that becomes a folder type later.** A module whose type
kept its own name and items (`class Binder { name!: string; items?: Ref<Doc, "binders">[] }`)
makes it a folder type in a new version: `class Binder extends Folder {}` drops `name` and
`items` (a subtype may not declare them again, `type.redefined_attribute`), and the folder type
names what the type stored before:

```ts
export const folderTypes: FolderTypeDef[] = [{ type: "Binder", itemsFrom: "items", nameFrom: "name" }];
```

`itemsFrom` is the end of the reference the type's own part held, `nameFrom` the attribute; both
name what the type no longer declares (`folderTypes.bad_definition` otherwise). The install
accepts `base:Folder` added on top of the chain of a type with objects, unless one of them is a
room (`folder.attach_room`, coincident ones included); any other change of supertypes stays
refused. The module sync of each tenant then, before the module's own sync and its `upgrade` hook, gives every object of the
type the parts `base:Folder` and `base:Structure` with the same id and moves the values: the
links become links of `base:Folder.items` (`@weak` from then on: a link to an object deleted
before is not taken over, except at a frozen folder; an object is filed once), the value becomes
`base:Structure.name`, and the old links end and the old column is emptied in the same step. Until
then the old values show nowhere, as for any attribute the schema no longer names, and the old
strong reference protects nothing. An object that is a folder already through another type gets
the old links added to the ones it files and the old name only where it has none; an open
explicit transaction with objects of the type, pending links of the old reference or writes to
an object the move takes holds the move back (`folder.move_blocked`) until it ends. In the sync,
which also covers objects made after the install's check, a coincident room is merged like any
other folder, and a room without the folder part fails the module's sync with
`folder.attach_room`. Frozen
objects are moved too, with their content as it was; every object moved gets a version of the kernel's own, listed with the kind `migration`. See
[Modules](modules.md#late-folder-types) for the sync.

A structure with both `base:Room` and `base:Folder` is **coincident**: a room that is a folder at
the same time. It is created with both types in one `create`; see [folders](api.md#folders).
Both types have an end `parent` and an end `children`; on a coincident structure the bare names
(in `get`, `ends`, `GET /v1/objects/{id}/ends/{end}` and paths) are the room's, as on any room;
the folder's parent is the room's parent anyway, and the folder routes read its sub-folders.

A folder type may name the type of its sub-folders with `children: "<type>"` (a subtype of
`base:Folder`); `POST /v1/folders/{id}/children` without `type` creates one of it.

## Room kinds and seats

A module declares **room kinds** in `module.ts`: templates of rooms that serve an object of the
module and come with **seats**, the roles people (or groups) hold at such a room.

```ts
export const roomKinds: RoomKindDef[] = [{
  name: "mailbox", title: { en: "Mailbox", de: "Postfach" },
  serves: { type: "Mailbox", via: "room" },   // the object the room serves, over a reference to it
  seats: [
    { name: "owner", title: { en: "Owner" }, profiles: ["owner"], single: true, fill: "grant" },
    { name: "deputy", title: { en: "Deputy" }, profiles: ["reader"], fill: "operation", operation: "pickDeputy" },
  ],
}];
```

A room gets its kind with `base:Room.kind` (`<module>:<kind>`) when it is created, and only from
a carrier of the module that declares the kind, not from anyone else, not even a guardian
(`room.kind_foreign`); the kind is fixed afterwards (`room.kind_fixed`). A room that has no kind
gets one later with an `update` of `{"base:Room": {"kind": …}}`, once, for rooms the module made
before it declared the kind: in the module's lifecycle hooks (`activate`, `upgrade`), and
(feature `room-kind-later`) outside them from the module's code, an operation or a schedule,
running as a carrier of the module on a room that very carrier created. In a hook and outside one
the kind is one the module declares and has not retired (`room.kind_unknown`, `room.kind_retired`),
the room's protection holds as for any write, the room's own as well (`room.protected`, `art`
`write`), and the change is a version of the room like any update. Outside a hook everyone but the
carrier that created the room is refused with `room.kind_fixed`: persons, a guardian, the module's
code acting as its caller, and another carrier of the module. Code of another module gets
`room.kind_foreign`, as in a hook.
An update that names the kind a room has (or no kind for
a room without one) and nothing else (empty types aside) changes nothing: it writes no version and
needs no right beyond reading the room. An unknown kind is `room.kind_unknown`, a retired one (`retired: true`) is
`room.kind_retired` for new rooms, a kind with `folder` needs `base:Folder` in the same create
(`room.kind_needs_folder`). `folder` makes the room a coincident structure, `folderOperations`
(`file`, `unfile`, `mkdir`, `rmdir`, `rename`, `upload`, each `{op, title}`) name operations
the kernel will start for the folder routes on it (operations marked `kernelOnly`; those routes
are not part of this release). A declaration that does not fit is `roomKinds.bad_definition` (with
`module` and `kind`): a kind or seat name that is empty, repeated or holds `:` or `/`, a
`serves.via` that is not a reference of the served type to one `base:Room`, unknown types in
`folder`, `folderOperations` on a kind without `folder` or with other keys, an operation (of a
folder operation or a seat) the module does not have, a `fill` other than `grant` or
`operation`, or a seat without profiles.

A seat at a room is a group of the kernel (a **seat group**, `base:Group.seat` =
`<module>:<kind>/<seat>`, named `seat:<room>:<seat>`) that lies in the room and holds an
assignment of each of the seat's profiles there. Seating someone is a membership in that group;
only the kernel writes seat groups, their assignments and memberships (`seat.kernel_only`), no one
else names or marks a group like one, whether creating, updating or attaching `base:Group`
(`group.name_reserved`, `seat.kernel_only`; groups are not cloned, `object.no_clone`), and a seat group is a member or holder
nowhere else (`seat.holder_invalid`, reason `seat`). Only a group of the kernel's that lies in its
room counts as a seat.

**A seat names a role, never a right.** Name a seat for what its holder is at the room ("owner",
"clerk", "reviewer", "deputy"); the rights come from the seat's profiles. A seat that only repeats
a right ("readers", "writers") is a poor name: give it the role it stands for. The rights of a seat
hold at its room and the rooms below it, not at rooms beside it; a module that wants the same role
at another room seats the holder there in its code. A tenant has no seats of its own: the only
seats are those modules declare. Profiles can still be assigned directly at a room, beside its
seats.

- `profiles`: profiles of the module itself (`seat.foreign_profile`), without rights for a fixed
  room and not `assign: "data"` (`seat.profile_fixed_room`). A profile with `*` or foreign types
  is reported as a warning (`seat.profile_broad`).
- `single: true`: one holder, an account (`seat.single_taken` when taken).
- `fill: "grant"` (default): whoever may grant memberships at the room (`grant` on
  `base:GroupMembership`) and holds the rights of the seat's profiles there seats.
  `fill: "operation"`: only the module's code running as its carrier seats
  (`seat.operation_only`, naming `operation`). The browser frame offers such a seat with a button
  that calls the operation (`POST /v1/modules/{module}/ops/{operation}`) with `{"room", "seat",
  "holder", "change": "seat" | "unseat"}` (`holder` the account or group the person picked, absent
  when the operation picks it itself); the operation checks the caller (`may-caller`) and seats as
  the carrier. Unseating such a seat also works without it, through the holders routes. `fill` governs seating only: on any seat, whoever
  may grant memberships at the room (within the limits of granting) and the module's carrier
  unseat, and every holder leaves on their own, also at a room it does not read.
- A carrier of the kind's module takes its own module's assignments and seats back without the
  limit of its own rights (`grant.beyond_own` does not apply to ending them).
- An agent a person invited seats and unseats nobody (`rights.denied`, reason `delegated`;
  through module code `grant.reserved`, reason `delegated`).
- Deleting a room ends its seat groups, their memberships and assignments as the kernel: the
  right to delete the room is enough (other groups and assignments in the room still need
  `grant`); it runs no `seat` hook. Deleting a holder takes it off its seats as the kernel: the
  right to delete the holder is enough, and a frozen object's derived reference to it does not
  stand in the way.

**Derived references.** A reference of the served type may derive from seats:

```ts
@seat("mailbox", "owner") owner?: Ref<Account, "ownedMailboxes", 1>;
@seat("mailbox", ["owner", "deputy"]) staff?: Ref<Carrier, "staffedMailboxes">[];
```

The kernel writes it at every change of seating, in the same order, from the holders of the seats
at the room the object serves (the union for several seats), and whenever the object is linked to
such a room or let go of it, gets the served type, or is cloned (a clone gets it from its room,
never from its source); a frozen object keeps its value. A change of seating at a room and a write
of the derived references of an object linked to it wait for each other, so neither misses what
the other writes. The kernel writes an object only where a derived reference changes: a lock
(`/v1/locks`) of someone else on a served object refuses a change of seating only when it changes
that object (`lock.held`, naming the object and the lock only to a caller who reads the object).
Nobody else writes it (`attribute.derived`); `GET /v1/types/{t}` names the seats under
`derived.seat`. `@seat` belongs to an optional, not part-of reference of the served type, to
`base:Carrier` (to an account where every seat is `single`); a single reference only for one
`single` seat (`seat.bad_derived`).

**The `seat` hook.** `{ kind: "mailbox", on: "seat", phase: "after", op: "seated" }` runs after
every change of seating at a room of the kind, with `{room, kind, seat, holder, change: "add" |
"remove"}`.

**Groups become seats (`adopt`, kernel feature `seat-adopt`).** For existing stock, the order
operation `{"op": "adopt", "room", "seat", "group"}` turns a group that lies in a room of the kind
into the seat group of `seat`, see [modules](modules.md#groups-become-seats).

Not part of this release: synchronising kinds and rooms on a module update (rooms of a kind a
module drops, rooms named in `rooms` with a kind), the folder operations of a room kind, uploads
into folders.

## Profiles

```ts
export const profiles: ProfileDef[] = [
  { name: "accountant", rights: [
    { sign: "+", art: ["write", "create"], types: ["fibu:JournalEntry", "fibu:JournalLine"], room: "fibu" } ] },
];
```

`sign`: `+` or `block`. `art`: read, write (includes read), create, place, remove, delete, grant,
freeze, derive, history, hide (see [profiles and rights](../tenant-admin/profiles-and-rights.md));
`*` names every art, `hide` among them.
`types`: type names or `*`. `room`: `root`, a room path of the module, `park` (or a path under it),
or a room of a module in `requires`; without `room` the right acts only where the profile is
assigned (see [modules](modules.md#rooms-the-park-room-and-profiles)). `includes` lists profiles that
a profile contains. A right acts at its room and on everything that lies below it. Rights carry no
conditions: a right with `when` or with the sign `-` refuses the module at load
(`module.conditions_unsupported`). Write on rooms does not include `place` and `remove`; a profile
that moves rooms names them on `base:Room`. `assign` (`"person"` by default, `"account"` or
`"data"`) says who the profile is meant for, a hint for user interfaces the kernel does not check
when the profile is assigned; `GET /v1/profiles` reports it.

## Settings and configuration

The base brings two abstract types (`@noFreeze`) for modules to derive from, each at most once per
module (`settings.multiple`, `config.multiple`):

```ts
import { ns, Text } from "@i3cm/lib";
import { PersonSettings, ModuleConfig } from "@i3cm/base";

/** What each person sets for the module: one object per person, in the person's personal room. */
@ns("demo")
export class Settings extends PersonSettings {
  signature?: Text<"MD">;
  notify?: boolean;
}

/** The module's configuration: one live object per tenant. */
@ns("demo")
export class Config extends ModuleConfig {
  greeting?: string;
}
```

* `base:PersonSettings` has no attributes of its own and the reference `person`
  (`Ref<PersonAccount, "settings">`), which `PUT /v1/settings/{module}` links. Its objects lie in
  the person's personal room; only the person reaches them, and module code only those of its own
  module ([API](api.md#settings-of-a-person)). They lie nowhere else: no other type brings a
  settings type (`@brings`) and a settings type imprints on no other type (`@imprintsOn`);
  typecat and the server refuse both (`type.settings_implied`), and a placement rule does not
  carry settings out of the personal room.
* `base:ModuleConfig` has the reference `colorScheme` (`Ref<AnyObject, "colorSchemeOf">`, at most
  one target): the color scheme chosen for the module. The kernel does not check what it points
  to; a module checks it in a hook ([modules](modules.md#settings-configuration-and-color)). The
  tenant holds at most one live object of each subtype (`config.exists`). A profile that writes
  the configuration names the subtype and `base:ModuleConfig`.
* A person's choice of a color scheme is a reference in the settings of the color scheme module;
  the kernel knows it as nothing more.
* Types declare no default values: settings before the first write are `{}`.

Placement rules (`placements`) and assurances (`assurances`) in `module.ts` let the kernel place
objects and check rooms and rights at the end of every order; see
[modules](modules.md#placement-rules). The ends they read rooms from are room ends: declare them
as data ends on `base:Room` (`room?: Ref<Room, "projects">`), and only the module's carrier sets
them.

## Module records

The base keeps what it knows about the modules of a tenant as objects of three types. The module
sync writes them from the installed packages: on activation, at the setup of a tenant and with
every sync (an upgrade updates them in place, with a new version). Any other write, in any order
and by anyone, is `409 base.managed`; modules cannot derive types from them
(`type.structural_subtype`).

| Type | Attributes and references | Where |
|---|---|---|
| `base:Module` | `name` (`@unique`), `version` (the version whose lifecycle hooks ran in the tenant), `packageSha256` (of the installed package; none for a module of the server's own catalog), `mandatory`, `rulesHash`; `park: Ref<Room, "parkOf", "0..1">` (the module's park room) | park room of `base` |
| `base:Profile` | `name` (`@unique`), `guardian`, `includes: string[]`, `rights: Struct<{sign, arts, types, room?}>[]` (arts and types comma-separated, `room` as the module declares it); `module: Ref<Module, "profiles">` | park room of `base` |
| `base:Registered` | `key` (`@unique`): `<module>:<path>` for a declared room, the carrier's name (`<module>:<name>`) for a carrier, `<module>:drone:<form>` for the drone account the kernel made for a drone form; `module: Ref<Module, "registered">` | attached to the room, the carrier account or the drone account (not to the park room: `base:Module.park` names it) |

There is one `base:Module` per active module, `base` and the mandatory modules included. Profiles a
module no longer defines keep their `base:Profile`, as they keep their rights, and stay linked to
the module: only a comparison with the package tells them apart. A room path two modules declare is
one room, registered by the module that created it. A carrier named like a declared room path would
share its key and is refused (`carrier.name_taken`). A module type may `@requires` one of these
types, but not `@brings` it (`type.brings_managed`). Besides the types themselves, placing,
removing, moving and deleting a registered room or carrier is `base.managed`. `rulesHash` is the hash of
the placement rules, assurances and rooms the tenant applied (written only when a rules run
completes; empty for a module without rules).
The profile `base:admin` reads the three types in the park room of `base` through the object API.

## Tokens and invitations

Every token and every invitation of a tenant is an object in the park room of `base`, written only
by the kernel ([api](api.md#tokens)). Any other write is `409 base.managed`; modules cannot derive
types from them. Account and token ids are id-valued text attributes. `hash` is the SHA-256 of the
secret, never the secret: a sign-in hashes the secret it is shown and never accepts a hash. The
kernel derives its index of hashes from the objects, so a tenant restored whole under its id lets
its tokens in again. When a token was last used, and how often a used agent invitation was tried
again, are not versions.

| Type | Attributes |
|---|---|
| `base:Token` | `hash` (`@unique`), `account` (`@indexed`), `kind` (`bearer`, `device`, `operator`), `label`, `expiresAt`, `revokedAt`, `fromSession` (made by a request signed in through a browser session), `parent` (the token an operator session was opened with), `provisional` (issued over the bridge or by a controller's renewal, not yet acknowledged), `purpose` (`personal-tool` for a person's token for a tool of their own, see [Tokens](api.md#tokens)) |
| `base:Invitation` | `hash` (`@unique`), `account` (`@indexed`), `createdBy`, `expiresAt`, `usedAt`, `revokedAt`, `device` (the token its redemption made), `deviceExpiresAt`, `claim` (the claim of a new tenant's administrator), `kind` (`device`, or `agent` for an agent a person invites, with `label`, `mode`, `tokenDays` as asked; mode `module` for a redemption code a module issued for one of its agent accounts) |

Issuing, revoking, redeeming and acknowledging each write a version. The profile `base:admin` reads
both types in the park room of `base` through the object API, with accounts, labels, times and
hashes (never secrets): code of a module that reads, exports or indexes the park room sees them
too.

## Generators and the settings of the tenant

Generators, their templates and the settings of a tenant are objects in the park room of `base`,
`@noFreeze`, written only by the kernel; any other write, placement, removal, deletion or link is
`409 base.managed`, and modules cannot derive types from them. Ids are id-valued text
attributes; JSON is kept as text.

| Type | Attributes |
|---|---|
| `base:Generator` | `origin` (`module`, `tenant`, `user`), `module` (`@indexed`), `name`, `identity` (`@indexed`, the account it runs as), `owner` (`@indexed`, user generators), `rrule`, `target` (JSON text: `{"op", "params"}` or `{"clone": true, "room"}`), `rules` (JSON text), `state` (`active`, `resting`), `failures` (in a row), `runs` (successful), `since` (occurrences before it are not run), `lastRun: Struct<{due, doneAt?, result?, error?, created?}>` (`result`: `ok`, `skipped` or an error id; `error` and `created` as JSON text), `notice: Struct<{error, count, updatedAt}>` (`error` as JSON text) |
| `base:GeneratorTemplate` | `generator` (`@indexed`, its generator's id), `ord`, `data` (JSON text of `types`, `texts`, `links`), `contentFrom` (the object a clone takes its content from at the time of the run) |
| `base:TemplateContent` | `template` (`@indexed`); with content: what a template of an earlier version was given, kept when the object it was taken from changed or went before the upgrade; it goes with its template |
| `base:TenantSettings` | `timeZone`, `development`, `developmentSince`, `searchConfigs: string[]`; one per tenant, made with it |

Save conflicts ([api](api.md#save-conflicts)) are two more kernel types, in the person's own room
rather than the park room of `base`. Only the kernel creates, changes or ends them
(`saveconflict.kernel_only`), modules cannot derive from them, and no module hook runs on them.

| Type | Attributes |
|---|---|
| `base:SavedDocument` | none; the kept bytes are its content, earlier refused saves of the same session its earlier versions |
| `base:SaveConflict` | `original` (`@indexed`, the id of the object the save was meant for, no reference), `originalName`, `session` (the public id of the office pass), `versionAtOpen`, `versionAtSave`, `reason` (`frozen`, `lock_lost`, `denied`, `outdated`, `hook`, `unreadable`), `text`, `source` (`wopi`, `api`), `savedAt`, `saveKey` (`@unique`), `taskPending`; requires `base:SavedDocument` |

The routes of [generators](api.md#generators) write generators and templates, `PUT
/v1/tenant/time-zone`, `PUT /v1/tenant/search-configs` and the switch to development mode the
settings. Each run of a generator is a version (`lastRun`, `runs`, `failures`, `notice`), with
what a successful run created; a passing conflict writes none. Versions are never trimmed: about
2.4 KB a run with indexes and the run's transaction, some 3.5 MB a day for a module schedule that
runs every minute (tenant and user generators run at most hourly). Which container ran it is not
kept. No profile reads generators, templates and kept content through the object API: users
reach them only through their routes, which check the origin, and otherwise they are seen only in
a backup. Their versions carry the errors and parameters of runs: a profile that read the park
room of `base` for them would see those. `base:admin` reads `base:TenantSettings`, and so does
code of a module that reads the park room with such rights; module code takes the time zone from
the host function `tenant-time` (WIT 0.12.0) or compares with `today()` in a filter. The kernel
keeps the columns of the tenant it reads on every request (`time_zone`, `development`, `development_since`, `search_configs`) derived from the settings
object, written with it and rebuilt from it at every start; development mode stays on once on,
whatever an object restored from an earlier state says.

## Backup scopes

Which tenants a backup reader reads is an object `base:BackupScope` in the park room of `base` of
the operator tenant, written only through `/v1/operator/backup-scopes`
([api](api.md#backup-readers)); any other write is `409 base.managed`, and modules cannot derive
types from it. `drone` (`@unique`, an id-valued text attribute like `base:Token.account`) is the
drone account; `tenants` the tenant ids it reads, or `allTenants: true` for every tenant, those
made later included. An ended scope keeps its object without tenants. The type has no frozen
versions (`@noFreeze`).

`base:AgentAccount` carries `origin`: `module:<name>` for an account a module made through its
carrier for the person who asked (that person is its `sponsor`), empty otherwise. Only the kernel
sets it, and it never changes (`409 base.managed`). Such an account also carries
`deactivatedBy` while it is switched off: `module` (the module did it), `sponsor` (its sponsor was
deactivated or deleted) or `admin` (anyone else, through an update). The `sponsor` link stays when
the sponsor is deleted and carries no mark of it: check that the sponsor still exists. Only the
kernel writes `deactivatedBy` (`409 base.managed`); see
[agent accounts of a module](modules.md#agent-accounts-of-a-module).


## When `@requires` is checked

`@requires` and `@requiresAll` are checked on the end state of an order, for each object whose
types the order changed: created, a type attached, a type detached. Such an object must then carry
what each of its types requires (`409 integrity.violated` with `type.precondition`): a facet is
not attached without its host, and the host is not detached while a facet requires it. An order
that leaves the types of an object alone (writing attributes, linking, placing, freezing) does
not check them. So when a new version of a module adds `@requires` to a type, its existing
objects stay usable until the module's `upgrade` hook attaches the host; frozen objects keep
their types as they are. The module sync and the activation report, per type, the objects that
carry it without what it requires as `requiresUnmet` (counted after the module's hooks ran,
frozen objects included); the next order that changes the types of such an object must attach
the host as well (or detach the type).

**Detaching removes the type's values.** A type attached again after a detach (in a later order
or in the same one) starts as on its first attach: with the values given in `attach`, every other
attribute empty (required attributes must be given, `value.required`). The values of the earlier
attachment stay only in the object's versions (`GET /v1/objects/{id}/versions`).

**Names on several types.** A type that attaches to a host may declare an attribute or reference
end named like one of another type on the same object, also of another module. Filters, hooks and
module code resolve such a bare name for the module that writes it (its own types first, then the
base's), see [Names shared with other modules](modules.md#names-shared-with-other-modules).

## Aspects (views)

An aspect describes how objects are traversed and shown (a view: objects are stored once,
the aspect only arranges them). If a grouping expression yields several values, the object
appears under each of them, and group counts are occurrences. An aspect has an entry type with optional grouping,
and per type the attributes, sub nodes (direct or in folders), files, tabs and functions. Paths
are FHIRPath expressions (strict standard; profile "views": `where`, `ofType`, `first`, `last`,
`count`, `exists`, `empty`, `not`, `toString`, `substring`, `upper`, `lower`). Names starting with
`_` are reserved: `_content`, `_texts` (with one entry per text type), `_id`, `_room` (a room the object
lies in; with several placements, the first one),
`_createdBy`, `_createdAt`, `_changedBy`, `_changedAt` (last change of any readable part),
`_version` (the version to send back as `expectVersions`, e.g. as a column of a tab). The
order of keys is the display order, also between the `subNodes` and `files` blocks.

```ts
export const mailbox = aspect("mailbox", {
  entry: { type: "mail:Mail", groupBy: ["receivedAt.toString().substring(0, 10)"] },
  nodes: {
    "mail:Mail": {
      attributes: { sender: "sender", attachmentCount: "attachments.count()" },
      subNodes: { attachments: { path: "attachments", folder: true } },
      files: { "mail.eml": "_content", "mail.md": "_texts.`mail.md`" },
      tabs: { attachments: { path: "attachments", columns: { file: "filename" } } },
      functions: { reply: { url: "/modules/mail/reply" }, archive: { op: "mail:archive" } },
    },
  },
});
```

`icons: { "ns:Type": "file.svg" }` (top level of the aspect, beside `entry` and `nodes`) gives a
type, also one of another module, its own icon in this aspect, for its subtypes too (see
[Default views](#default-views)): the file is one of the aspect's module's `ui/icons/`
(`icon.missing`), the key a type of the build (`typecat.unknown_type`); anything else than such
an object is `aspect.bad_icons`.

A function names exactly one of `url` and `op`. With `url` it opens a page of the module. With
`op: "ns:op"` the kernel runs an operation of the aspect's own module on the node
(`POST /v1/aspects/{aspect}/function`, see [api.md](api.md#functions-of-a-node)); the operation
must not be `hookOnly`. typecat refuses both or neither with `aspect.bad_function` and an
operation of another module, an unknown one or a `hookOnly` one with `aspect.foreign_function`;
the server checks the same when it loads the catalog (`aspect.bad_function`).

Group nodes carry tabs too: `entry.groupTabs` is a list with one record per `groupBy` level (first
level first, `{}` for a level without tabs, at most as many entries as levels). The rows of a group
tab are the entry objects below the group, over all deeper levels, with the same rights and the same
`entry.where` as the group listing. Column paths are relative to the entry type. With `columns` the
tab is a grid, without a list of the objects:

```ts
export const folders = aspect("folders", {
  entry: {
    type: "mail:Mail",
    groupBy: ["folder", "receivedAt.toString().substring(0, 10)"],
    groupTabs: [
      { mails: {} }, // a folder: all its mails as a list
      { mails: { columns: { sender: "sender", subject: "title", received: "receivedAt" } } }, // a day: a table
    ],
  },
  nodes: { "mail:Mail": { attributes: { sender: "sender" } } },
});
```

A column that is a plain attribute of the entry type itself sorts in the database; any other column
(a computed path, an attribute of a supertype or host type) sorts in memory, for groups of up to
5,000 objects (`aspect.sort_too_large` beyond). Both compare numbers, integer and decimal attributes and
amounts by value and every other value as lower-case text, with empty cells last; a text attribute
holding "10" and "9" sorts as text. An export (CSV, XLSX) holds at most 20,000
rows; open a deeper group for more. A group the caller cannot read any object of does not exist for
them: every route that takes the node (details, tabs, `path`, `entry`, `index`, `children`)
answers `404 aspect.no_group`, the same as for a group key that does not exist. Each level of `groupTabs` is a record; tab names must not be empty, and the
column labels of a tab must be distinct.

A file may name a list of sources, `"mail.md": ["_texts.md", "_texts.txt"]`: the first one present
is read; writing the file always writes the first source, never a fallback (a missing first source is
created; content takes its media type from the file name).

Display texts within an aspect: `<ns>-<aspect>--<ns>-<Type>-name`/`-description`/
`--view-description`/`--field-<key>` override the global texts; `<ns>-<aspect>--label-<key>` names attributes, folders, tabs, columns and functions.
Folders keep their key as their name in paths (FUSE, tools, links in Markdown), whatever the
language; the translated label is only their display name.
A name rule may carry a fallback as the Fluent attribute `.fallback`; it applies when names in one
directory collide (otherwise ` ~2`, ` ~3` in id order):

```ftl
mail-mailbox--mail-Mail-name = { $sender } - { $subject }
    .fallback = { $sender } - { $subject } ({ $receivedAt })
```

At a type with `@requires(X)` (one type), `@requiresAll(...)` or `@imprintsOn(X)` (one type),
paths, filters and grouping rules may also use the names of the required host types: the object
carries them (e.g. at `tasks:Deadline` the attributes `due` and `status` of `tasks:Task`). An
object older than the requirement that does not carry the host yet (see
[When `@requires` is checked](#when-requires-is-checked)) has no value there. A name the facet
declares itself hides the host's attribute of that name: paths, filters and grouping at the facet
read the facet's own (`typecat check` warns `name.shadows_host`); writing is unaffected, values go
to the type that declares them. Filters can shift
`now()`, `today()` and date attributes by a quantity: `due <= today() + 7 days` (minutes, hours,
days, weeks, months, years; SQL intervals). Enum values get display texts from Fluent messages
`<ns>-<Type>-<attr>-<value>`; node details return them as `display` next to `values`.
Objects without a value for the grouping rule (null, empty string, empty list) form one extra
group with the empty key, labelled `<ns>-<aspect>--label-_none` (default "—"). A node definition
may be held in a module-level `const` and used by several aspects of the same file (static values
only, no function calls). Paths and name patterns may use `_content.filename`, `_content.mediaType`
and `_content.size` (`"{_content.filename}"`). A grouping rule is an attribute of the entry type itself, optionally with `.toString()`,
`.substring(0, n)` and finally `.upper()` or `.lower()`; list attributes are allowed. Grouping
always runs in SQL; other expressions are rejected when the catalog is loaded. A tab lists the objects reached by its
`path`; with `columns` a client shows it as a grid, without as a list. Functions are
declared and delivered with the node; the base does not call them yet.

// Type definition library for i3cm.
// These declarations exist only for the TypeScript compiler; `typecat` reads them
// statically and produces catalog.json. Decorators are never executed.

/* ---------- value types (see docs/developer/types.md) ---------- */
export type Int = number & { readonly __vt?: "int" };
export type Decimal<P extends number, S extends number> = number & { readonly __vt?: ["decimal", P, S] };
export type Text<F extends "TXT" | "MD" | "HTML"> = string & { readonly __vt?: ["text", F] };
export type LocalDate = string & { readonly __vt?: "date" };
export type DateTime = string & { readonly __vt?: "datetime" };
export type Time = string & { readonly __vt?: "time" };
export type Duration = string & { readonly __vt?: "duration" };
export type Enum<V extends string> = V;
export type Money = { amount: string; currency: string };
export type Formatted<K extends "email" | "url" | "iban" | "phone"> = string & { readonly __vt?: ["formatted", K] };
/** Recurrence rule in iCalendar RRULE syntax (RFC 5545). */
export type Recurrence = string & { readonly __vt?: "recurrence" };
export type Struct<F> = F;

/* ---------- references ---------- */
/** Cardinality at the opposite end of a reference. */
export type Card = "0..n" | "1..n" | "0..1" | "1";
/** Reference to an object carrying type T. `End` names the opposite end, `Back` its cardinality (default "0..n"). */
export type Ref<T, End extends string, Back extends Card = "0..n"> = { readonly __ref?: T; readonly __end?: End; readonly __back?: Back };
/** Any object, regardless of its types. */
export abstract class AnyObject {}

/* ---------- class decorators ---------- */
type Ctor = abstract new (...a: any[]) => any;
type ClassDeco = (target: any) => void;
type FieldDeco = (target: any, key: string) => void;
const noopC: ClassDeco = () => {};
const noopF: FieldDeco = () => {};

/** Namespace of the module that owns the type. */
export function ns(_name: string): ClassDeco { return noopC; }
/** The type cannot be attached on its own, only through subtypes. */
export function abstractType(_t: any) {}
/** Precondition: the type may only be attached to objects carrying one of the given types. */
export function requires(..._t: Ctor[]): ClassDeco { return noopC; }
/** Precondition: the type may only be attached to objects carrying all given types. */
export function requiresAll(..._t: Ctor[]): ClassDeco { return noopC; }
/** Implication declared by the new type: every object of the given types also gets this type. */
export function imprintsOn(..._t: Ctor[]): ClassDeco { return noopC; }
/** Implication declared by this type: every object of this type also gets the given types. */
export function brings(..._t: Ctor[]): ClassDeco { return noopC; }
/** Objects of this type may carry binary content. */
export function hasContent(_mediaType?: string): ClassDeco { return noopC; }
/** Text types attachable to objects of this type, as "name:mediaType". */
export function texts(..._defs: string[]): ClassDeco { return noopC; }
/** Text types of this class (by name) that `grep` does not search, e.g. the OCR of a scan. */
export function noGrep(..._names: string[]): ClassDeco { return noopC; }
/** Text types of this class (by name) that the full-text search leaves out (`GET /v1/search`);
 *  `grep` still searches them unless `@noGrep` names them too. */
export function noSearch(..._names: string[]): ClassDeco { return noopC; }
/** Text types of this class or a supertype (by name) that are derived from the object (a
 *  rendering, OCR): written with the art `derive`, also on a frozen object. Every other text type
 *  is content and freezes with the object. */
export function derivedTexts(..._names: string[]): ClassDeco { return noopC; }
/** An object created with this type is frozen at the end of the order that creates it (no right
 *  `freeze` needed; the module's freeze hooks run). Not on types attached to other objects. */
export const autoFreeze: ClassDeco = noopC;
/** An object carrying this type cannot be frozen (`object.no_freeze`). */
export const noFreeze: ClassDeco = noopC;
/** Left out of a clone (`{"op": "clone"}`). On a facet (a type with `@requires`, `@requiresAll` or
 *  `@imprintsOn`): the facet is not attached to the clone (a job or a protocol belongs to the
 *  original, not to its copy). On an attribute or a reference the type holds: not taken over.
 *  Facets with `@noFreeze` and facets a named filter of a module names as its `type` are left out
 *  without it. Inherited by subtypes. */
export const noClone: (target: any, key?: string) => void = () => {};
/** A facet that a named filter names as its `type` comes along with a clone after all (not one
 *  with `@noFreeze`). Inherited by subtypes; not with `@noClone` or `@notClonable` in one line. */
export const keepOnClone: ClassDeco = noopC;
/** Objects carrying this type cannot be cloned (409 `object.no_clone`), by anyone, also its
 *  module's carrier. A part of such a type is left out of the clone of its whole. Inherited. */
export const notClonable: ClassDeco = noopC;
/** A processing type: work a drone or a schedule does on objects of this type (an order subtype,
 *  or the result type of work on frozen objects). The kernel counts failed attempts (`fail`, and an
 *  expired lock taken by a filter on this type) and after `n` of them (default 3, at most 20)
 *  attaches the failure type `<Type>Failure` (generated, a `base:Failure`). */
export function retries(_n?: number): ClassDeco { return noopC; }
/** The failure context of a processing type: groups its failures in the failure list and its
 *  rights. Without it the context is the processing type itself. Only with `@retries`. */
export function failureContext(_name: string): ClassDeco { return noopC; }
/** Without effect (kept so that modules carrying it still compile; typecat warns): moving an
 *  object needs `place` or `remove` on `*` or on one original type of it, and every other type,
 *  facets included, goes along. Only on a facet (`@requires`, `@requiresAll`, `@imprintsOn`). */
export const movesWithHost: ClassDeco = noopC;
/** The default view of a type: how an object of it shows in a mixed list (search hits, the header
 *  of a viewer, generic lists). `icon`: an SVG file of the module under `ui/icons/`; `iconRule`:
 *  another icon by the value of an enumeration of the type or a supertype (a value without an
 *  entry shows `icon`); `views`: aspects that show the object as a node, offered as links. The
 *  description is the Fluent message `<ns>-<Type>--view-description`. Subtypes inherit it along
 *  `extends`; a subtype's own one replaces it. */
export interface DefaultViewDef {
  icon: string;
  iconRule?: { attr: string; map: Record<string, string> };
  views?: string[];
  /** The view provider: a data-source operation of this module (`op` or `ns:op`) that the kernel
   *  calls with a page of objects, with the caller's rights, to add display values (variables of
   *  the Fluent messages) and fields (`<ns>-<Type>--field-<key>` as label). */
  provider?: string;
}
export function defaultView(_def: DefaultViewDef): ClassDeco { return noopC; }
/** Order of the icons and entries of an object's types, highest first: 0 to 1000, default 0. */
export function iconWeight(_n: number): ClassDeco { return noopC; }

/* ---------- field decorators ---------- */
/** Minimum number of entries for a list reference at this end. */
export function min(_n: number): FieldDeco { return noopF; }
/** "Part of": this object is a part of the referenced whole. */
export const partOf: FieldDeco = noopF;
/** @deprecated Redundant (typecat notes it): a part always takes every right the caller has on its
 *  whole (a block on the part's type still stops it). */
export const inheritsRights: FieldDeco = noopF;
/** @deprecated Ignored (typecat warns): a reference is rights-relevant when a profile's rights path runs over it. */
export const rightsRelevant: FieldDeco = noopF;
/** Both ends are data: linking and unlinking need write on both objects, and both get a version.
 *  Without it only the declaring end is a datum; the other end is a lookup (read suffices to link
 *  to it, and it gets no version). */
export const mutual: FieldDeco = noopF;
/** The reference does not protect its target from being deleted: when the target is deleted
 *  (with `@mutual`, either object), the kernel ends the link in the same order and the object at
 *  the other end gets a version. Not on `@partOf` and not where an end needs a link (min 1). */
export const weak: FieldDeco = noopF;
/** The kernel writes the reference from the holders of seats of the room kind `kind` (a kind of
 *  this module, `name` or `ns:name`), at every change of seating, in the same order: the holders
 *  of the seat (or the union of the seats) at the room the object serves (`serves.via` of the
 *  kind). Only on the type the kind serves, pointing to `base:Carrier` (to `base:Account` for
 *  single seats); a single reference for one `single` seat, else a list. Nobody else writes it
 *  (`attribute.derived`); the type schema names it under `derived`. */
export function seat(_kind: string, _seats: string | string[]): FieldDeco { return noopF; }
/** Ordered reference (rank per target). */
export const ordered: FieldDeco = noopF;
/** Index the attribute for listing and range queries. */
export const indexed: FieldDeco = noopF;
/** The full-text search finds the attribute's value (string, text, enum by its display text,
 *  date as ISO text, formatted). `@searchable` weighs its words like `@searchable("B")`; `"A"`
 *  ranks highest, `"D"` lowest. */
export function searchable(target: any, key: string): void;
export function searchable(weight: "A" | "B" | "C" | "D"): FieldDeco;
export function searchable(a: any, _key?: string): any { return typeof a === "string" ? noopF : undefined; }
/** Attribute value is unique per tenant among current objects. */
export const unique: FieldDeco = noopF;
/** Attribute value is unique within a scope: `"room"` (among current objects of the type in the
 *  same room); a second one gives `integrity.not_unique`. */
export function uniqueIn(_scope: "room"): FieldDeco;
/** On a class: attribute `attr` (own or inherited) is unique within the room among the objects
 *  that carry this type, e.g. `@uniqueIn("room", "contentHash")` on a subtype of a document. */
export function uniqueIn(_scope: "room", _attr: string): ClassDeco;
export function uniqueIn(_scope: "room", _attr?: string): any { return _attr === undefined ? noopF : noopC; }
/** With `@unique` or `@uniqueIn("room")`: a value by which the module recognises what it has seen
 *  (a message id, a content hash). It stays taken while an object holding it is deleted, until
 *  the object is removed for good; a new object with it gets `value.not_unique` with
 *  `deleted: true`. Other unique values become free when their object is deleted. */
export function identifying(target: any, key: string): void;
/** On a class: attributes of its `@uniqueIn("room", attr)` that stay taken while deleted. */
export function identifying(...attrs: string[]): ClassDeco;
export function identifying(a?: any, _key?: any): any { return typeof a === "string" ? noopC : undefined; }

/* ---------- rooms and profiles ---------- */
export type Sign = "+" | "-" | "block";
/** `*` names every art. */
/** `hide`: hide objects, show them again and see hidden ones (a hidden object is unreadable for
 *  everyone else; its parts are hidden with it). */
/** `protect` (on `base:Room`): protect a room against writing and lift the protection; a path
 *  through a protected room grants only read, history and derive. */
export type Art = "read" | "write" | "create" | "place" | "remove" | "delete" | "grant" | "freeze" | "derive" | "history" | "hide" | "protect" | "backup" | "*";
/** `when`: condition in the filter language, e.g. `"status = 'submitted' and applicant.team.leader = %me"`
 *  or a named filter `"@submitted"` (plus rights on named types only). */
/** `room`: "root", a room the module declares (its path, such as "tpl/active"), "park" or a path
 *  under it, or a room of a required module. Without `room` the right has no fixed room: it acts
 *  only at the room of an assignment made there (not through an assignment with `profileRooms`). */
export interface RightDef { sign: Sign; art: Art[]; types: string[]; room?: string; when?: string }
/** `export const park: ParkDef` in module.ts: the types the module keeps in its park room, a room
 *  outside the tree that only the module's carriers write. `types` names types of the module itself
 *  or of a module in `requires`. */
export interface ParkDef { types: string[] }
/** `selfService`: why this profile may write data its own conditions depend on (silences the
 *  `rights.self_service` warning of `typecat check`). */
/** `assign`: who the profile is meant for, for the generic user administration: `person`
 *  (default; assigned to people), `account` (drones, workers, carriers) or `data` (assigned by
 *  module code from data, never by hand). */
export interface ProfileDef { name: string; guardian?: boolean; includes?: string[]; rights: RightDef[]; selfService?: string; assign?: "person" | "account" | "data" }
/** `export const folderTypes: FolderTypeDef[]` in module.ts: the module's folder types, each a
 *  subtype of `base:Folder` the module defines. `compartments`: sub-folders the kernel creates
 *  with every new folder of the type (not for a coincident structure), with their key and a title
 *  per language; they are neither renamed, moved nor deleted on their own
 *  (`folder.compartment_fixed`). `accepts`: the types an object needs one of to be filed in such a
 *  folder or below it (`folder.type_not_accepted`; none: any). `upload`: an operation of the
 *  module that uploads into such a folder. `itemsFrom` and `nameFrom`: for a type that gets
 *  `extends base:Folder` in an update, the names its own part stored the items (a reference)
 *  and the name under before; the module sync moves them into `base:Folder.items` and
 *  `base:Structure.name` of every existing object. */
export interface CompartmentDef { key: string; title: Record<string, string> }
export interface FolderTypeDef { type: string; compartments?: CompartmentDef[]; upload?: string; accepts?: string[]; itemsFrom?: string; nameFrom?: string; children?: string }
/** `export const roomKinds: RoomKindDef[]` in module.ts: templates of rooms with seats. A room
 *  carries a kind in `base:Room.kind` (`<module>:<name>`), set when it is created or once later in
 *  the module's `upgrade` hook, by a carrier of the module with `create` on `base:Room` at the
 *  parent. `serves`: the type of the module whose objects the room serves and their reference to
 *  the room. `folder`: rooms of the kind are coincident structures (created with `base:Folder` as
 *  well; `{ types }` limits what the folder shows); `folderOperations` name the module's
 *  operations (`kernelOnly`) the folder routes run on them. `retired`: no new rooms and no new
 *  seating.
 *  A seat gives its holders the seat's profiles (the module's own, without a fixed room) at the
 *  room and below it. `fill: "grant"`: anyone who may grant the profiles there seats, a holder
 *  unseats themself; `fill: "operation"`: only the module's code seats (`operation` names the
 *  operation the frame offers, input `{ room, seat, holder, change }`). `single`: at most one
 *  holder, an account. Titles and descriptions per language. */
export interface SeatDef { name: string; title: Record<string, string>; description?: Record<string, string>; profiles: string[]; single?: boolean; fill: "operation" | "grant"; operation?: string; operationTitle?: Record<string, string> }
export interface FolderOperationDef { op: string; title: Record<string, string> }
export interface RoomKindDef {
  name: string;
  title: Record<string, string>;
  serves?: { type: string; via: string };
  folder?: true | { types: string[] };
  folderOperations?: { file?: FolderOperationDef; unfile?: FolderOperationDef; mkdir?: FolderOperationDef; rmdir?: FolderOperationDef; rename?: FolderOperationDef; upload?: FolderOperationDef };
  seats: SeatDef[];
  retired?: true;
}
/** `export const color: ColorDef` in module.ts: the number in the color scheme the module starts
 *  at (an integer from 0, default 0); after the scheme's last number it goes on at 0. */
export interface ColorDef { start: number }

/* ---------- module code (WebAssembly component) ---------- */
/** An operation exported by the module's component. `impersonates`: carriers of this module the
 *  operation may swap to with `conn.impersonate`. `dataSource`: it only reads, whoever calls it;
 *  every write it (or what it calls) tries is refused with `module.read_only`. `hookOnly`: only
 *  the module's hooks run it; requests, schedules, user functions and calls are refused with
 *  `module.hook_only`. `directOnly`: runs only when an account starts it with a request of its own
 *  (`POST /v1/modules/{m}/ops/{op}`, a function at a node, a pane route); a call from module code,
 *  a hook, a schedule or a generator is refused with `operation.direct_only`. `humanOnly`: as
 *  `directOnly`, and the account is a person's (`operation.human_only` for agent accounts).
 *  `secretResult`: the answer carries a secret (a redemption code): it is never kept for a repeat
 *  with the same `Idempotency-Key` (`idempotency.secret_result`), nor by a generator run. */
export interface OperationDef { name: string; impersonates?: string[]; dataSource?: boolean; hookOnly?: boolean; directOnly?: boolean; humanOnly?: boolean; secretResult?: boolean; kernelOnly?: boolean }
/** `export const pane: PaneDef` in module.ts: the module offers the panes of agents. `type`: a type
 *  of the module with exactly one reference to `base:AgentAccount` (or a subtype); `show` and
 *  `keys`: operations of the module marked `directOnly` (or `humanOnly`), run in the caller's
 *  identity by `GET /v1/agents/{a}/pane` and `POST /v1/agents/{a}/pane/keys`. */
export interface PaneDef { type: string; show: string; keys: string }
/** A hook: the module's operation `op` runs `before` or `after` (default) `create`, `update`,
 *  `delete` of objects carrying `type`, or a write of their `content` or a `text` (only `textType`
 *  if given). A `before` hook may reject the order. A filter hook runs `op` after an order in which
 *  a written object entered (`enter`) or left (`leave`) the named `filter`; such a filter may not
 *  use `%me`, `now()`, `today()` or paths over references. Phase `commit` runs once per hook and
 *  object at the end of the order, read-only on the end state, and may still refuse it; it is
 *  deprecated in favour of phase `transaction`. */
export type HookDef =
  | { type: string; on: "create" | "update" | "delete" | "content"; phase?: "before" | "after" | "commit"; op: string }
  | { type: string; on: "text"; textType?: string; phase?: "before" | "after" | "commit"; op: string }
  /** A link at end `end` of an object of `type` is made or ended. */
  | { type: string; on: "link" | "unlink"; end: string; phase?: "before" | "after" | "commit"; op: string }
  | { filter: string; on: "enter" | "leave"; phase?: "after"; op: string }
  /** Freezing an object of `type`: `before` at the operation (the hook may still write the object
   *  and its parts), `commit` on the frozen end state. Also for `@autoFreeze` types at creation. */
  | { type: string; on: "freeze"; phase: "before" | "commit"; op: string }
  /** A type attached to or detached from an object that carries `type` (or the type itself):
   *  runs for every type of the object, so a module sees another module's type attached to its
   *  objects. `before` reads only and may refuse, `after` may write. Params carry `typeName`. */
  | { type: string; on: "attach" | "detach"; phase?: "before" | "after" | "commit"; op: string }
  /** Hiding an object of `type` or showing it again (`before` reads only and may refuse). */
  | { type: string; on: "hide" | "unhide"; phase?: "before" | "after" | "commit"; op: string }
  /** Lifecycle: once per tenant, as the module's (first) carrier, in the order that activates the
   *  module (`activate`, params `{ on, module, version }`) or brings a new module version into the
   *  tenant (`upgrade`, params `{ on, module, from, to }`). A failing hook refuses the activation or
   *  the sync of the module as a whole. Write it idempotent: it may run again (a module active
   *  before versions were recorded runs `activate` once at the next sync). */
  | { on: "activate" | "upgrade"; phase?: "after"; op: string }
  /** Transaction hook: once at the end of every transaction that changed objects of `type` (or a
   *  subtype), with the list of those objects and their kinds of change (`on`: one kind, a list,
   *  or none for all; `part`: a part of the object was created, changed, deleted or moved to
   *  another whole). It reads as the module's (first) carrier, only reads, and may refuse the
   *  transaction. The module needs a carrier. */
  | { type: string; phase: "transaction"; on?: TransactionKind | TransactionKind[]; op: string }
  /** A change of seating at a room of the room kind `kind` (`ns:name`), in the order that made it:
   *  per holder seated or unseated, directly or through `seat`/`unseat` of module code, and when a
   *  holder is deleted (not when the room is deleted). Params `{ room, kind, seat, holder, change:
   *  "add" | "remove" }`; phase after only. */
  | { kind: string; on: "seat"; phase?: "after"; op: string };
/** One entry of `changed` in the parameters of a transaction hook: the object, its kinds of
 *  change, whether it was deleted, the types attached and detached (sets), and `by`: the account
 *  that wrote the change (the identity of the code that ran it, a carrier rather than the outer
 *  caller), a list when several accounts changed the object in the order. */
export interface Changed { id: string; kinds: TransactionKind[]; deleted: boolean; attached?: string[]; detached?: string[]; by: string | string[] }
/** The parameters of a transaction hook. */
export interface TransactionHookParams { phase: "transaction"; type: string; changed: Changed[]; page: number; pages: number }
/** The kinds of change a transaction hook asks for. */
export type TransactionKind =
  | "create" | "update" | "delete" | "attach" | "detach" | "link" | "unlink" | "content" | "text" | "freeze" | "part";
/** A scheduled run of operation `op` per tenant, RRULE (RFC 5545), in the module's own identity. */
export interface ScheduleDef { op: string; rrule: string }
/** A rights carrier owned by the module (an agent account created on activation); `forTenantGenerators` lets tenant administrators run tenant generators as it. */
export interface CarrierDef { name: string; profiles: string[]; forTenantGenerators?: boolean }
/** The level of a page: where the frame places it and for whom. `operator` pages are declared and
 *  listed for the instance operator only, never in a tenant. */
export type PageLevel = "work" | "self" | "useradmin" | "moduleadmin" | "tenantadmin" | "operator";
/** Who sees a page; every condition given must hold. `profiles`: the caller holds any of them
 *  (own ones unqualified), directly or through includes, at any room. `may`: the caller has `art` on
 *  `type` at `room` (`root` or a room of the module). `tenantAdmin`: tenant administrators only. */
export interface PageRequires { profiles?: string[]; may?: { art: Art; type: string; room: string }; tenantAdmin?: boolean }
/** A browser page of the module. `name`: `[a-z][a-z0-9-]*`, unique in the module; the body is
 *  `<template data-page="<module>" data-name="<name>">` in the module's `ui/<module>.html` (not for
 *  operator pages). `title`: the title where the module's texts have none for `titleKey`.
 *  Without `requires`, everyone who sees the module sees the page; operator pages take none.
 *  `icon`: an SVG file of the module under `ui/icons/`; a `work` page needs one (its row in the
 *  sidebar, `page.no_icon` otherwise). */
export interface PageDef { name: string; level: PageLevel; title: string; titleKey?: string; icon?: string; requires?: PageRequires }
/** A named filter on objects of `type` (and its subtypes), referenced as `@name` (own module) or
 *  `@ns:name` in `when` and `where`. `openWork: true`: the objects it finds are work in progress;
 *  their room is not protected and they are not frozen while the filter finds them (no `%me`). */
export interface FilterDef { type: string; where: string; first?: FirstDef; openWork?: boolean }
/** Only the first `n` (1 to 1000) objects per group of a named filter: groups by the keys `per`
 *  (none: one group), ranked by the keys `order` (none: creation time), ties by id. A key is an
 *  attribute (also of a host or attached type) or `_createdAt`, in `per` also a reference end
 *  reaching at most one object or `_room`; an order key may end in ` asc` or ` desc`. At most 3 keys each.
 *  Such a filter carries no events and no `enter`/`leave` hooks. */
export interface FirstDef { n: number; per?: string | string[]; order?: string | string[] }

/* ---------- aspects (views) ---------- */
/** Paths are FHIRPath expressions relative to the node object. */
export interface NodeDef {
  attributes?: Record<string, string>;
  /** `dropType`: files copied into the folder become new objects of this type (writable views). */
  subNodes?: Record<string, { path: string; folder?: boolean; dropType?: string }>;
  /** File name -> `_content` or `_texts.<text type>`, or a list of them: the first present is
   *  read, writing always goes to the first. `{attr}` in the name is replaced. */
  files?: Record<string, string | string[]>;
  /** Objects reached by `path`; with `columns` shown as a grid, without as a list. */
  tabs?: Record<string, { path: string; columns?: Record<string, string> }>;
  /** User functions at the node: a page of the module (`url`) or an operation of the aspect's
   *  module the kernel runs at the node (`op`, `ns:op`; `POST /v1/aspects/{aspect}/function`,
   *  parameters plus `_context`: aspect, node, object, type). */
  functions?: Record<string, { url: string } | { op: string }>;
}
export interface AspectDef {
  /** `where`: condition in the filter language or a named filter `@name` (runs in SQL). */
  /** `groupTabs`: tabs of the group nodes, one record per `groupBy` level (first level first,
   *  `{}` for a level without tabs). The rows of a group tab are the entry objects below the
   *  group, over all deeper levels; column paths are relative to the entry type. With
   *  `columns` shown as a grid, without as a list. */
  entry: { type: string; groupBy?: string[]; where?: string; groupTabs?: Record<string, { columns?: Record<string, string> }>[] };
  nodes: Record<string, NodeDef>;
  /** Per type (`ns:Type`, also of other modules) an icon of the aspect's module (`ui/icons/`) that
   *  replaces the type's default icon where the default view is asked for in this aspect. */
  icons?: Record<string, string>;
}
/** A business aspect: traversal and display rules. The order of keys is the display order. */
export function aspect(_name: string, def: AspectDef): AspectDef { return def; }

/* ---------- answers ---------- */
/** What an order or an operation wrote (`_written` in the answer of `POST /v1/orders` and
 *  `POST /v1/modules/{m}/ops/{op}`, in a dry run what it would write). Object ids in `created`,
 *  `updated`, `deleted`, link ids in `linked`, `unlinked`; written objects the caller cannot read
 *  only count in `hidden`. The lists stop at 1000 ids (`truncated`). */
export interface Written {
  created: string[]; updated: string[]; deleted: string[]; linked: string[]; unlinked: string[];
  txn: number; hidden: number; truncated?: boolean;
}
/** The answer of a module operation over REST: the operation's own object, with `_written`. */
export type OperationResult<T extends object = Record<string, unknown>> = T & { _written?: Written };

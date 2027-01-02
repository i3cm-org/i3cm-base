import type { ProfileDef, OperationDef, HookDef, ScheduleDef, CarrierDef, FilterDef, RoomKindDef } from "@i3cm/lib";

export const module = { name: "example", requires: ["base"], version: "1.1.0", minKernel: "0.13.0-beta.2" };
export const rooms: string[] = ["example"];
export const profiles: ProfileDef[] = [
  { name: "writer", rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["example:Note", "example:Doc", "example:Template", "example:Review"], room: "root" },
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["example:Label"], room: "root" } ] },
  /** Sees and resolves the failed review work: the generated failure type, named like any type. */
  { name: "failures", rights: [ { sign: "+", art: ["read", "delete"], types: ["example:ReviewFailure"], room: "root" } ] },
  { name: "roomReader", rights: [ { sign: "+", art: ["read"], types: ["example:Note"], room: "example" } ] },
  /** Writes the module's configuration, which lies in the room `example`. */
  { name: "configurator", rights: [
    { sign: "+", art: ["read", "write", "create"], types: ["example:Config", "base:ModuleConfig"], room: "example" } ] },
  /** The seat `keeper` of a desk room: reads notes there (a seat profile names no room). */
  { name: "deskReader", rights: [ { sign: "+", art: ["read"], types: ["example:Note"] } ] },
  /** The carrier `desk`: makes desk rooms and seats their keepers. */
  { name: "deskAdmin", assign: "account", rights: [
    { sign: "+", art: ["grant"], types: ["base:GroupMembership"], room: "root" },
    { sign: "+", art: ["read", "write", "create"], types: ["base:Room"], room: "root" },
    { sign: "+", art: ["read"], types: ["example:Note", "base:Account", "base:Group"], room: "root" } ] },
  /** The carrier `usher`: seats keepers of desk rooms like `desk`, but reads no account or group. */
  { name: "usherAdmin", assign: "account", rights: [
    { sign: "+", art: ["grant"], types: ["base:GroupMembership"], room: "root" },
    { sign: "+", art: ["read"], types: ["base:Room", "example:Note"], room: "root" } ] },
];
/** 0.13 (kernel feature `seats`): a desk room has a single keeper, seated only by the module's
 * operation `seats` (which asks the caller's rights with `may-caller` first), and helpers anyone
 * who may grant seats; the hook `onSeat` notes every change of seating and refuses helpers. */
export const roomKinds: RoomKindDef[] = [
  { name: "desk", title: { en: "Desk", de: "Schreibtisch" },
    seats: [ { name: "keeper", title: { en: "Keeper", de: "Verwahrer" }, profiles: ["deskReader"], single: true,
      fill: "operation", operation: "seats", operationTitle: { en: "Choose the keeper" } },
      { name: "helper", title: { en: "Helper", de: "Gehilfe" }, profiles: ["deskReader"], fill: "grant" } ] },
];
/** Where the module starts in the color scheme. */
export const color = { start: 7 };
/** The module's own identity (`system`) and a carrier tenant administrators may let tenant
 * generators run as (`routine`); both are agent accounts created on activation. */
export const carriers: CarrierDef[] = [
  { name: "system", profiles: ["writer"] },
  { name: "routine", profiles: ["writer"], forTenantGenerators: true },
  { name: "desk", profiles: ["deskAdmin"] },
  { name: "usher", profiles: ["usherAdmin"] },
];
export const operations: OperationDef[] = [
  { name: "greet" },
  { name: "addNote" },
  { name: "stamp", impersonates: ["system"] },
  { name: "stampLinked", impersonates: ["system"] },
  /** As the carrier, assigns an upload its caller passed in (`upload`). */
  { name: "storeUpload", impersonates: ["system"] },
  /** Calls storeUpload (a called operation gets no upload grant). */
  { name: "callStore" },
  /** After-hook on labels: as the carrier, tries an upload handle found in its parameters. */
  { name: "grabUpload", impersonates: ["system"] },
  /** 0.7: call-data, run-worker, aspect-data. */
  { name: "dataCall" },
  { name: "makeDoc" },
  { name: "aspectData" },
  { name: "aspectDataAfterWrite" },
  /** 0.9: search, and a search after a write in the same order. */
  { name: "search" },
  { name: "searchAfterWrite" },
  /** 0.10: a QR code as SVG. */
  { name: "qr" },
  /** The lifecycle hook: gives desk rooms noted for it their kind as the carrier `desk`. */
  { name: "setup", impersonates: ["desk"] },
  { name: "stampDenied" },
  { name: "callGreet" },
  // a data source: reads only, whoever calls it (writes are refused with module.read_only)
  { name: "noteData", dataSource: true },
  { name: "sourceCallsWriter", dataSource: true },
  { name: "callNoteData" },
  /** The view provider of `example:Note` (a data source, see types/note.ts). */
  { name: "describeNote", dataSource: true },
  { name: "checkNote" },
  { name: "tick" },
  { name: "crash" },
  { name: "spin" },
  /** A hook handler: only hooks run it (a request or a call is refused). A title `usher seat <room>`
   * makes it seat the writer as the carrier `usher`, which reads no account: a hook serves no
   * person's request, so that fails. */
  { name: "onUpdate", hookOnly: true, impersonates: ["usher"] },
  /** Calls the operation it is given (`op`, `params`). */
  { name: "callAny" },
  /** Runs its `steps` in turn: `{op, params}` calls an operation, `{order}` runs an order itself. */
  { name: "steps" },
  /** Answers its parameters (a user function of the `notes` aspect). */
  { name: "echo" },
  { name: "findOpen" },
  { name: "refs" },
  { name: "getWith" },
  /** 0.13: a room's protection, as the caller or (`"as": "system"`) as the module's carrier. */
  { name: "roomProtection", impersonates: ["system", "desk"] },
  { name: "roomProtectionData", dataSource: true },
  { name: "onEnter" },
  { name: "onLeave" },
  { name: "onContent" },
  { name: "onSummary" },
  { name: "files" },
  { name: "tooBig" },
  { name: "putFail" },
  { name: "gen" },
  { name: "onLink" },
  { name: "checkAtEnd" },
  /** A transaction hook (phase `transaction`) where a catalog binds one: reads the changed objects
   * as the module's carrier and refuses (`txrefuse`) or reports what it got (`txreport`). */
  { name: "txCheck" },
  { name: "may" }, { name: "children" },
  { name: "refuse" },
  { name: "orderRaw" },
  /** Runs the order it is given as the module's carrier. */
  { name: "orderAsSystem", impersonates: ["system"] },
  /** Queries notes as the module's carrier (one page of ids). */
  { name: "queryAsSystem", impersonates: ["system"] },
  { name: "orderIgnore" },
  { name: "onAttached" },
  /** A create hook where a test catalog binds one: refuses a clone with what it got. */
  { name: "hookReport" },
  { name: "onNoteDelete" },
  { name: "onDocDelete" },
  { name: "rawQuery" },
  /** A hook handler writing as the module's carrier, and an operation that triggers it. */
  { name: "stampHook", impersonates: ["system"] },
  { name: "stampMe" },
  /** Two orders in one operation, answering what each returned (`conflicts`). */
  { name: "uniqueProbe" },
  /** 0.10: the settings of the person who asks (`person-settings`), and what the carrier gets. */
  { name: "mySettings", impersonates: ["system"] },
  /** 0.12: the installed modules, active or not, with their color start (`modules`). */
  { name: "modules" },
  /** 0.12: now, today and wall-clock times in the tenant's time zone (`tenant-time`). */
  { name: "tenantTime" },
  /** 0.13: explicit transactions, failures and `may-with` of module code, one action per call. */
  { name: "tx", impersonates: ["system"] },
  /** Reads an object by id; run by a hook, it refuses the order and says whether it could read. */
  { name: "peekSettings" },
  /** Before-hook on linking the configuration's color scheme: only a label will do. */
  { name: "checkScheme", hookOnly: true },
  /** Before-hook on links to a whole where a test catalog binds one: refuses a whole the caller
   * cannot read (directly, or through a failing `call` for a new note titled "bycall"), and
   * reports what it got at an end for a new note titled "linkreport <end>". */
  { name: "guardWhole" },
  /** Delete hooks where a test catalog binds them: `deleteGuard` (before) refuses deleting a
   * document whose state says "keep" or that the caller cannot read; `deleteLog` (after) notes
   * each delete with the object deleted along with (`deletedWith`). */
  { name: "deleteGuard" },
  { name: "deleteLog" },
  /** After-hook on deleting a note titled "release …": its children let go of it. */
  { name: "releaseChildren", hookOnly: true },
  /** 0.13, seats: desk rooms and their keeper as the carrier `desk`, one action per call (the
   * notes of the upgrade hook read and deleted as `system`). */
  { name: "seats", impersonates: ["desk", "system", "usher"] },
  /** The `seat` hook of desk rooms: a note for every change of seating; refuses helpers. */
  { name: "onSeat", hookOnly: true, impersonates: ["system"] },
  /** Only the kernel starts it (as it will for the folder routes): no request runs it. */
  { name: "deskFile", kernelOnly: true },
];
/** State filter for hooks: notes that are done (no %me, no time, no paths). */
export const filters: Record<string, FilterDef> = {
  done: { type: "example:Note", where: "status = 'done'" },
  /** No hook binds it: subscribers get its events (`GET /v1/filters/example:open/events`). */
  open: { type: "example:Note", where: "status = 'open'" },
  /** With time: no events, but drones poll it (`POST /v1/locks {"filter": "@example:late"}`). */
  late: { type: "example:Note", where: "due < now() and status != 'done'" },
  /** Notes to be stamped by the module's carrier (hook `stampHook`). */
  stampMe: { type: "example:Note", where: "title = 'stamp me'" },
  /** Over a list end: notes without children. A path, so no events and no hooks, but queries and
   * drones use it (`POST /v1/locks {"filter": "@example:childless"}`). */
  childless: { type: "example:Note", where: "children.empty()" },
};
export const hooks: HookDef[] = [
  // lifecycle: the templates the module needs, set up by purpose (idempotent), on activation and upgrade
  { on: "activate", op: "setup" },
  { on: "upgrade", op: "setup" },
  { type: "example:Note", on: "create", phase: "before", op: "checkNote" },
  { type: "example:Note", on: "update", phase: "after", op: "onUpdate" },
  { filter: "@done", on: "enter", op: "onEnter" },
  { filter: "@done", on: "leave", op: "onLeave" },
  { type: "example:Doc", on: "content", op: "onContent" },
  { type: "example:Doc", on: "text", textType: "example:summary", op: "onSummary" },
  { type: "example:Note", on: "link", end: "parent", op: "onLink" },
  { type: "example:Note", on: "unlink", end: "children", op: "onLink" },
  { type: "example:Note", on: "create", phase: "commit", op: "checkAtEnd" },
  { type: "example:Note", on: "update", phase: "commit", op: "checkAtEnd" },
  /** Attaching a type runs its create hooks; `op.op` tells attach from create. */
  { type: "example:Doc", on: "create", phase: "after", op: "onAttached" },
  /** Detaching a type runs the delete hooks of that type only. */
  { type: "example:Note", on: "delete", phase: "before", op: "onNoteDelete" },
  /** An after-hook of a delete reads the deleted note and its ends in the same order. */
  { type: "example:Note", on: "delete", phase: "after", op: "releaseChildren" },
  { type: "example:Doc", on: "delete", phase: "before", op: "onDocDelete" },
  /** A hook handler may impersonate a carrier its operation lists. */
  { filter: "@stampMe", on: "enter", op: "stampHook" },
  /** The color scheme of the configuration must be a label. */
  { type: "example:Config", on: "link", end: "colorScheme", phase: "before", op: "checkScheme" },
  /** Tries an upload handle that reached the hook in its parameters (refused: hooks get no grant). */
  { type: "example:Label", on: "create", phase: "after", op: "grabUpload" },
  /** Every change of seating at a desk room. */
  { kind: "desk", on: "seat", phase: "after", op: "onSeat" },
];
export const schedules: ScheduleDef[] = [ { op: "tick", rrule: "FREQ=MINUTELY" } ];

import type { ProfileDef, OperationDef, CarrierDef, HookDef } from "@i3cm/lib";

/** Kernel test module (not shipped): agents a person invites. Its code is the example module's
 * component, copied under this module's name; the operations dispatch by name. */
export const module = { name: "agents", requires: ["base"], version: "1.0.0" };
export const rooms = ["agents"];
export const profiles: ProfileDef[] = [
  /** Works on documents where it is assigned. */
  { name: "writer", rights: [ { sign: "+", art: ["read", "write", "create", "place", "remove", "delete", "freeze"], types: ["agents:Doc", "agents:Archived"] } ] },
  /** Works on documents everywhere (the carrier's). */
  { name: "allDocs", rights: [ { sign: "+", art: ["read", "write", "create", "delete"], types: ["agents:Doc"], room: "root" } ] },
  /** Reads documents where it is assigned. */
  { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["agents:Doc"] } ] },
  /** Reads notes, at the module's room only (with profileRooms). */
  { name: "noteReader", rights: [ { sign: "+", art: ["read"], types: ["agents:Note"], room: "agents" } ] },
  /** Hands out rights: assignments and memberships. */
  { name: "granter", rights: [ { sign: "+", art: ["read", "create", "grant"], types: ["base:Assignment", "base:GroupMembership", "base:Group", "base:Carrier"], room: "root" } ] },
  /** Includes the granter: carries grant through what it includes. */
  { name: "deputy", includes: ["agents:granter"], rights: [ { sign: "+", art: ["read"], types: ["agents:Doc"] } ] },
  /** Reads notes; nobody in the tests holds it. */
  { name: "outsider", rights: [ { sign: "+", art: ["read"], types: ["agents:Note"] } ] },
  /** Meant for people only. */
  { name: "personal", assign: "person", rights: [ { sign: "+", art: ["read"], types: ["agents:Note"] } ] },
  /** Reads and deletes groups and memberships everywhere. */
  { name: "groupKeeper", rights: [ { sign: "+", art: ["read", "delete"], types: ["base:Group", "base:GroupMembership"], room: "root" } ] },
  /** Keeps documents from being deleted. */
  { name: "keeper", rights: [ { sign: "block", art: ["delete"], types: ["agents:Doc"] } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["granter", "allDocs"] } ];
export const operations: OperationDef[] = [
  /** Answers its parameters. */
  { name: "echo" },
  /** Greets; only a person's own request starts it. */
  { name: "greet", humanOnly: true },
  /** Reads; a data source. */
  { name: "noteData", dataSource: true },
  /** As the carrier `system`, runs the order it is given: hands out rights, and is not humanOnly. */
  { name: "orderAsSystem", impersonates: ["system"] },
  /** Explicit transactions and `blockers` of module code (the component built against 0.13.0):
   * on the caller's handle, or as the carrier `system`. */
  { name: "tx", impersonates: ["system"] },
  /** Hook: when `agents:Archived` is detached from a document titled `lift:<assignment>`, the
   * carrier `system` ends that assignment (a block, say). */
  { name: "liftBlock", impersonates: ["system"], hookOnly: true },
];
export const hooks: HookDef[] = [
  { type: "agents:Archived", on: "delete", phase: "after", op: "liftBlock" },
];

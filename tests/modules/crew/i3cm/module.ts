import type { ProfileDef, OperationDef, CarrierDef } from "@i3cm/lib";

/** Kernel test module (not shipped): agent accounts a module makes for a person. Its code is the
 * example module's component built against `i3cm:module@0.11.0`, copied under this module's
 * name; the operations dispatch by name. */
export const module = { name: "crew", requires: ["base"], version: "1.0.0" };
export const rooms = ["crew", "crew/agents"];
export const profiles: ProfileDef[] = [
  /** Works on tasks (the carrier holds it, so at the root). */
  { name: "worker", rights: [ { sign: "+", art: ["read", "write", "create", "delete"], types: ["crew:Task"], room: "root" } ] },
  /** Reads tasks where it is assigned. */
  { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["crew:Task"] } ] },
  /** Moves tasks: never for an agent account of a module. */
  { name: "mover", rights: [ { sign: "+", art: ["read", "place", "remove"], types: ["crew:Task"], room: "root" } ] },
  /** Keeps tasks from being deleted: a block, never for an agent account of a module. */
  { name: "keeper", rights: [ { sign: "block", art: ["delete"], types: ["crew:Task"] } ] },
  /** Includes the granter: carries grant through what it includes. */
  { name: "deputy", includes: ["crew:granter"], rights: [ { sign: "+", art: ["read"], types: ["crew:Task"] } ] },
  /** Hands out rights: assignments and memberships. */
  { name: "granter", rights: [ { sign: "+", art: ["read", "create", "grant"], types: ["base:Assignment", "base:GroupMembership", "base:Group", "base:Carrier"], room: "root" } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["granter", "worker", "mover"] } ];
export const operations: OperationDef[] = [
  /** Answers its parameters. */
  { name: "echo" },
  /** One action on the module's agent accounts, as the carrier `system` or on the caller's handle. */
  { name: "agent", impersonates: ["system"] },
  /** As `agent`, its answer never kept: issues redemption codes. */
  { name: "agentCode", impersonates: ["system"], secretResult: true },
  /** As `agent`, read only. */
  { name: "agentData", impersonates: ["system"], dataSource: true },
  /** As the carrier `system`, runs the order it is given. */
  { name: "orderAsSystem", impersonates: ["system"] },
];

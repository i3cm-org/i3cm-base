import type { ProfileDef, OperationDef, CarrierDef } from "@i3cm/lib";

/** Kernel test module (not shipped): a second module beside `crew`, with the same component. Its
 * carrier never reaches the agent accounts of `crew`. */
export const module = { name: "crew2", requires: ["base"], version: "1.0.0" };
export const rooms = ["crew2"];
export const profiles: ProfileDef[] = [
  /** Reads items. */
  { name: "helper", rights: [ { sign: "+", art: ["read"], types: ["crew2:Item"], room: "root" } ] },
  /** Includes the granter: carries grant through what it includes. */
  { name: "deputy", includes: ["crew2:granter"], rights: [ { sign: "+", art: ["read"], types: ["crew2:Item"] } ] },
  /** Hands out rights: assignments and memberships. */
  { name: "granter", rights: [ { sign: "+", art: ["read", "create", "grant"], types: ["base:Assignment", "base:GroupMembership", "base:Group", "base:Carrier"], room: "root" } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["granter", "helper"] } ];
export const operations: OperationDef[] = [
  /** One action on agent accounts, as the carrier `system`. */
  { name: "agent", impersonates: ["system"] },
  /** As `agent`, its answer never kept. */
  { name: "agentCode", impersonates: ["system"], secretResult: true },
  /** As the carrier `system`, runs the order it is given. */
  { name: "orderAsSystem", impersonates: ["system"] },
  /** Calls the operation it is given (`op`, `params`), also of another module. */
  { name: "callAny" },
];

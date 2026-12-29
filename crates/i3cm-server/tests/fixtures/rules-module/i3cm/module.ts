import type { ProfileDef, CarrierDef, OperationDef, HookDef } from "@i3cm/lib";

// A module with placement rules and assurances (tests of the kernel). Its code is the example
// module's component: `orderAsSystem` runs an order as the carrier, `orderRaw` as the caller, and
// the hook `scriptHook` runs what a written project asks for in either identity.
export const module = { name: "rules", requires: ["base"], version: "1.0.0" };
export const rooms: string[] = ["rules", "rules/active", "rules/archive"];
export const profiles: ProfileDef[] = [
  { name: "worker", rights: [
    { sign: "+", art: ["read", "write", "create", "place", "remove"], types: ["rules:Project", "rules:Doc", "rules:Card", "rules:Pin", "rules:Task", "rules:Tray", "base:Room"], room: "root" } ] },
  // the profile of an assurance with `excludes`: who holds it in a project does not reach its contracts
  { name: "guest", rights: [ { sign: "+", art: ["read"], types: ["rules:Doc"] } ] },
  { name: "clerk", rights: [ { sign: "+", art: ["read"], types: ["rules:Doc"] } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["worker"] } ];
export const operations: OperationDef[] = [
  { name: "orderAsSystem", impersonates: ["system"] },
  { name: "orderRaw" },
  { name: "scriptHook", impersonates: ["system"], hookOnly: true },
];
export const hooks: HookDef[] = [ { type: "rules:Project", on: "update", phase: "after", op: "scriptHook" } ];
export const placements = [
  // a document lies in the room of its project (one step)
  { name: "docsAtProject", type: "rules:Doc", on: "project", action: "place", target: "project.room", fallback: "@rules" },
  // two rules into the same room
  { name: "openCard", type: "rules:Card", on: "state", is: ["open"], action: "place", target: "@rules/active", fallback: "@rules" },
  { name: "hotCard", type: "rules:Card", on: "hot", is: ["yes"], action: "place", target: "@rules/active", fallback: "@rules" },
  // a task lies in the room of the tray attached to its assignee (a type of this module on an
  // account or group, not the type the end reaches)
  { name: "tasksAtTray", type: "rules:Task", on: "assignees", action: "place", target: "assignees.taskRoom", fallback: "@rules" },
  // a required list of rooms: no fallback
  { name: "pinned", type: "rules:Pin", on: "at", action: "place", target: "at" },
  // the room of an archived project hangs under the archive
  { name: "archive", type: "rules:Project", on: "status", is: ["archived"], action: "reparent", room: "room", target: "@rules/archive", fallback: "@rules" },
];
export const assurances = [
  { name: "contractsInside", per: "rules:Project", room: "room", requires: "contracts" },
  { name: "guestNoContracts", per: "rules:Project", room: "room", profile: "guest", excludes: "contracts" },
];

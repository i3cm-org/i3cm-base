import type { ProfileDef, OperationDef, CarrierDef, PaneDef } from "@i3cm/lib";

/** Kernel test module (not shipped): offers the panes of agents. Its code is the example module's
 * component, copied under this module's name; the operations dispatch by name. */
export const module = { name: "panes", requires: ["base"], version: "1.0.0" };
export const profiles: ProfileDef[] = [
  /** Looks at panes. */
  { name: "viewer", rights: [ { sign: "+", art: ["read"], types: ["panes:Pane"], room: "root" } ] },
  /** Looks at panes and types into them. */
  { name: "typist", rights: [ { sign: "+", art: ["read", "write", "create"], types: ["panes:Pane"], room: "root" } ] },
  /** For agents: register their own pane (create it and link it to their account). */
  { name: "agent", assign: "account", rights: [
    { sign: "+", art: ["read", "write", "create"], types: ["panes:Pane"], room: "root" },
    { sign: "+", art: ["read"], types: ["base:AgentAccount"], room: "root" } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["typist"] } ];
export const operations: OperationDef[] = [
  { name: "paneShow", directOnly: true },
  { name: "paneKeys", directOnly: true },
  /** Answers its parameters; only a request starts it. */
  { name: "echo", directOnly: true },
  /** Greets; only a person's own request starts it. */
  { name: "greet", humanOnly: true },
  /** Calls the operation it is given (`op`, `params`). */
  { name: "callAny" },
  /** As the carrier `system`, calls the operation it is given. */
  { name: "callAsSystem", impersonates: ["system"] },
];
export const pane: PaneDef = { type: "panes:Pane", show: "paneShow", keys: "paneKeys" };

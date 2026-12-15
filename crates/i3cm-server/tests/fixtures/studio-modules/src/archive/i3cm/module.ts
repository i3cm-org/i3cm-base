import type { ProfileDef } from "@i3cm/lib";

/** Kernel test module (not shipped): an installed module the studio tests build against; mandatory,
 * so that it is active in every tenant. */
export const module = { name: "archive", requires: ["base"], mandatory: true };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [
  { name: "reader", rights: [
    { sign: "+", art: ["read"], types: ["archive:Document"], room: "root" } ] },
];

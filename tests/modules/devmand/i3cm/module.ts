import type { ProfileDef } from "@i3cm/lib";

/** Kernel test module (not shipped): active by itself in every development tenant, nowhere else. */
export const module = { name: "devmand", requires: ["base"], mandatory: "development", developmentOnly: true, minKernel: "0.12.0" };
export const rooms: string[] = ["devmand"];
export const profiles: ProfileDef[] = [
  { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["devmand:Note"], room: "devmand" } ] },
];

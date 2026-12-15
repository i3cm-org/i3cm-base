import type { ProfileDef } from "@i3cm/lib";

// The module of the upgrade fixture rebuilt for 0.12: no condition any more.
export const module = { name: "legacy", requires: ["base"], version: "1.1.0", mandatory: true };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [
  { name: "limited", rights: [
    { sign: "+", art: ["read", "write"], types: ["legacy:Sheet"], room: "root" },
    { sign: "block", art: ["delete"], types: ["legacy:Sheet"], room: "root" } ] },
  { name: "editor", rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["legacy:Folder", "legacy:Sheet"], room: "root" } ] },
];

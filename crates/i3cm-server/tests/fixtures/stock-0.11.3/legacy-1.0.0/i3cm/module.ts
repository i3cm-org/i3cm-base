import type { ProfileDef } from "@i3cm/lib";

// A module as a 0.11 instance had it (upgrade fixture): a profile with a condition that also
// blocks, and a profile without one.
export const module = { name: "legacy", requires: ["base"], version: "1.0.0", mandatory: true };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [
  { name: "limited", rights: [
    { sign: "+", art: ["read", "write"], types: ["legacy:Sheet"], room: "root", when: "title = 'open'" },
    { sign: "block", art: ["delete"], types: ["legacy:Sheet"], room: "root" } ] },
  { name: "editor", rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["legacy:Folder", "legacy:Sheet"], room: "root" } ] },
];

import type { ProfileDef } from "../lib";

export const module = { name: "base", requires: [] as string[] };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [
  { name: "admin", guardian: true, rights: [
    { sign: "+", art: ["read", "write", "create", "place", "remove", "delete", "grant"], types: ["*"], room: "root" } ] },
  { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["*"], room: "root" } ] },
  { name: "person-clerk", rights: [
    { sign: "+", art: ["write", "create", "delete"], types: ["base:Person", "base:Company"], room: "root" },
    { sign: "+", art: ["place", "remove"], types: ["*"], room: "root" } ] },
  // the kernel assigns it to each person at the person's own room, and only there: the person's
  // settings (every subtype of base:PersonSettings, which the kernel adds to the right)
  { name: "self", assign: "data", rights: [
    { sign: "+", art: ["read", "write", "create", "history"], types: ["base:PersonSettings"] } ] },
];

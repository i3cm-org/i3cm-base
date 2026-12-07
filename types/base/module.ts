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
  // reads the backup of the tenants in its scope; assigned to drone accounts only
  { name: "backupReader", rights: [ { sign: "+", art: ["backup"], types: ["*"], room: "root" } ] },
];

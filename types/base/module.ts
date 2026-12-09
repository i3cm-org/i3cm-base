import type { ProfileDef } from "../lib";

export const module = { name: "base", requires: [] as string[] };
export const rooms: string[] = [];
/** The park room of `base` keeps what the kernel writes about the modules of the tenant and its
 * invited agents, and in the operator tenant the hosts, deployments and catalog entries of the
 * instance; installs, tokens, invitations, generators with their templates and the settings of
 * the tenant in each tenant. */
export const park = { types: ["base:Module", "base:Profile", "base:Registered", "base:AgentAccount", "base:Delegation", "base:Host", "base:Deployment", "base:RegistryEntry", "base:Install", "base:Token", "base:Invitation", "base:Generator", "base:GeneratorTemplate", "base:TemplateContent", "base:TenantSettings"] };
export const profiles: ProfileDef[] = [
  { name: "admin", guardian: true, rights: [
    { sign: "+", art: ["read", "write", "create", "place", "remove", "delete", "grant", "history"], types: ["*"], room: "root" },
    // the guardian role does not reach park rooms: the modules of the tenant are read here
    { sign: "+", art: ["read"], types: ["base:Module", "base:Profile", "base:Registered", "base:Host", "base:Deployment", "base:RegistryEntry", "base:Install", "base:Token", "base:Invitation", "base:TenantSettings"], room: "park" } ] },
  // the operator of the instance: assigned only in the operator tenant, at its root, to person
  // accounts, by a person who holds it (the kernel checks); it gives no rights on objects, it opens
  // the operator routes
  { name: "operator", rights: [] },
  // installs modules for the tenant through POST /v1/installs (assigned to the account itself; the
  // tenant's administrators may anyway); no rights on objects
  { name: "installer", rights: [] },
  // invites agents with a copy of the holder's own rights (`POST /v1/agent-invitations`): assigned
  // at the root, to person accounts only (the kernel checks); it gives no rights on objects
  { name: "agentInviter", assign: "person", rights: [] },
  { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["*"], room: "root" } ] },
  { name: "person-clerk", rights: [
    { sign: "+", art: ["write", "create", "delete"], types: ["base:Person", "base:Company"], room: "root" },
    { sign: "+", art: ["place", "remove"], types: ["*"], room: "root" } ] },
  // the kernel assigns it to each person at the person's own room, and only there: the person's
  // settings (every subtype of base:PersonSettings, which the kernel adds to the right)
  { name: "self", assign: "data", rights: [
    { sign: "+", art: ["read", "write", "create", "history"], types: ["base:PersonSettings"] } ] },
];

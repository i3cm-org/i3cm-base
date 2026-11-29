import type { ProfileDef } from "@i3cm/lib";

/** A module that brings browser code: the component <test-hello> in its snippet. */
export const module = { name: "test", requires: ["base"] };
export const rooms: string[] = ["test"];
export const profiles: ProfileDef[] = [
  { name: "greeter", rights: [ { sign: "+", art: ["read", "write", "create"], types: ["test:Greeting"], room: "test" } ] },
];

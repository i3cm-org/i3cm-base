import type { ProfileDef, OperationDef } from "@i3cm/lib";

// A module whose types name the same reference end on a host and on the types that attach to it
// (tests of the kernel and typecat: both resolve the end of a link hook the same way). The test
// adds the hooks to the built catalog.
export const module = { name: "hookends", requires: ["base"], version: "1.0.0" };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [];
export const operations: OperationDef[] = [{ name: "guard" }];

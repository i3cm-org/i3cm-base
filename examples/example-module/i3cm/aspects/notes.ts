import { aspect } from "@i3cm/lib";

/** Notes as a flat list, with two user functions: one the kernel runs (an operation of this
 * module, with the node as `_context`), one that opens a page of the module. */
export const notes = aspect("notes", {
  entry: { type: "example:Note" },
  nodes: {
    "example:Note": {
      attributes: { title: "title" },
      functions: { echo: { op: "example:echo" }, help: { url: "/modules/example/help" } },
    },
  },
});

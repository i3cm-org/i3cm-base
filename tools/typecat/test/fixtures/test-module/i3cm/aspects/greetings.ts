import { aspect } from "@i3cm/lib";

export const greetings = aspect("greetings", {
  entry: { type: "test:Greeting" },
  nodes: { "test:Greeting": { attributes: { label: "label" } } },
});

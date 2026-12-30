// The frame uses only Fluent elements that its pages have been checked with in a browser; text
// input is a plain <input class="of-input">. An element name the bundle does not register renders
// as an empty, unknown element (its value is undefined), which unit tests cannot see.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const CHECKED = new Set(["fluent-button", "fluent-spinner", "fluent-tab", "fluent-tablist", "fluent-tree", "fluent-tree-item",
  "fluent-field", "fluent-text-input", "fluent-text"]);
const TAG = /(?:el|createElement)\(\s*["'`](fluent-[a-z-]+)["'`]|<(fluent-[a-z-]+)[\s>]/g;
const html = (name) => new URL(`../${name}`, import.meta.url);
const files = (dir) => fs.readdirSync(new URL(dir, import.meta.url)).filter((f) => f.endsWith(".js")).map((f) => new URL(`${dir}${f}`, import.meta.url));

test("the frame creates only Fluent elements it has been checked with", () => {
  const used = new Map();
  for (const f of [...files("../"), ...files("../components/"), ...files("../lib/"), html("index.html"), html("operator.html")]) {
    for (const [, a, b] of fs.readFileSync(f, "utf8").matchAll(TAG)) used.set(a ?? b, f.pathname.split("/ui/")[1]);
  }
  const unchecked = [...used].filter(([tag]) => !CHECKED.has(tag));
  assert.deepEqual(unchecked, [], "use a plain input, or check the element in a browser and add it here");
});

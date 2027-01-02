// The frame script parses as a module (a duplicate declaration stops the whole page).
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("frame.js is a valid module", () => {
  const f = join(mkdtempSync(join(tmpdir(), "frame-")), "frame.mjs");
  copyFileSync(new URL("../frame.js", import.meta.url), f);
  assert.doesNotThrow(() => execFileSync(process.execPath, ["--check", f], { stdio: "pipe" }));
});

test("what the frame calls on the page's <base-aspect-tree> is a method of the element", () => {
  const src = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  const body = src.slice(src.indexOf("class BaseAspectTree"), src.indexOf("customElements.define(\"base-aspect-tree\""));
  assert.ok(body.length > 0, "class BaseAspectTree found");
  const calls = [...src.matchAll(/pageTree\(\)\?\.(\w+)\(/g)].map((m) => m[1]);
  assert.ok(calls.length > 0);
  for (const name of calls) assert.match(body, new RegExp(`^\\s+${name}\\(`, "m"), `BaseAspectTree.${name}() exists`);
});

test("<base-aspect-tree switch=\"tabs\">: the list's changes go through tabSwitch, the tab through markTab", () => {
  const src = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  const body = src.slice(src.indexOf("class BaseAspectTree"), src.indexOf("customElements.define(\"base-aspect-tree\""));
  assert.match(body, /treeSwitch\(this\.getAttribute\("switch"\)\)/);
  assert.match(body, /tabSwitch\(ev, tablist, shownName\)/);
  assert.match(body, /markTab\(tablist, \[\.\.\.tablist\.querySelectorAll\("fluent-tab"\)\], tabId\(name\), document\.activeElement\)/);
  assert.match(body, /scrollIntoView\?\.\(\{ block: "nearest", inline: "nearest" \}\)/, "the focused tab in sight");
  assert.match(body, /role: "tabpanel"/);
  assert.match(body, /if \(ev\.altKey\) ev\.stopPropagation\(\); \}, true\)/, "Alt stays with the browser, in the capture phase");
});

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

test("<base-aspect-tree switch=\"tabs\">: a tab list whose panel is the tree; only a tab other than the aspect shown switches", () => {
  const src = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  const body = src.slice(src.indexOf("class BaseAspectTree"), src.indexOf("customElements.define(\"base-aspect-tree\""));
  assert.match(body, /treeSwitch\(this\.getAttribute\("switch"\)\) === "tabs"/);
  assert.match(body, /role: "tabpanel"/);
  assert.match(body, /el\("fluent-tablist", \{ class: "at-tabs", "aria-label": T\("View"\) \}/);
  // the start of the tab list and the frame's own marking report a change too
  assert.match(body, /if \(ev\.target !== tablist \|\| !shownName\) return;/);
  assert.match(body, /if \(name && name !== shownName\) this\.nav\.switchTo\(name\)/);
  assert.match(body, /box\.setAttribute\("aria-labelledby", tabId\(name\)\)/);
  assert.match(body, /markTab\(tablist, \[\.\.\.tablist\.querySelectorAll\("fluent-tab"\)\], tabId\(name\), document\.activeElement\)/);
});

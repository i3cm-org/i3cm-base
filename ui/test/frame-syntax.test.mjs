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
  assert.match(body, /markTab\(tablist, \[\.\.\.tablist\.querySelectorAll\("fluent-tab"\)\], tabId\(shownName\), document\.activeElement\)/);
  assert.match(body, /if \(!this\.nav\) this\.build\(\); else this\.#renew\?\.\(\);/, "connected again: a new tab list");
  // a new list starts on the aspect shown; a retired list switches nothing; the tab stop after the start
  assert.match(body, /retired\.add\(old\);\s+queueMicrotask\(\(\) => \{\s+if \(tablist !== old\) return;/, "the old list retired before it starts again; one new list");
  assert.match(body, /tablist = makeTabs\(shownName\);\s+old\.replaceWith\(tablist\);\s+queueMicrotask\(\(\) => \{\s+remark\(\);/);
  assert.match(body, /l === tablist && !retired\.has\(l\) \? tabSwitch\(ev, l, shownName\) : null/);
  assert.ok(body.indexOf("let shownName = null;") < body.indexOf("makeTabs(null)"), "shownName exists before the first list starts");
  assert.match(body, /role: "tabpanel"/);
  assert.match(body, /if \(ev\.altKey\) ev\.stopPropagation\(\); \}, true\)/, "Alt stays with the browser, in the capture phase");
});

test("the tab list of <base-aspect-tree> wraps instead of scrolling sideways", () => {
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  const rule = html.match(/base-aspect-tree \.at-tabs \{([^}]*)\}/);
  assert.ok(rule, "a rule for .at-tabs");
  assert.match(rule[1], /flex-wrap: wrap/);
  assert.doesNotMatch(rule[1], /overflow/);
});

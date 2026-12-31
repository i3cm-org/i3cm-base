// The frame's texts for its building blocks: without a `t` of their own they speak the person's
// language where the frame registered its translation, and English elsewhere.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { installDom } from "../lib/testing.js";
import { frameTexts, setFrameTexts, fill, plural } from "../lib/frame-texts.js";
import { BLOCKS_DE, SEARCH_DE } from "../lib/texts-de.js";

const DE = { ...SEARCH_DE, ...BLOCKS_DE };
const german = (en) => DE[en] || en;

test("frameTexts is the identity until the frame registers its translation", () => {
  assert.equal(frameTexts("No errors"), "No errors");
  setFrameTexts(german);
  assert.equal(frameTexts("No errors"), "Keine Fehler");
  assert.equal(frameTexts("not a known text"), "not a known text");
  setFrameTexts(null);
  assert.equal(frameTexts("No errors"), "No errors");
  setFrameTexts("not a function");
  assert.equal(frameTexts("No errors"), "No errors");
});

test("plural takes the key for one or the key with {n}; fill keeps unknown placeholders", () => {
  assert.equal(plural(1, "1 error", "{n} errors"), "1 error");
  assert.equal(plural(3, "1 error", "{n} errors"), "3 errors");
  assert.equal(plural(0, "1 warning", "{n} warnings", german), "0 Warnungen");
  assert.equal(plural(1, "1 warning", "{n} warnings", german), "1 Warnung");
  assert.equal(fill("{a} and {b}", { a: 1 }), "1 and {b}");
});

// ---- the components ----
installDom();
globalThis.document.addEventListener = () => {};
globalThis.window ??= { addEventListener: () => {} };
HTMLElement.prototype.focus ??= function () {};
const { BaseIssueList } = await import("../components/issue-list.js");
const { BaseDiagram } = await import("../components/diagram.js");
await import("../components/search-slot.js");
const { BaseSourceWorkbench } = await import("../components/source-workbench.js");

const issues = [
  { severity: "error", source: "tsc", errorId: "e1", description: "a", file: "types/a.ts", line: 1 },
  { severity: "error", source: "tsc", errorId: "e2", description: "b", file: "types/a.ts", line: 2 },
  { severity: "warning", source: "lint", errorId: "w1", description: "c" },
];

test("<base-issue-list> without t: English outside the frame, the frame's German inside", () => {
  setFrameTexts(null);
  const en = document.connect(document.createElement("base-issue-list"));
  en.issues = issues;
  assert.match(en.textContent, /^2 errors1 warning/);
  en.issues = [];
  assert.match(en.textContent, /^No errorsNothing to report\.$/);
  setFrameTexts(german);
  const de = document.connect(document.createElement("base-issue-list"));
  de.issues = issues;
  assert.match(de.textContent, /^2 Fehler1 Warnung/);
  assert.equal(de.querySelector("ul").getAttribute("aria-label"), "Probleme");
  assert.equal(de.querySelector(".il-sev").getAttribute("aria-label"), "Fehler");
  de.issues = [];
  assert.equal(de.textContent, "Keine FehlerNichts zu melden.");
  setFrameTexts(null);
});

test("<base-issue-list>: a t set by the module overrides and re-renders", () => {
  setFrameTexts(german);
  const l = document.connect(document.createElement("base-issue-list"));
  l.issues = [issues[0]];
  assert.match(l.textContent, /^1 Fehler/);
  l.t = (s) => ({ "1 error": "un error", "Issues": "Problemas" })[s] ?? s;
  assert.match(l.textContent, /^un error/);
  assert.equal(l.querySelector("ul").getAttribute("aria-label"), "Problemas");
  l.t = null;
  assert.match(l.textContent, /^1 Fehler/, "without t again the frame's texts");
  setFrameTexts(null);
});

test("<base-diagram> without t: empty text, accessible name and menu in the frame's language", () => {
  setFrameTexts(german);
  const d = document.connect(document.createElement("base-diagram"));
  d.catalog = { types: [], references: [] };
  assert.equal(d.canvas.getAttribute("aria-label"), "Typdiagramm");
  assert.equal(d.canvas.textContent, "Keine Typen angezeigt.");
  d.getBoundingClientRect = () => ({ left: 0, top: 0 });
  d.menu.style = {};
  d.openMenu("x:A", 0, 0);
  assert.deepEqual(d.menu.children.map((b) => b.textContent),
    ["Referenzierte Typen zeigen", "Referenzierende Typen zeigen", "Ausblenden", "Öffnen"]);
  d.pick();
  assert.equal(d.hint.textContent, "Klicke den Zieltyp im Diagramm an (Escape bricht ab).");
  d.t = (s) => s;
  assert.equal(d.canvas.getAttribute("aria-label"), "Type diagram");
  assert.equal(d.canvas.textContent, "No types shown.");
  setFrameTexts(null);
  const en = document.connect(document.createElement("base-diagram"));
  en.catalog = null;
  assert.equal(en.canvas.textContent, "No types shown.");
});

test("<base-search-slot> without t uses the frame's texts, English outside the frame", () => {
  setFrameTexts(null);
  const en = document.connect(document.createElement("base-search-slot"));
  assert.equal(en.input.getAttribute("placeholder"), "Search…");
  setFrameTexts(german);
  const de = document.connect(document.createElement("base-search-slot"));
  assert.equal(de.input.getAttribute("placeholder"), "Suchen…");
  assert.equal(de.querySelector("label").textContent, "Suchen");
  setFrameTexts(null);
});

test("<base-source-workbench> without t speaks the frame's language and hands t on", () => {
  setFrameTexts(german);
  const wb = document.connect(document.createElement("base-source-workbench"));
  assert.ok(wb instanceof BaseSourceWorkbench);
  assert.match(wb.textContent, /Neues Modul/);
  assert.match(wb.textContent, /Referenz setzen/);
  const own = (s) => `[${s}]`;
  wb.t = own;
  assert.equal(wb.diagram.t, own);
  assert.equal(wb.issues.t, own);
  assert.equal(wb.editor.t, own);
  assert.ok(wb.diagram instanceof BaseDiagram && wb.issues instanceof BaseIssueList);
  setFrameTexts(null);
});

test("every text of these building blocks has a German entry in the frame", () => {
  const files = ["diagram", "issue-list", "code-editor", "source-workbench"];
  const src = files.map((f) => readFileSync(new URL(`../components/${f}.js`, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  const str = /"((?:[^"\\]|\\.)+)"/g;
  for (const [, args] of src.matchAll(/(?:\bT|#t)\(([^()]*)\)/g)) for (const [, k] of args.matchAll(str)) keys.add(k);
  for (const [, args] of src.matchAll(/\bplural\(([^()]*)\)/g)) for (const [, k] of args.matchAll(str)) keys.add(k);
  for (const [, k] of src.matchAll(/getAttribute\("label"\) \|\| "([^"]+)"\)/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\bbutton\("([^"]+)"/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\[\["?([A-Z]\w+)", "/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\["([A-Z]\w+)", "\w+", "\w+"\]/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\blabel: "([^"]+)"/g)) keys.add(k);
  for (const k of ["error", "warning", "info"]) keys.add(k);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.ok(keys.size >= 40, `found ${keys.size} texts`);
  const missing = [...keys].filter((k) => !de.includes(`"${k}": "`));
  assert.deepEqual(missing, []);
});

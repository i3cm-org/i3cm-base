// The conflict page shows the kernel's reason sentence and falls back to its own words.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
const page = frame.slice(frame.indexOf("async function showSaveConflicts"));
const next = page.indexOf("\nasync function ", 1);
const body = next > 0 ? page.slice(0, next) : page;
const fn = (name, args) => {
  const m = new RegExp(`const ${name} = \\((?:c|c, reason)\\) => \\((.*)\\);`).exec(body);
  assert.ok(m, `${name}() is defined on the conflict page`);
  return m[1];
};
const SAVE_REASONS = { frozen: "the document was frozen", hook: "a module refused the content" };
const T = (s) => `T:${s}`;

test("the reason comes from reasonText when the kernel sends one", () => {
  const why = new Function("SAVE_REASONS", "T", `return (c) => (${fn("why")});`)(SAVE_REASONS, T);
  assert.equal(why({ reason: "frozen", reasonText: "Das Dokument ist eingefroren" }), "Das Dokument ist eingefroren");
  assert.equal(why({ reason: "frozen", reasonText: " Padded " }), "Padded");
  for (const reasonText of [null, undefined, "  ", 5, {}]) assert.equal(why({ reason: "frozen", reasonText }), "T:the document was frozen");
  assert.equal(why({ reason: "new_one" }), "T:new_one");
});

test("the bracketed detail is left out when it only repeats the reason", () => {
  const mk = (uiLang) => new Function("uiLang", `return (c, reason) => (${fn("more")});`)(uiLang);
  const en = mk("en"), de = mk("de");
  assert.equal(en({ reason: "frozen", text: "the document is frozen" }, "The document is frozen"), "");
  assert.equal(en({ reason: "frozen", text: "the object is frozen; the office may only view it" }, "The document is frozen"), " (the object is frozen; the office may only view it)");
  assert.equal(de({ reason: "frozen", text: "the object is frozen" }, "Das Dokument ist eingefroren"), "");
  assert.equal(de({ reason: "hook", text: "no new content" }, "Ein Modul hat das Speichern abgelehnt"), " (no new content)");
  assert.equal(en({ reason: "hook" }, "x"), "");
});

test("list and single view read the reason only through why()", () => {
  assert.ok((body.match(/why\(c\)/g) ?? []).length >= 2);
  assert.ok(!body.replace(/const why = .*\n/, "").includes("SAVE_REASONS["), "no other place reads SAVE_REASONS directly");
});

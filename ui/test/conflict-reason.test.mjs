// The conflict page shows the kernel's reason sentence and falls back to its own words.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
const page = frame.slice(frame.indexOf("async function showSaveConflicts"));
const body = page.slice(0, page.indexOf("\nasync function ", 1) > 0 ? page.indexOf("\nasync function ", 1) : undefined);

test("the reason comes from reasonText when the kernel sends one", () => {
  const m = /const why = \(c\) => \((.*)\);/.exec(body);
  assert.ok(m, "why() is defined on the conflict page");
  const SAVE_REASONS = { frozen: "the document was frozen" };
  const T = (s) => `T:${s}`;
  const why = new Function("SAVE_REASONS", "T", `return (c) => (${m[1]});`)(SAVE_REASONS, T);
  assert.equal(why({ reason: "frozen", reasonText: "Das Dokument wurde eingefroren." }), "Das Dokument wurde eingefroren.");
  assert.equal(why({ reason: "frozen", reasonText: null }), "T:the document was frozen");
  assert.equal(why({ reason: "frozen" }), "T:the document was frozen");
  assert.equal(why({ reason: "frozen", reasonText: "  " }), "T:the document was frozen");
  assert.equal(why({ reason: "new_one" }), "T:new_one");
});

test("list and single view both use why()", () => {
  assert.equal(body.match(/why\(c\)/g)?.length, 2);
  assert.ok(!/T\(SAVE_REASONS\[c\.reason\][^)]*\)\)/.test(body.replace(/const why = .*\n/, "")), "no other place reads SAVE_REASONS directly");
});

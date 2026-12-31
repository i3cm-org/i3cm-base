import { test } from "node:test";
import assert from "node:assert/strict";
import { offersEdit, offersDelete, deleteSummary, deleteLines } from "../lib/deleting.js";

const ID = "6223b40d-800c-42c8-9f05-e42eae097b28";
const PART = "7a1f0c2e-0000-4000-8000-000000000001";

test("the button is hidden only when the server says no", () => {
  assert.equal(offersDelete({ _may: { delete: true } }), true);
  assert.equal(offersDelete({ _may: { delete: false } }), false);
  assert.equal(offersDelete({ _may: { write: false } }), true, "a missing value is unknown");
  assert.equal(offersDelete({}), true, "kernels before 0.13 send no _may");
  assert.equal(offersDelete(null), true, "an object that could not be read: the order decides");
  assert.equal(offersDelete({ deleted: true, _may: { delete: true } }), false);
});

test("a dry run: parts, links, hidden changes; the object itself is not counted", () => {
  const s = deleteSummary({ dry_run: true, _written: { deleted: [ID.toUpperCase(), PART], unlinked: ["l1", "l2"], hidden: 3 } }, ID);
  assert.deepEqual(s, { dry: true, parts: 1, links: 2, hidden: 3, truncated: false });
  assert.deepEqual(deleteLines(s), ["1 part is deleted with it.", "2 references end.", "3 further changes concern objects you cannot read."]);
});

test("an answer without _written, or one that was no dry run", () => {
  assert.deepEqual(deleteSummary({ dry_run: true }, ID), { dry: true, parts: null, links: null, hidden: null, truncated: false });
  assert.equal(deleteSummary({ dry_run: false, _written: { deleted: [ID] } }, ID).dry, false);
  assert.equal(deleteSummary(null, ID).dry, false, "a server that ignored dry_run may have deleted it");
  assert.deepEqual(deleteLines(deleteSummary({ dry_run: true }, ID)), []);
});

test("lines are translated and say when the lists stopped", () => {
  const de = { "{n} parts are deleted with it.": "{n} Teile werden mitgelöscht.", "The server lists only the first of them.": "Der Server nennt nur die ersten davon." };
  const lines = deleteLines({ parts: 4, links: 0, hidden: 0, truncated: true }, (x) => de[x] ?? x);
  assert.deepEqual(lines, ["4 Teile werden mitgelöscht.", "Der Server nennt nur die ersten davon."]);
});

test("singular and plural lines, truncated with the others", () => {
  assert.deepEqual(deleteLines({ parts: 2, links: 1, hidden: 0, truncated: true }),
    ["2 parts are deleted with it.", "1 reference ends.", "The server lists only the first of them."]);
});

test("malformed answers: no counts, dry only for a literal true", () => {
  for (const w of [{ deleted: "x" }, { deleted: [1] }, { hidden: 1.5 }, []]) {
    const s = deleteSummary({ dry_run: true, _written: w }, ID);
    assert.equal(s.dry, true);
    assert.equal(s.parts, null, JSON.stringify(w));
  }
  assert.equal(deleteSummary({ dry_run: "true" }, ID).dry, false);
  assert.equal(deleteSummary("ok", ID).dry, false);
  assert.equal(deleteSummary([1], ID).parts, null);
  assert.equal(deleteSummary({ dry_run: true, _written: { deleted: [PART] } }, undefined).parts, 1);
});

test("offersDelete: odd values are unknown", () => {
  assert.equal(offersDelete("x"), true);
  assert.equal(offersDelete(3), true);
  assert.equal(offersDelete({ _may: { delete: null } }), true);
});

test("folders: the count from a dry run or a refusal, the line with its singular, none at 0", async () => {
  const { folderCount, folderLine } = await import("../lib/deleting.js");
  const s = deleteSummary({ dry_run: true, params: { folders: 3 }, _written: { deleted: [ID], unlinked: [], hidden: 0 } }, ID);
  assert.equal(s.folders, 3);
  assert.deepEqual(deleteLines(s), ["Lies in 3 folders. Frozen folders keep it as a deleted entry."]);
  assert.deepEqual(deleteLines(deleteSummary({ dry_run: true, params: { folders: 1 } }, ID)), ["Lies in 1 folder. Frozen folders keep it as a deleted entry."]);
  assert.deepEqual(deleteLines(deleteSummary({ dry_run: true, params: { folders: 0 } }, ID)), []);
  assert.equal("folders" in deleteSummary({ dry_run: true }, ID), false, "a server without folders: no key, no line");
  assert.equal(folderCount({ params: { folders: 2 } }), 2, "object.referenced carries it in params");
  assert.equal(folderCount({ params: {} }), null);
  assert.equal(folderCount({ params: { folders: -1 } }), null);
  assert.equal(folderCount({ folders: 2 }), null, "only params.folders, as the kernel sends it");
  assert.equal(folderCount(null), null);
  assert.equal(folderLine(0), null);
  const de = { "Lies in {n} folders. Frozen folders keep it as a deleted entry.": "Liegt in {n} Mappen. Aus eingefrorenen Mappen verschwindet es nicht, dort bleibt es als gelöschter Eintrag." };
  assert.equal(folderLine(4, (x) => de[x] ?? x), "Liegt in 4 Mappen. Aus eingefrorenen Mappen verschwindet es nicht, dort bleibt es als gelöschter Eintrag.");
});

test("offersEdit: hidden only when write is false and no type part may be written", () => {
  assert.equal(offersEdit({ _may: { write: false, writeTypes: { "base:Room": false, "tasks:Task": true } } }), true, "an own part may still be written");
  assert.equal(offersEdit({ _may: { write: false, writeTypes: { "base:Room": false, "tasks:Task": false } } }), false, "no part: hidden");
  assert.equal(offersEdit({ _may: { write: false, writeTypes: {} } }), false, "no part named: hidden");
  assert.equal(offersEdit({ _may: { write: false } }), true, "no writeTypes: unknown, offered");
  assert.equal(offersEdit({ _may: { write: true, writeTypes: { "base:Room": false } } }), true);
  assert.equal(offersEdit({}), true, "no _may: offered");
  assert.equal(offersEdit(null), true, "an object that could not be read: the order decides");
  assert.equal(offersEdit({ _may: { write: false, writeTypes: ["x"] } }), true, "an odd value is unknown");
});

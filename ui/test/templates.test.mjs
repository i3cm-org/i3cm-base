import { test } from "node:test";
import assert from "node:assert/strict";
import { shownValues, moduleText, confirmText, hasDetails } from "../lib/templates.js";
import { translator } from "../lib/i3cm-ui.js";

const t = translator({ en: "pz-confirm-delete = Delete this sign-in?\npz-status = Status", de: "pz-confirm-delete = Diese Anmeldung löschen?" }, "de-DE");

test("enum values are shown with their display texts", () => {
  assert.deepEqual(shownValues({ key: "status", values: ["anmeldung"], display: ["Anmeldung"] }), ["Anmeldung"]);
  assert.deepEqual(shownValues({ key: "tags", values: ["a", "b"], display: ["A", "B"] }), ["A", "B"]);
});

test("values without display texts are shown as they are", () => {
  assert.deepEqual(shownValues({ key: "subject", values: ["Call"] }), ["Call"]);
  assert.deepEqual(shownValues({ key: "subject", values: ["Call"], display: [] }), ["Call"]);
  assert.deepEqual(shownValues({ key: "n", values: [] }), []);
  assert.equal(shownValues(undefined), undefined);
});

test("display texts that do not match the values are not used", () => {
  assert.deepEqual(shownValues({ key: "status", values: ["a", "b"], display: ["A"] }), ["a", "b"]);
  assert.deepEqual(shownValues({ key: "status", values: "a", display: ["A"] }), "a");
});

test("module texts by key, in the user's language with fallback", () => {
  assert.equal(moduleText("pz-confirm-delete", t), "Diese Anmeldung löschen?");
  assert.equal(moduleText("pz-status", t), "Status");
  assert.equal(moduleText("pz-unknown", t), null);
  assert.equal(moduleText("", t), null);
  assert.equal(moduleText("pz-status", null), null);
});

test("the question of an action", () => {
  assert.equal(confirmText("pz-confirm-delete", "Delete?", t), "Diese Anmeldung löschen?");
  assert.equal(confirmText("pz-unknown", "Delete?", t), "Delete?");
  // a confirmation asked for is not skipped when its text is missing
  assert.equal(confirmText("pz-unknown", null, t), "pz-unknown");
  assert.equal(confirmText(null, "Delete?", t), "Delete?");
  assert.equal(confirmText(null, "", t), null);
  assert.equal(confirmText(null, null, t), null);
});

test("folders of an object have no details", () => {
  assert.equal(hasDetails("f:0b3c5d0e-0000-4000-8000-000000000001:signIns"), false);
  assert.equal(hasDetails("o:0b3c5d0e-0000-4000-8000-000000000001"), true);
  assert.equal(hasDetails("g:open"), true);
  assert.equal(hasDetails(""), true);
  assert.equal(hasDetails(undefined), true);
});

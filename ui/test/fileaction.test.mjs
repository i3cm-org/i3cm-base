// File actions of module code: they name their module (offered only while it is active in the
// tenant) and the key of their button text.
import { test } from "node:test";
import assert from "node:assert/strict";
import { registerFileAction, fileActions } from "../lib/i3cm-ui.js";

test("a file action may name its module and text key", () => {
  const n = fileActions.length;
  registerFileAction({ module: "office", labelKey: "office-open-edit", label: "Open in office", applies: () => true, run: () => {} });
  assert.equal(fileActions.length, n + 1);
  assert.equal(fileActions.at(-1).module, "office");
});

test("module and text key must be strings", () => {
  assert.throws(() => registerFileAction({ module: 1, label: "x", applies: () => true, run: () => {} }), TypeError);
  assert.throws(() => registerFileAction({ labelKey: {}, label: "x", applies: () => true, run: () => {} }), TypeError);
});

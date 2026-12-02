// The stable object address of the frame, open(id), and translated titles of tool pages.
import { test } from "node:test";
import assert from "node:assert/strict";
import { installDom } from "../lib/testing.js";

installDom();
const { objectHref, open, toolPageTitle, translator } = await import("../lib/i3cm-ui.js");

const id = "0E5A3C1B-2D4F-4A6B-8C9D-1E2F3A4B5C6D";

test("objectHref is the view _id with the object node, lower case", () => {
  assert.equal(objectHref(id), "#a=_id&n=o:0e5a3c1b-2d4f-4a6b-8c9d-1e2f3a4b5c6d");
});

test("objectHref refuses what is not an object id", () => {
  for (const bad of ["", "x", "o:" + id, id + "&a=evil", null]) assert.throws(() => objectHref(bad), TypeError);
});

test("open sets the address of the frame", () => {
  const loc = { hash: "" };
  assert.equal(open(id, loc), objectHref(id));
  assert.equal(loc.hash, objectHref(id));
});

test("a tool page title comes from the module's texts when the template names a key", () => {
  const t = translator({ en: "page-title = Studio\n", de: "page-title = Werkstatt\n" }, "de-DE");
  assert.equal(toolPageTitle({ dataset: { page: "studio", title: "Studio", titleKey: "page-title" } }, t), "Werkstatt");
  // a key the texts lack falls back to data-title, then to the page's name
  assert.equal(toolPageTitle({ dataset: { page: "studio", title: "Studio", titleKey: "nope" } }, t), "Studio");
  assert.equal(toolPageTitle({ dataset: { page: "studio" } }, t), "studio");
});

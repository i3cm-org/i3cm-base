// <base-folder> under node --test: the gate of the feature `folders`, what it reads and shows.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "../lib/testing.js";
import { serverFeatures, hasFeature } from "../lib/features.js";

installDom();
globalThis.document.addEventListener ??= () => {};
globalThis.document.removeEventListener ??= () => {};
HTMLElement.prototype.focus ??= function () {};
const { BaseFolder } = await import("../components/folder.js");

const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";
const C = "33333333-3333-4333-8333-333333333333";
const D = "44444444-4444-4444-8444-444444444444";
const until = async (cond) => { for (let i = 0; i < 50 && !cond(); i++) await settle(); };

test("serverFeatures reads GET /v1/version once per api; a failure is read again", async () => {
  const api = fakeApi({ "GET /v1/version": { body: { version: "x", features: ["folders", 3, "list-search"] } } });
  assert.deepEqual([...await serverFeatures(api)], ["folders", "list-search"]);
  assert.equal(await hasFeature(api, "folders"), true);
  assert.equal(await hasFeature(api, "seats"), false);
  assert.equal(api.calls.length, 1);
  let n = 0;
  const flaky = fakeApi({ "GET /v1/version": () => (n++ ? { body: { features: ["folders"] } } : { status: 503, body: {} }) });
  assert.equal(await hasFeature(flaky, "folders"), false);
  assert.equal(await hasFeature(flaky, "folders"), true);
  assert.deepEqual([...await serverFeatures(null)], []);
});

test("without the feature: only the note, no request beyond the version", async () => {
  const api = fakeApi({ "GET /v1/version": { body: { features: ["list-search"] } } });
  const f = document.createElement("base-folder");
  assert.ok(f instanceof BaseFolder);
  f.setAttribute("folder", A);
  document.connect(f);
  f.api = api;
  await until(() => f.textContent.includes("Not available"));
  assert.equal(f.textContent, "Not available on this server");
  assert.deepEqual(api.calls.map((c) => c.path), ["/v1/version"]);
});

test("with the feature: the root's tree, the list with its hidden line and the actions", async () => {
  const api = fakeApi({
    "GET /v1/version": { body: { features: ["folders", "list-search"] } },
    [`GET /v1/folders/${A}`]: { body: { id: A, name: "Projektmappe", path: [], _may: { file: true, upload: false },
      compartments: [{ id: B, title: "Verträge", hasChildren: false }], children: [{ id: C, name: "Zeichnungen" }] } },
    [`GET /v1/folders/${A}/items`]: { body: { items: [{ id: D, title: "Angebot", types: [{ type: "dms:Document", displayName: "Dokument" }], _may: { delete: false } }], hidden: 2 } },
  });
  const f = document.createElement("base-folder");
  f.setAttribute("folder", A);
  f.setAttribute("detail", "none");
  document.connect(f);
  f.api = api;
  await until(() => f.textContent.includes("Angebot"));
  const text = f.textContent;
  for (const s of ["Projektmappe", "Verträge", "Zeichnungen", "Angebot", "Dokument", "2 more entries you cannot read"]) assert.ok(text.includes(s), s);
  assert.ok(text.indexOf("Verträge") < text.indexOf("Zeichnungen"), "compartments first");
  // the folder's actions: upload is left out by _may, the others are unknown or allowed
  assert.ok(text.includes("Add…"));
  assert.ok(!text.includes("Upload…"));
  assert.ok(text.includes("New subfolder"));
  assert.ok(!text.includes("Rename"), "the root is not renamed in the block");
  assert.equal(f.selected, A);
  assert.equal(f.dataset.detail, "none");
  assert.equal(f.owns(), false, "no history in node");
  const paths = api.calls.map((c) => c.path);
  assert.ok(paths.includes(`/v1/folders/${A}/items`));
});

test("an empty folder with hidden entries: no 'empty', the line without 'more'", async () => {
  const api = fakeApi({
    "GET /v1/version": { body: { features: ["folders", "list-search"] } },
    [`GET /v1/folders/${A}`]: { body: { id: A, name: "Leer", frozen: true, coincident: true, kind: "k" } },
    [`GET /v1/folders/${A}/items`]: { body: { items: [], hidden: 1 } },
  });
  const f = document.createElement("base-folder");
  f.setAttribute("folder", A);
  document.connect(f);
  f.api = api;
  await until(() => f.textContent.includes("you cannot read"));
  assert.ok(f.textContent.includes("1 entry you cannot read"));
  assert.ok(!f.textContent.includes("This folder is empty."));
  assert.ok(f.textContent.includes("Frozen"));
  assert.ok(f.textContent.includes("Room"));
  assert.ok(!f.textContent.includes("Seats"), "no link to seats without the feature seats");
  assert.ok(!f.textContent.includes("Add…"), "a frozen folder offers no actions");
});

test("a folder that is not available: the state, no actions", async () => {
  const api = fakeApi({ "GET /v1/version": { body: { features: ["folders"] } } });
  const f = document.createElement("base-folder");
  f.setAttribute("folder", A);
  document.connect(f);
  f.api = api;
  await until(() => f.textContent.includes("not available"));
  assert.ok(f.textContent.includes("This folder is not available to you."));
  assert.ok(!f.textContent.includes("Add…"));
});

test("without folder: the readable roots with the object they belong to", async () => {
  const api = fakeApi({
    "GET /v1/version": { body: { features: ["folders"] } },
    "GET /v1/folders": { body: [{ id: A, name: "Akte 1", of: { id: D, title: "Projekt X" } }, { id: B, name: "Frei" }], headers: { "I3cm-Next": "c2" } },
  });
  const f = document.createElement("base-folder");
  document.connect(f);
  f.api = api;
  await until(() => f.textContent.includes("Akte 1"));
  assert.ok(f.textContent.includes("Frei"));
  assert.ok(f.textContent.includes("Projekt X"), "the object it belongs to");
  assert.ok(f.textContent.includes("Load more"));
  assert.ok(f.textContent.includes("Select a folder."));
});

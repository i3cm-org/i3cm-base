// <base-folder> under node --test: the gate of the feature `folders`, what it reads and shows, the
// address and the history, the actions with their questions, keys and focus, uploading in the block.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fakeApi, installDom, settle } from "../lib/testing.js";
import { extendDom, fakeBrowser, fire } from "./browser-fake.mjs";
import { serverFeatures, hasFeature } from "../lib/features.js";
import { listSearch } from "../lib/search-slot.js";
import { leaveRefused } from "../lib/folders.js";

installDom();
extendDom();
let browser = fakeBrowser("");
const { BaseFolder } = await import("../components/folder.js");

const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";
const C = "33333333-3333-4333-8333-333333333333";
const D = "44444444-4444-4444-8444-444444444444";
const E = "55555555-5555-4555-8555-555555555555";
const X = "66666666-6666-4666-8666-666666666666";
const R = "77777777-7777-4777-8777-777777777777";
const until = async (cond) => { for (let i = 0; i < 100 && !cond(); i++) await settle(); };
const byKey = (root, key) => root.querySelectorAll(`[data-key="${key}"]`)[0] ?? null;
const buttons = (root) => root.querySelectorAll("fluent-button");
const button = (root, text) => buttons(root).find((b) => b.textContent === text && !b.hasAttribute("hidden")) ?? null;
const dialog = (root) => root.querySelectorAll(".bf-dialog")[0] ?? null;
const focused = () => globalThis.document.activeElement?.getAttribute?.("data-key") ?? null;
const VERSION = { "GET /v1/version": { body: { features: ["folders", "list-search"] } } };

/** A block on a page at `hash`, connected, with `api`. */
async function block(api, { folder = A, detail = "none", hash = "#p=m/x", ready = (f) => !!f.selected } = {}) {
  browser = fakeBrowser(hash);
  globalThis.document.activeElement = null;
  const f = document.createElement("base-folder");
  if (folder) f.setAttribute("folder", folder);
  f.setAttribute("detail", detail);
  document.connect(f);
  f.api = api;
  await until(() => ready(f));
  await until(() => !f.querySelectorAll("p").some((p) => p.textContent === "Loading…"));
  return f;
}

/** A folder answer of `GET /v1/folders/{id}` as the kernel gives it; `x` overrides. */
const folder = (id, name, x = {}) => ({
  id, name, title: name, displayName: name, types: ["base:Folder", "base:Structure"], coincident: false, room: null, kind: null,
  compartment: null, compartments: [], parent: null, path: [], of: null, accepts: [], frozen: false, hasChildren: false,
  operations: {}, ...x,
});
/** An entry of `GET /v1/folders/{id}/children` or `GET /v1/folders`. */
const sub = (id, name, x = {}) => ({ id, name, title: name, displayName: name, types: ["base:Folder", "base:Structure"], coincident: false, compartment: null, folder: true, of: null, hasChildren: false, ...x });
/** An entry of `GET /v1/folders/{id}/items`. */
const item = (id, title, x = {}) => ({ id, title, types: ["dms:Document"], folder: false, ...x });
const items = (list, hidden = 0, next = null, typeTitles = {}) => ({ body: { items: list, hidden, next, typeTitles } });
/** The kernel's refusal of a cursor that belongs to no list. */
const BAD = { status: 400, body: { error_id: "folder.bad_cursor", description: "the page marker does not belong to this list" } };

/** A root A with the compartment B and the subfolder C; A lists D and E. */
const tree = (extra = {}) => fakeApi({
  ...VERSION,
  [`GET /v1/folders/${A}`]: { body: folder(A, "Projektmappe", { hasChildren: true, compartments: [{ id: B, key: "contracts", title: "Verträge", name: "Contracts" }] }) },
  [`GET /v1/folders/${A}/children`]: { body: { children: [sub(B, "Contracts", { title: "Verträge", compartment: "contracts" }), sub(C, "Zeichnungen")], next: null } },
  [`GET /v1/folders/${B}`]: { body: folder(B, "Contracts", { title: "Verträge", parent: A, path: [{ id: A, title: "Projektmappe" }], compartment: "contracts" }) },
  [`GET /v1/folders/${C}`]: { body: folder(C, "Zeichnungen", { parent: A, path: [{ id: A, title: "Projektmappe" }] }) },
  [`GET /v1/folders/${A}/items`]: items([item(D, "Angebot"), item(E, "Brief")]),
  [`GET /v1/folders/${B}/items`]: items([]),
  [`GET /v1/folders/${C}/items`]: items([item(R, "Plan")]),
  ...extra,
});

test("serverFeatures reads GET /v1/version once per api; a failure rejects and is read again", async () => {
  const api = fakeApi({ "GET /v1/version": { body: { version: "x", features: ["folders", 3, "list-search"] } } });
  assert.deepEqual([...await serverFeatures(api)], ["folders", "list-search"]);
  assert.equal(await hasFeature(api, "folders"), true);
  assert.equal(await hasFeature(api, "seats"), false);
  // the search slot asks the same reader: still one request
  assert.equal(await listSearch(api), true);
  assert.equal(api.calls.length, 1);
  let n = 0;
  const flaky = fakeApi({ "GET /v1/version": () => (n++ ? { body: { features: ["folders"] } } : { status: 503, body: {} }) });
  await assert.rejects(serverFeatures(flaky), (e) => e.status === 503);
  assert.equal(await hasFeature(flaky, "folders"), true, "read again after the failure");
  assert.deepEqual([...await serverFeatures(null)], []);
});

test("without the feature: only the note, no request beyond the version", async () => {
  const api = fakeApi({ "GET /v1/version": { body: { features: ["list-search"] } } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Not available") });
  assert.ok(f instanceof BaseFolder);
  assert.equal(f.textContent, "Not available on this server");
  assert.deepEqual(api.calls.map((c) => c.path), ["/v1/version"]);
});

test("a version that cannot be read: the failure and Try again, not 'not available'", async () => {
  let n = 0;
  const api = tree({ "GET /v1/version": () => (n++ ? { body: { features: ["folders"] } } : { status: 503, body: { description: "busy" } }) });
  const f = await block(api, { ready: (x) => x.textContent.includes("Try again") });
  assert.ok(!f.textContent.includes("Not available"));
  fire(button(f, "Try again"), "click");
  await until(() => f.textContent.includes("Angebot"));
  assert.ok(f.textContent.includes("Angebot"));
});

test("with the feature: the root's tree, the list with its hidden line and the actions", async () => {
  const api = fakeApi({
    ...VERSION,
    [`GET /v1/folders/${A}`]: { body: folder(A, "Projektmappe", { hasChildren: true, compartments: [{ id: B, key: "contracts", title: "Verträge", name: "Contracts" }],
      _may: { file: true, unfile: true, upload: false, mkdir: true, rename: true, delete: true } }) },
    [`GET /v1/folders/${A}/children`]: { body: { children: [sub(C, "Zeichnungen"), sub(B, "Contracts", { title: "Verträge", compartment: "contracts" })], next: null } },
    [`GET /v1/folders/${A}/items`]: items([item(D, "Angebot", { _may: { unfile: true, delete: false } })], 2),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  const text = f.textContent;
  for (const s of ["Projektmappe", "Verträge", "Zeichnungen", "Angebot", "dms:Document", "2 more entries you cannot read"]) assert.ok(text.includes(s), s);
  assert.ok(text.indexOf("Verträge") < text.indexOf("Zeichnungen"), "compartments first");
  assert.ok(text.includes("Add…"));
  assert.ok(!text.includes("Upload…"), "upload left out by _may");
  assert.ok(text.includes("New subfolder"));
  assert.ok(!text.includes("Rename"), "the root is not renamed in the block");
  assert.equal(f.selected, A);
  assert.equal(f.dataset.detail, "none");
  assert.equal(f.owns(), true, "the entry it started on is its own");
});

test("an empty folder with hidden entries: no 'empty', the line without 'more'", async () => {
  const api = fakeApi({
    ...VERSION,
    [`GET /v1/folders/${A}`]: { body: folder(A, "Leer", { frozen: true, coincident: true, room: A, kind: "k" }) },
    [`GET /v1/folders/${A}/items`]: items([], 1),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("you cannot read") });
  assert.ok(f.textContent.includes("1 entry you cannot read"));
  assert.ok(!f.textContent.includes("This folder is empty."));
  assert.ok(f.textContent.includes("Frozen"));
  assert.ok(f.textContent.includes("Room"));
  assert.ok(!f.textContent.includes("Seats"), "no link to seats without the feature seats");
  assert.ok(!f.textContent.includes("Add…"), "a frozen folder offers no actions");
});

test("a folder that is not available: the state, no actions", async () => {
  const f = await block(fakeApi(VERSION), { ready: (x) => x.textContent.includes("not available") });
  assert.ok(f.textContent.includes("This folder is not available to you."));
  assert.ok(!f.textContent.includes("Add…"));
});

test("without folder: the readable roots, paged by the cursor of the body", async () => {
  const api = fakeApi({
    "GET /v1/version": { body: { features: ["folders"] } },
    "GET /v1/folders": { body: { folders: [sub(A, "Akte 1", { of: { id: D, title: "Kunde Meier" } }), sub(B, "Frei"), sub(E, "Fremd", { of: { id: X } })], next: B } },
    [`GET /v1/folders?cursor=${B}`]: { body: { folders: [sub(C, "Später")], next: null } },
  });
  const f = await block(api, { folder: null, ready: (x) => x.textContent.includes("Akte 1") });
  assert.ok(f.textContent.includes("Frei"));
  assert.ok(f.textContent.includes("Akte 1 · Kunde Meier"), "the title of the object it belongs to");
  assert.ok(!f.textContent.includes(D) && !f.textContent.includes(X), "never its id, also not without a title");
  assert.ok(!f.textContent.includes("Fremd ·"), "without a title nothing is added");
  assert.ok(f.textContent.includes("Load more"));
  fire(byKey(f, "roots-more"), "click");
  await until(() => f.textContent.includes("Später"));
  assert.ok(!f.textContent.includes("Load more"), "the last page");
  assert.ok(f.textContent.includes("Select a folder."));
});

// ---- the address and the history -----------------------------------------------------------------

test("choosing a folder writes fo as a new entry; Back and Forward select by the address", async () => {
  const api = tree();
  const f = await block(api, { hash: "#p=m/x&q=a" });
  fire(byKey(f, `t:${C}`), "click");
  await until(() => f.textContent.includes("Plan"));
  assert.equal(globalThis.location.hash, `#p=m/x&q=a&fo=${C}`, "only fo is added, q stays");
  assert.equal(browser.entries.length, 2);
  assert.equal(f.owns(), true);
  browser.go(-1);
  await until(() => f.selected === A && f.textContent.includes("Angebot"));
  assert.equal(f.selected, A);
  assert.equal(browser.entries.length, 2, "selecting the folder of the address writes nothing");
  browser.go(1);
  await until(() => f.selected === C && f.textContent.includes("Plan"));
  assert.equal(f.selected, C);
});

test("Back to another page's entry is not the block's (its page key differs)", async () => {
  const one = await block(tree(), { hash: "#p=m/one" });
  fire(byKey(one, `t:${C}`), "click");
  await until(() => one.selected === C);
  // the frame shows another page with its own block
  one.isConnected = false; one.disconnectedCallback();
  globalThis.history.pushState(null, "", "#p=m/two");
  const two = document.createElement("base-folder");
  two.setAttribute("folder", A);
  document.connect(two);
  two.api = tree();
  await until(() => two.selected === A && two.textContent.includes("Angebot"));
  assert.equal(two.owns(), true);
  browser.go(-1);
  await settle();
  assert.equal(globalThis.location.hash, `#p=m/one&fo=${C}`);
  assert.equal(two.owns(), false, "the entry of page one is not the block of page two's");
  assert.equal(two.selected, A, "and it does not select page one's folder");
  assert.equal(one.owns(), false, "a block out of the page owns nothing");
});

test("a folder of the address outside the root: the root, the address without fo (replaced)", async () => {
  const api = tree({ [`GET /v1/folders/${X}`]: { body: folder(X, "Fremd", { parent: D, path: [{ id: D, title: "Andere" }] }) } });
  const f = await block(api, { hash: `#p=m/x&fo=${X}`, ready: (x) => x.selected === A });
  assert.equal(f.selected, A);
  assert.equal(globalThis.location.hash, "#p=m/x");
  assert.equal(browser.entries.length, 1);
});

test("a deep link: the block takes the way from path and opens the tree down to it", async () => {
  const api = tree({
    [`GET /v1/folders/${C}`]: { body: folder(C, "Zeichnungen", { parent: A, path: [{ id: A, title: "Projektmappe" }], hasChildren: true }) },
    [`GET /v1/folders/${C}/children`]: { body: { children: [sub(X, "Details")], next: null } },
    [`GET /v1/folders/${X}`]: { body: folder(X, "Details", { parent: C, path: [{ id: A, title: "Projektmappe" }, { id: C, title: "Zeichnungen" }] }) },
    [`GET /v1/folders/${X}/items`]: items([item(R, "Skizze")]),
  });
  const f = await block(api, { hash: `#p=m/x&fo=${X}`, ready: (x) => x.selected === X });
  await until(() => f.textContent.includes("Skizze"));
  assert.equal(f.selected, X);
  assert.equal(globalThis.location.hash, `#p=m/x&fo=${X}`, "under the root: the address stays");
  assert.ok(byKey(f, `t:${X}`), "the folder is shown in the tree");
  assert.equal(byKey(f, `t:${C}`).getAttribute("aria-expanded"), "true");
});

test("subfolders a page at a time: More subfolders… reads children with the cursor of the page before", async () => {
  const api = tree({
    [`GET /v1/folders/${A}/children`]: { body: { children: [sub(C, "Zeichnungen")], next: C } },
    [`GET /v1/folders/${A}/children?cursor=${C}`]: { body: { children: [sub(X, "Zusätze")], next: null } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("More subfolders…") });
  assert.ok(f.textContent.includes("Verträge"), "the compartment from the folder answer");
  fire(byKey(f, `more:${A}`), "click");
  await until(() => f.textContent.includes("Zusätze"));
  assert.ok(!f.textContent.includes("More subfolders…"), "the last page");
  assert.ok(api.calls.some((c) => c.path === `/v1/folders/${A}/children?cursor=${C}`));
});

test("a cursor the server does not know any more: the list anew from its start, as many pages as were shown", async () => {
  let first = 0;
  const api = tree({
    [`GET /v1/folders/${A}/items`]: () => (first++ ? items([item(X, "Neu")], 0, "n1") : items([item(D, "Angebot")], 0, "c1")),
    [`GET /v1/folders/${A}/items?cursor=c1`]: items([item(E, "Brief")], 0, "c2"),
    [`GET /v1/folders/${A}/items?cursor=c2`]: BAD,
    [`GET /v1/folders/${A}/items?cursor=n1`]: items([item(E, "Brief")], 0, "n2"),
    [`GET /v1/folders/${A}/items?cursor=n2`]: items([item(R, "Plan")], 0, "n3"),
    [`GET /v1/folders/${A}/items?cursor=n3`]: items([item(C, "Später")]),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, "list-more"), "click");
  await until(() => f.textContent.includes("Brief"));
  const before = api.calls.length;
  fire(byKey(f, "list-more"), "click");
  await until(() => f.textContent.includes("Plan"));
  assert.deepEqual(api.calls.slice(before).map((c) => c.path),
    [`/v1/folders/${A}/items?cursor=c2`, `/v1/folders/${A}/items`, `/v1/folders/${A}/items?cursor=n1`, `/v1/folders/${A}/items?cursor=n2`],
    "the refused cursor, then three pages from the start: the two shown and the one asked for");
  const keys = f.querySelectorAll("li").map((li) => li.getAttribute("data-key")).filter((k) => k?.startsWith("i:"));
  assert.deepEqual(keys, [`i:${X}`, `i:${E}`, `i:${R}`], "replaced in the server's order: the entry gone is gone");
  assert.ok(!f.textContent.includes("page marker"), "no failure shown");
  assert.equal(focused(), `i:${R}`, "the focus on the first entry of the page asked for");
  // the next click reads on from the new cursor: no dead click
  fire(byKey(f, "list-more"), "click");
  await until(() => f.textContent.includes("Später"));
  assert.ok(!byKey(f, "list-more"), "the last page");
});

test("a reading anew of several pages (a change elsewhere) with a cursor refused at page 2: the same count of pages", async () => {
  let n = 0;
  const api = tree({
    [`GET /v1/folders/${A}/items`]: () => [items([item(D, "Angebot")], 0, "c1"), items([item(D, "Angebot")], 0, "c9"), items([item(X, "Neu")], 0, "d1")][Math.min(n++, 2)],
    [`GET /v1/folders/${A}/items?cursor=c1`]: items([item(E, "Brief")], 0, "c2"),
    [`GET /v1/folders/${A}/items?cursor=c9`]: BAD,
    [`GET /v1/folders/${A}/items?cursor=d1`]: items([item(R, "Plan")], 0, "d2"),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, "list-more"), "click");
  await until(() => f.textContent.includes("Brief"));
  const before = api.calls.length;
  globalThis.document.dispatchEvent({ type: "i3cm-changed", target: {} });
  await new Promise((r) => setTimeout(r, 300));
  await until(() => f.textContent.includes("Plan"));
  assert.deepEqual(api.calls.slice(before).filter((c) => c.path.includes("/items")).map((c) => c.path),
    [`/v1/folders/${A}/items`, `/v1/folders/${A}/items?cursor=c9`, `/v1/folders/${A}/items`, `/v1/folders/${A}/items?cursor=d1`],
    "two pages, as before; the cursor after them is not read");
  assert.ok(!f.textContent.includes("Angebot") && !f.textContent.includes("Brief"), "what was shown is replaced");
  assert.ok(byKey(f, "list-more"), "more pages are still offered");
});

test("another folder chosen while the list is read anew: the late answer is dropped", async () => {
  let release, n = 0;
  const late = new Promise((r) => { release = r; });
  const api = tree({
    [`GET /v1/folders/${A}/items`]: async () => (n++ ? (await late, items([item(X, "Neu")])) : items([item(D, "Angebot")], 0, "c1")),
    [`GET /v1/folders/${A}/items?cursor=c1`]: BAD,
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, "list-more"), "click");
  await until(() => n === 2);
  fire(byKey(f, `t:${C}`), "click");
  await until(() => f.selected === C && f.textContent.includes("Plan"));
  release();
  await settle(); await settle();
  assert.ok(!f.textContent.includes("Neu"), "the answer for the folder before is not shown");
  assert.ok(f.textContent.includes("Plan"));
  assert.ok(!f.textContent.includes("page marker"));
});

test("the roots: a failure while reading anew after a refused cursor is shown with Try again", async () => {
  let n = 0;
  const roots = fakeApi({
    ...VERSION,
    "GET /v1/folders": () => (n++ ? { status: 503, body: { description: "busy now" } } : { body: { folders: [sub(A, "Akte 1")], next: "x.61" } }),
    "GET /v1/folders?cursor=x.61": BAD,
  });
  const g = await block(roots, { folder: null, ready: (x) => x.textContent.includes("Akte 1") });
  fire(byKey(g, "roots-more"), "click");
  await until(() => g.textContent.includes("busy now"));
  assert.ok(g.textContent.includes("Try again"));
});

test("a subfolder page with a cursor the server does not know: the subfolders anew from the first page", async () => {
  let n = 0;
  const api = tree({
    [`GET /v1/folders/${A}/children`]: () => (n++ ? { body: { children: [sub(B, "Contracts", { title: "Verträge", compartment: "contracts" }), sub(X, "Zusätze"), sub(C, "Zeichnungen")], next: null } }
      : { body: { children: [sub(B, "Contracts", { title: "Verträge", compartment: "contracts" }), sub(C, "Zeichnungen")], next: "c.1" } }),
    [`GET /v1/folders/${A}/children?cursor=c.1`]: BAD,
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("More subfolders…") });
  fire(byKey(f, `more:${A}`), "click");
  await until(() => f.textContent.includes("Zusätze"));
  const keys = f.querySelectorAll("li").map((li) => li.getAttribute("data-key")).filter((k) => k?.startsWith("t:"));
  assert.deepEqual(keys, [`t:${A}`, `t:${B}`, `t:${C}`, `t:${X}`], "the compartment first, then by title, each once");
  assert.ok(!f.textContent.includes("More subfolders…"));
  assert.equal(focused(), `t:${X}`, "the focus on the subfolder not shown before");
});

test("the folder picker: refused cursors read the roots and the subfolders anew; the focus stays in the picker", async () => {
  let r = 0, k = 0;
  const api = tree({
    "GET /v1/folders": () => (r++ ? { body: { folders: [sub(X, "Ablage", { hasChildren: true }), sub(R, "Neuer Ordner")], next: null } }
      : { body: { folders: [sub(X, "Ablage", { hasChildren: true }), sub(E, "Alt")], next: "r1" } }),
    "GET /v1/folders?cursor=r1": BAD,
    [`GET /v1/folders/${X}`]: { body: folder(X, "Ablage", { hasChildren: true }) },
    [`GET /v1/folders/${X}/children`]: () => (k++ < 1 ? { body: { children: [sub(C, "Eins")], next: "k1" } } : { body: { children: [sub(C, "Eins")], next: null } }),
    [`GET /v1/folders/${X}/children?cursor=k1`]: BAD,
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, "act:fileIn"), "click");
  await until(() => dialog(f)?.textContent.includes("Alt"));
  // the button's `hidden` is a property here, not an attribute
  const loadMore = buttons(dialog(f)).find((x) => x.textContent === "Load more");
  assert.equal(loadMore.hidden, false);
  fire(loadMore, "click");
  await until(() => dialog(f).textContent.includes("Neuer Ordner"));
  const roots = () => dialog(f).querySelectorAll("li").filter((li) => li.getAttribute("aria-level") === "1");
  assert.deepEqual(roots().map((li) => li._id), [X, R], "replaced: the root gone is gone");
  assert.equal(globalThis.document.activeElement?._id, R, "the focus on the root not shown before");
  // the subfolders of Ablage: a refused cursor, nothing new: the focus on the last subfolder
  const ablage = roots()[0];
  // the fake DOM does not reflect the attribute `hidden` into the property: the first click on the
  // expander only marks the group closed, the second opens it
  fire(ablage.children[0], "click");
  fire(ablage.children[0], "click");
  // the text of an element is taken when it is appended: look for the entries themselves
  const moreOf = () => dialog(f).querySelectorAll("li").find((li) => li.getAttribute("class") === "bf-more") ?? null;
  await until(() => moreOf());
  fire(moreOf(), "click");
  await until(() => !moreOf());
  const eins = dialog(f).querySelectorAll("li").filter((li) => li._id === C);
  assert.equal(eins.length, 1, "each subfolder once");
  assert.equal(globalThis.document.activeElement, eins[0], "nothing new: the last subfolder");
  assert.equal(eins[0].getAttribute("tabindex"), "0", "it is the tab stop");
  assert.ok(!dialog(f).querySelectorAll("div").some((d) => d.textContent.includes("page marker")));
});

test("a subfolder restart that finds no subfolders any more: the focus on the folder itself", async () => {
  let n = 0;
  const api = tree({
    [`GET /v1/folders/${A}`]: { body: folder(A, "Projektmappe", { hasChildren: true }) },
    [`GET /v1/folders/${A}/children`]: () => (n++ ? { body: { children: [], next: null } } : { body: { children: [sub(C, "Zeichnungen")], next: "c.1" } }),
    [`GET /v1/folders/${A}/children?cursor=c.1`]: BAD,
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("More subfolders…") });
  fire(byKey(f, `more:${A}`), "click");
  await until(() => !byKey(f, `more:${A}`));
  assert.ok(!byKey(f, `t:${C}`), "the subfolder gone is gone");
  assert.equal(focused(), `t:${A}`, "no entry More subfolders… to go back to: the folder itself");
});

test("the folder picker: More subfolders… clicked twice reads once; the tree keeps one tab stop", async () => {
  let release;
  const late = new Promise((r) => { release = r; });
  const api = tree({
    "GET /v1/folders": { body: { folders: [sub(X, "Ablage", { hasChildren: true })], next: null } },
    [`GET /v1/folders/${X}`]: { body: folder(X, "Ablage", { hasChildren: true }) },
    [`GET /v1/folders/${X}/children`]: { body: { children: [sub(C, "Eins")], next: "k1" } },
    [`GET /v1/folders/${X}/children?cursor=k1`]: async () => { await late; return { body: { children: [sub(E, "Zwei")], next: null } }; },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, "act:fileIn"), "click");
  await until(() => dialog(f)?.textContent.includes("Ablage"));
  const ablage = dialog(f).querySelectorAll("li").find((li) => li._id === X);
  // the fake DOM does not reflect the attribute `hidden` into the property: two clicks open the group
  fire(ablage.children[0], "click");
  fire(ablage.children[0], "click");
  const moreOf = () => dialog(f).querySelectorAll("li").find((li) => li.getAttribute("class") === "bf-more") ?? null;
  await until(() => moreOf());
  const more = moreOf();
  fire(more, "click");
  fire(more, "keydown", { key: "Enter" });
  release();
  await until(() => dialog(f).querySelectorAll("li").some((li) => li._id === E));
  await settle();
  assert.equal(api.calls.filter((c) => c.path === `/v1/folders/${X}/children?cursor=k1`).length, 1, "read once");
  assert.equal(dialog(f).querySelectorAll("li").filter((li) => li._id === E).length, 1, "each subfolder once");
  const stops = dialog(f).querySelectorAll("li").filter((li) => li.getAttribute("role") === "treeitem" && li.getAttribute("tabindex") === "0");
  assert.deepEqual(stops.map((li) => li._id), [E], "one tab stop, on the subfolder added");
  assert.equal(globalThis.document.activeElement?._id, E);
  fire(more, "click");
  await settle();
  assert.equal(api.calls.filter((c) => c.path === `/v1/folders/${X}/children?cursor=k1`).length, 1, "a replaced entry does nothing");
});

test("type titles: the list shows the title of an entry's type; folder: true marks a folder", async () => {
  const api = tree({
    [`GET /v1/folders/${A}/items`]: items([item(D, "Angebot"), item(E, "Ablage", { types: ["base:Folder", "base:Structure", "dms:Binder"], folder: true })], 0, null,
      { "dms:Document": "Dokument", "dms:Binder": "Aktenordner", "base:Folder": "Mappe", "base:Structure": "Struktur" }),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  assert.ok(byKey(f, `i:${D}`).textContent.includes("Dokument"));
  assert.ok(!f.textContent.includes("dms:Document"), "no type name where a title is given");
  assert.ok(byKey(f, `i:${E}`).textContent.includes("Aktenordner"), "the module's folder type, not base:Folder");
  assert.ok(byKey(f, `i:${E}`).textContent.includes("→"), "folder: true marks a folder");
  fire(byKey(f, `i:${D}`), "click");
  assert.deepEqual([f.context.type, f.context.typeTitle], ["dms:Document", "Dokument"]);
});

test("type titles in Add…: the selector and the candidates show the titles of the folder's typeTitles", async () => {
  const api = tree({
    [`GET /v1/folders/${A}`]: { body: folder(A, "Projektmappe", { accepts: ["dms:Document", "dms:Binder"], typeTitles: { "dms:Document": "Dokument", "dms:Binder": "Aktenordner" } }) },
    "GET /v1/types/dms%3ADocument/objects": { body: { items: [{ id: X, title: "Vertrag", types: ["dms:Document"] }] } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(button(f, "Add…"), "click");
  await until(() => dialog(f)?.textContent.includes("Vertrag"));
  const options = dialog(f).querySelectorAll("option");
  assert.deepEqual(options.map((o) => [o.getAttribute("value"), o.textContent]), [["dms:Document", "Dokument"], ["dms:Binder", "Aktenordner"]]);
  assert.ok(dialog(f).textContent.includes("Vertrag Dokument"), "a candidate's type by its title");
});

test("Add… after Undo: the result line says the new filing, not the old \"Filed again.\"", async () => {
  const filed = new Set([D, E]);
  const api = tree({
    [`GET /v1/folders/${A}`]: { body: folder(A, "Projektmappe", { accepts: ["dms:Document"], typeTitles: { "dms:Document": "Dokument" } }) },
    [`GET /v1/folders/${A}/items`]: () => items([item(D, "Angebot"), item(E, "Brief"), item(X, "Vertrag")].filter((x) => filed.has(x.id))),
    [`DELETE /v1/folders/${A}/items/${D}`]: () => { filed.delete(D); return { body: {} }; },
    [`POST /v1/folders/${A}/items`]: ({ body }) => { filed.add(body.object); return { body: {} }; },
    "GET /v1/types/dms%3ADocument/objects": { body: { items: [{ id: X, title: "Vertrag", types: ["dms:Document"] }] } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => !!button(f, "Undo"));
  fire(button(f, "Undo"), "click");
  await until(() => f.textContent.includes("Filed again."));
  fire(button(f, "Add…"), "click");
  await until(() => dialog(f)?.textContent.includes("Vertrag"));
  fire(dialog(f).querySelectorAll("li").find((li) => li.textContent.includes("Vertrag")), "click");
  await until(() => f.textContent.includes("Filed in Projektmappe."));
  assert.ok(!f.textContent.includes("Filed again."), "the old result line is gone");
});

test("File in…: filed in another folder, the result said and the focus back on the entry", async () => {
  const api = tree({
    "GET /v1/folders": { body: { folders: [sub(X, "Ablage")], next: null } },
    [`GET /v1/folders/${X}`]: { body: folder(X, "Ablage") },
    [`POST /v1/folders/${X}/items`]: { body: {} },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, "act:fileIn"), "click");
  await until(() => dialog(f)?.textContent.includes("Ablage"));
  const ablage = dialog(f).querySelectorAll("li").find((li) => li._id === X);
  fire(ablage, "keydown", { key: "Enter" });
  await until(() => f.textContent.includes("Filed in Ablage."));
  await settle();
  assert.ok(api.calls.some((c) => c.method === "POST" && c.path === `/v1/folders/${X}/items`));
  assert.equal(focused(), `i:${D}`, "the focus back on the entry, not on the page");
});

test("an own write ends the result line of the one before: Undo's \"Filed again.\" goes with the next write", async () => {
  const filed = new Set([D, E]);
  let hold = null;
  const api = tree({
    [`GET /v1/folders/${A}/items`]: () => (hold ? hold.then(() => items([item(D, "Angebot")])) : items([item(D, "Angebot"), item(E, "Brief")].filter((x) => filed.has(x.id)))),
    [`DELETE /v1/folders/${A}/items/${D}`]: () => { filed.delete(D); return { body: {} }; },
    [`POST /v1/folders/${A}/items`]: ({ body }) => { filed.add(body.object); return { body: {} }; },
    [`DELETE /v1/folders/${A}/items/${E}`]: () => { filed.delete(E); return { body: {} }; },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => !!button(f, "Undo"));
  fire(button(f, "Undo"), "click");
  await until(() => f.textContent.includes("Filed again."));
  // the list read after the next write waits: meanwhile the old result must be gone
  let open;
  hold = new Promise((r) => { open = r; });
  fire(byKey(f, `i:${E}`), "click");
  fire(byKey(f, `i:${E}`), "keydown", { key: "Delete" });
  await until(() => api.calls.some((c) => c.method === "DELETE" && c.path === `/v1/folders/${A}/items/${E}`));
  await settle(); await settle();
  assert.ok(!f.textContent.includes("Filed again."), "the result of the write before is gone at once");
  open();
  await until(() => f.textContent.includes("Removed from folder."));
});

test("a new subfolder: the id from created.folder of the order's answer gets the focus", async () => {
  const api = tree({
    [`POST /v1/folders/${A}/children`]: { body: { txn: 7, created: { folder: X.toUpperCase() } } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(button(f, "New subfolder"), "click");
  await until(() => dialog(f));
  const input = dialog(f).querySelectorAll("input")[0];
  input.value = "Neu";
  fire(button(dialog(f), "Create"), "click");
  await until(() => api.calls.some((c) => c.method === "POST"));
  await until(() => f.textContent.includes("Neu created."));
  const post = api.calls.find((c) => c.method === "POST");
  assert.deepEqual([post.path, post.body], [`/v1/folders/${A}/children`, { name: "Neu" }]);
});

test("two blocks on a page: fo is read by the block whose root is on its way, the other shows its root", async () => {
  browser = fakeBrowser(`#p=m/x&fo=${C}`);
  const api = tree({
    [`GET /v1/folders/${X}`]: { body: folder(X, "Zweite") },
    [`GET /v1/folders/${X}/items`]: items([]),
  });
  const page = document.createElement("div");
  const first = document.createElement("base-folder"), second = document.createElement("base-folder");
  first.setAttribute("folder", X); second.setAttribute("folder", A);
  page.append(first, second);
  document.connect(first); document.connect(second);
  first.api = api; second.api = api;
  await until(() => first.selected === X && second.selected === C);
  assert.equal(first.selected, X, "the first block shows its root");
  assert.equal(second.selected, C, "the block with the root on the way reads fo");
});

test("a folder filed by reference: under the root the block changes to it, outside it opens as an object", async () => {
  const api = tree({
    [`GET /v1/folders/${A}/items`]: items([item(C, "Zeichnungen", { types: ["base:Folder", "base:Structure"], folder: true }), item(R, "Fremdmappe", { types: ["dms:Binder", "base:Folder", "base:Structure"], folder: true })]),
    [`GET /v1/folders/${R}`]: { body: folder(R, "Fremdmappe", { types: ["dms:Binder", "base:Folder", "base:Structure"], parent: X, path: [{ id: X, title: "Anderswo" }] }) },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Fremdmappe") });
  fire(byKey(f, `i:${R}`), "keydown", { key: "Enter" });
  await until(() => globalThis.location.hash.includes("n=o:"));
  assert.equal(globalThis.location.hash, `#a=_id&n=o:${R}`, "a folder outside the root opens as an object");
  assert.equal(f.selected, A);
  browser = fakeBrowser("#p=m/x");
  const g = await block(api, { ready: (x) => x.textContent.includes("Fremdmappe") });
  fire(byKey(g, `i:${C}`), "dblclick");
  await until(() => g.selected === C && g.textContent.includes("Plan"));
  assert.equal(globalThis.location.hash, `#p=m/x&fo=${C}`);
});

test("leaving a page: nothing uploads, confirmed (cancelled) or declined (the address written again)", () => {
  const block = (uploading) => ({ uploading, cancelled: 0, stayed: [], cancelUploads() { this.cancelled++; this.uploading = false; }, stay(url) { this.stayed.push(url); } });
  let asked = 0;
  const idle = block(false);
  assert.equal(leaveRefused([idle], { ask: () => { asked++; return false; } }), false);
  assert.equal(asked, 0, "nothing uploads: no question");
  const busy = block(true), other = block(false);
  assert.equal(leaveRefused([other, busy], { ask: () => { asked++; return true; } }), false, "confirmed: the page may go");
  assert.equal(busy.cancelled, 1);
  assert.equal(other.cancelled, 0);
  const still = block(true);
  assert.equal(leaveRefused([still], { ask: () => false, url: "http://frame.test/#p=m/x&fo=1" }), true, "declined: the page stays");
  assert.equal(still.cancelled, 0);
  assert.deepEqual(still.stayed, ["http://frame.test/#p=m/x&fo=1"]);
  assert.equal(leaveRefused([block(true)], { ask: () => false }), true);
});

test("the frame asks before every way to another page", () => {
  const src = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  const body = (start) => src.slice(src.indexOf(start), src.indexOf("\n}\n", src.indexOf(start)));
  assert.match(body("async function openPage("), /if \(push && leaveRefused\(\)\)/);
  assert.match(body("async function select("), /if \(leaveRefused\(\)\) return;/);
  assert.match(src, /addEventListener\("query", \(ev\) => \{ if \(leaveRefused\(\)\) return; showSearch/, "the header search");
  assert.match(body('window.addEventListener("hashchange"'), /leaveRefused\(ev\.oldURL\)/);
  for (const m of ["owns", "cancelUploads", "stay"]) assert.equal(typeof BaseFolder.prototype[m], "function", m);
  assert.ok(Object.getOwnPropertyDescriptor(BaseFolder.prototype, "uploading")?.get, "uploading");
});

test("a block that stays after a declined Back writes the address again as its own entry", async () => {
  const f = await block(tree(), { hash: "#p=m/x" });
  fire(byKey(f, `t:${C}`), "click");
  await until(() => f.selected === C);
  const n = browser.entries.length;
  f.stay(`http://frame.test/#p=m/x&fo=${C}`);
  assert.equal(browser.entries.length, n + 1);
  assert.equal(globalThis.location.hash, `#p=m/x&fo=${C}`);
  assert.equal(f.owns(), true, "the entry is marked as the block's");
});

// ---- actions, keys and focus ---------------------------------------------------------------------

test("Delete removes at once with Undo beside the result; Ctrl+Z files again; the focus follows", async () => {
  const filed = new Set([D, E]);
  const api = tree({
    [`GET /v1/folders/${A}/items`]: () => items([item(D, "Angebot"), item(E, "Brief")].filter((x) => filed.has(x.id))),
    [`DELETE /v1/folders/${A}/items/${D}`]: () => { filed.delete(D); return { body: {} }; },
    [`POST /v1/folders/${A}/items`]: ({ body }) => { filed.add(body.object); return { body: {} }; },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  const seen = [];
  f.addEventListener("select", (ev) => seen.push(ev.detail?.id ?? null));
  fire(byKey(f, `i:${D}`), "click");
  assert.equal(f.context.id, D);
  // a key held down repeats: nothing happens on the repeats
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete", repeat: true });
  await settle();
  assert.equal(api.calls.filter((c) => c.method === "DELETE").length, 0);
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("Removed from folder."));
  assert.equal(api.calls.filter((c) => c.method === "DELETE").length, 1);
  assert.ok(button(f, "Undo"), "Undo beside the result");
  await settle();
  assert.equal(focused(), `i:${E}`, "the focus on the next entry");
  assert.equal(f.context.id, E, "the context follows the focus");
  fire(byKey(f, `i:${E}`), "keydown", { key: "z", ctrlKey: true, shiftKey: true });
  await settle();
  assert.equal(api.calls.filter((c) => c.method === "POST").length, 0, "Ctrl+Shift+Z is not undo");
  fire(byKey(f, `i:${E}`), "keydown", { key: "z", ctrlKey: true });
  await until(() => f.textContent.includes("Filed again."));
  await settle();
  assert.equal(focused(), `i:${D}`, "the focus on the entry filed again");
  assert.ok(!button(f, "Undo"));
  assert.deepEqual(seen, [D, E, D]);
});

test("Undo refused: the server's text where the result stood, the button gone", async () => {
  const api = tree({
    [`DELETE /v1/folders/${A}/items/${D}`]: { body: {} },
    [`POST /v1/folders/${A}/items`]: { status: 403, body: { error_id: "rights.denied", description: "not allowed" } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => !!button(f, "Undo"));
  fire(button(f, "Undo"), "click");
  await until(() => f.textContent.includes("not allowed"));
  assert.ok(!button(f, "Undo"));
});

/** A refusal `room.protected` naming the room R. */
const PROTECTED = { status: 403, body: { error_id: "room.protected", description: "The room is write-protected.", params: { room: R, art: "remove" } } };
const roomLinks = (f) => f.querySelectorAll("base-protected-by");

test("a refused action links the protecting room; the next own write that works takes the link away", async () => {
  const api = tree({ [`DELETE /v1/folders/${A}/items/${D}`]: PROTECTED, [`DELETE /v1/folders/${A}/items/${E}`]: { body: {} } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("The room is write-protected."));
  assert.equal(roomLinks(f).length, 1);
  assert.equal(roomLinks(f)[0].getAttribute("room"), R);
  fire(byKey(f, `i:${E}`), "click");
  fire(byKey(f, `i:${E}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("Removed from folder."));
  assert.equal(roomLinks(f).length, 0);
});

test("a refused action: choosing another folder takes the link away", async () => {
  const api = tree({ [`DELETE /v1/folders/${A}/items/${D}`]: PROTECTED });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => roomLinks(f).length === 1);
  fire(byKey(f, `t:${C}`), "click");
  await until(() => f.textContent.includes("Plan"));
  assert.equal(roomLinks(f).length, 0);
});

test("Undo refused by a protected room: the link beside the result line, gone with the next result", async () => {
  const api = tree({
    [`DELETE /v1/folders/${A}/items/${D}`]: { body: {} },
    [`DELETE /v1/folders/${A}/items/${E}`]: { body: {} },
    [`POST /v1/folders/${A}/items`]: { status: 403, body: { error_id: "room.protected", description: "The room is write-protected.", params: { room: R, art: "place" } } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => !!button(f, "Undo"));
  fire(button(f, "Undo"), "click");
  await until(() => roomLinks(f).length === 1);
  const link = roomLinks(f)[0];
  assert.notEqual(link.parentNode?.getAttribute?.("role"), "status", "not inside the live region");
  fire(byKey(f, `i:${E}`), "click");
  fire(byKey(f, `i:${E}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("Removed from folder."));
  assert.equal(roomLinks(f).length, 0);
});

test("an action does not run twice: a second click while it runs is ignored", async () => {
  let release;
  const api = tree({ [`DELETE /v1/folders/${A}/items/${D}`]: () => new Promise((r) => { release = () => r({ body: {} }); }) });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, "act:unfile"), "click");
  fire(byKey(f, "act:unfile"), "click");
  await settle();
  assert.equal(byKey(f, "act:unfile").hasAttribute("disabled"), true, "the buttons wait");
  release();
  await until(() => f.textContent.includes("Removed from folder."));
  assert.equal(api.calls.filter((c) => c.method === "DELETE").length, 1);
});

test("a refusal folder.item_unknown reads the list again and says the entry is gone", async () => {
  const api = tree({ [`DELETE /v1/folders/${A}/items/${D}`]: { status: 404, body: { error_id: "folder.item_unknown", description: "not filed here" } } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("The entry is gone."));
  assert.ok(f.textContent.includes("not filed here"));
  assert.ok(api.calls.filter((c) => c.path === `/v1/folders/${A}/items`).length >= 2, "read again");
});

test("a coincident folder asks before removing; Cancel sends nothing and the focus goes back to the entry", async () => {
  const api = tree({ [`GET /v1/folders/${A}`]: { body: folder(A, "Raum 1", { coincident: true, room: A, types: ["base:Folder", "base:Room", "base:Structure"] }) } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  byKey(f, `i:${D}`).focus();
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete" });
  await until(() => f.textContent.includes("Remove from Raum 1?"));
  assert.ok(f.textContent.includes("The sharing through this room ends."));
  fire(button(dialog(f), "Cancel"), "click");
  await settle();
  assert.ok(!f.textContent.includes("Remove from Raum 1?"));
  assert.equal(api.calls.filter((c) => c.method === "DELETE").length, 0);
  assert.equal(focused(), `i:${D}`);
});

test("Cancel of a question started from a button: the focus goes back to the button once it is enabled", async () => {
  const api = tree({ [`GET /v1/folders/${A}`]: { body: folder(A, "Raum 1", { coincident: true, room: A, types: ["base:Folder", "base:Room", "base:Structure"] }) } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  await settle();
  byKey(f, "act:unfile").focus();
  assert.equal(focused(), "act:unfile");
  fire(byKey(f, "act:unfile"), "click");
  await until(() => !!dialog(f));
  fire(button(dialog(f), "Cancel"), "click");
  await settle();
  assert.equal(byKey(f, "act:unfile").hasAttribute("disabled"), false);
  assert.equal(focused(), "act:unfile");
  assert.equal(api.calls.filter((c) => c.method === "DELETE").length, 0);
});

test("moving out of a coincident folder asks about the room first, then files and removes", async () => {
  const api = tree({
    [`GET /v1/folders/${A}`]: { body: folder(A, "Raum 1", { coincident: true, room: A, types: ["base:Folder", "base:Room", "base:Structure"] }) },
    "GET /v1/folders": { body: { folders: [sub(X, "Ablage")], next: null } },
    [`GET /v1/folders/${X}`]: { body: folder(X, "Ablage") },
    [`POST /v1/folders/${X}/items`]: { body: {} },
    [`DELETE /v1/folders/${A}/items/${D}`]: { body: {} },
    [`GET /v1/objects/${D}`]: { body: { id: D } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, "act:move"), "click");
  await until(() => f.textContent.includes("Ablage"));
  const pick = f.querySelectorAll("li").find((li) => li.getAttribute("role") === "treeitem" && li.textContent.includes("Ablage"));
  fire(pick.children[1], "click");
  await until(() => f.textContent.includes("Remove from Raum 1?"));
  assert.equal(api.calls.filter((c) => c.method !== "GET").length, 0, "nothing written before the answer");
  fire(button(dialog(f), "Remove from folder"), "click");
  await until(() => f.textContent.includes("Moved to Ablage."));
  assert.deepEqual(api.calls.filter((c) => c.method !== "GET").map((c) => `${c.method} ${c.path}`), [`POST /v1/folders/${X}/items`, `DELETE /v1/folders/${A}/items/${D}`]);
});

test("Delete object…: the question names the object; another selection closes it; a refusal lists the folders", async () => {
  const api = tree({
    [`DELETE /v1/objects/${D}?dry_run=true`]: { body: { dry_run: true, params: { folders: 2 } } },
    [`DELETE /v1/objects/${E}?dry_run=true`]: { status: 409, body: { error_id: "object.referenced", description: "still referenced", params: { folders: 1, total: 1, blockers: [{ object: R, type: "x:Y" }] } } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete", shiftKey: true });
  await until(() => f.textContent.includes("Delete Angebot?"));
  assert.ok(f.textContent.includes("Lies in 2 folders."));
  fire(byKey(f, `i:${E}`), "click");
  await settle();
  assert.ok(!f.textContent.includes("Delete Angebot?"), "the question about the entry before is gone");
  assert.ok(!api.calls.some((c) => c.method === "DELETE" && c.path === `/v1/objects/${D}`));
  fire(byKey(f, "act:delete"), "click");
  await until(() => f.textContent.includes("still referenced"));
  assert.ok(f.textContent.includes("Lies in 1 folder."));
  assert.ok(f.textContent.includes("x:Y"), "the references in the way");
});

test("Delete object… refused by a protected room after the selection moved on: the refusal and the link in the result line", async () => {
  let release;
  const api = tree({
    [`DELETE /v1/objects/${D}?dry_run=true`]: { body: { dry_run: true, params: { folders: 1 } } },
    [`DELETE /v1/objects/${D}`]: () => new Promise((r) => { release = () => r({ status: 403, body: { error_id: "room.protected", description: "The room is write-protected.", params: { room: R, art: "delete" } } }); }),
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete", shiftKey: true });
  await until(() => f.textContent.includes("Delete Angebot?"));
  fire(button(dialog(f), "Delete"), "click");
  await until(() => !!release);
  fire(byKey(f, `i:${E}`), "click");
  await settle();
  release();
  await until(() => f.textContent.includes("The room is write-protected."));
  const links = roomLinks(f);
  assert.equal(links.length, 1, "the link beside the result line");
  assert.equal(links[0].getAttribute("room"), R);
  assert.notEqual(links[0].parentNode?.getAttribute?.("role"), "status", "not inside the live region");
});

test("Delete object… of a room refused by its own protection: the folder page links the room", async () => {
  const api = tree({ [`DELETE /v1/objects/${D}?dry_run=true`]: { status: 403, body: { error_id: "room.protected", description: "The room is write-protected.", params: { room: D, art: "delete" } } } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `i:${D}`), "click");
  fire(byKey(f, `i:${D}`), "keydown", { key: "Delete", shiftKey: true });
  await until(() => f.textContent.includes("The room is write-protected."));
  assert.equal(roomLinks(dialog(f)).length, 1);
  assert.equal(roomLinks(dialog(f))[0].getAttribute("room"), D);
});

test("the tree: F2 on a folder not selected selects it first; a held key does nothing more", async () => {
  const api = tree();
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(byKey(f, `t:${C}`), "keydown", { key: "F2", repeat: true });
  await settle();
  assert.equal(f.selected, A);
  fire(byKey(f, `t:${C}`), "keydown", { key: "F2" });
  await until(() => f.textContent.includes("Zeichnungen") && f.selected === C && !!f.querySelectorAll("input").find((i) => i.value === "Zeichnungen"));
  assert.equal(f.selected, C);
  assert.ok(f.querySelectorAll("input").some((i) => i.value === "Zeichnungen"), "the rename asks for the folder now selected");
});

// ---- uploading in the block ------------------------------------------------------------------------

/** fetch for the upload route: the answers of `routes` by "METHOD path"; a promise route waits. */
function uploadFetch(routes) {
  const calls = [];
  const fetch = async (u, init = {}) => {
    const key = `${init.method ?? "GET"} ${u}`;
    calls.push({ key, init });
    let r = routes[key];
    if (typeof r === "function") r = await r(init);
    r ??= { status: 404, body: { error_id: "upload.unknown" } };
    return { ok: (r.status ?? 200) < 400, status: r.status ?? 200, json: async () => r.body };
  };
  fetch.calls = calls;
  return fetch;
}
const FILE = (name, size = 10) => ({ name, size, type: "application/pdf", slice: (a, b) => ({ part: [a, b] }) });

test("files dropped on the list: uploaded one after the other, the list read again, the end announced", async () => {
  const filed = [];
  const api = tree({
    "POST /v1/upload-tokens": { body: { token: "ut", url: "/upload/t", maxPartSize: 100, maxSize: 1000 } },
    [`POST /v1/folders/${A}/upload`]: ({ body }) => { filed.push(body.filename); return { body: { object: R, readable: true } }; },
  });
  globalThis.fetch = uploadFetch({ "POST /upload/t?single=1&mediaType=application%2Fpdf": { body: { ticket: "tk" } } });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  const lists = () => api.calls.filter((c) => c.path === `/v1/folders/${A}/items`).length;
  const before = lists();
  const area = f.querySelectorAll(".bf-list")[0];
  fire(area, "drop", { dataTransfer: { files: [FILE("a.pdf"), FILE("b.pdf")], types: ["Files"], getData: () => "" } });
  await until(() => f.textContent.includes("2 uploaded"));
  assert.deepEqual(filed, ["a.pdf", "b.pdf"]);
  assert.ok(lists() > before, "the list is read again");
  assert.equal(globalThis.fetch.calls[0].init.headers.Authorization, "Upload ut");
});

test("leaving the page cancels the uploads; while they run, closing the window warns", async () => {
  let aborted = false;
  const api = tree({ "POST /v1/upload-tokens": { body: { token: "ut", url: "/upload/t", maxPartSize: 100, maxSize: 1000 } } });
  globalThis.fetch = uploadFetch({ "POST /upload/t?single=1&mediaType=application%2Fpdf": (init) => new Promise((_, reject) => {
    init.signal.addEventListener("abort", () => { aborted = true; reject(Object.assign(new Error("aborted"), { name: "AbortError" })); });
  }) });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  fire(f.querySelectorAll(".bf-list")[0], "drop", { dataTransfer: { files: [FILE("a.pdf"), FILE("b.pdf")], types: ["Files"], getData: () => "" } });
  await until(() => f.uploading && f.textContent.includes("uploading…"));
  assert.equal(f.uploading, true);
  const ev = { preventDefault() { this.prevented = true; } };
  for (const l of browser.window.listeners.beforeunload ?? []) l(ev);
  assert.equal(ev.returnValue, "", "closing the window warns");
  f.isConnected = false;
  f.disconnectedCallback();
  await until(() => !f.uploading);
  assert.equal(aborted, true, "the running file is aborted");
  assert.equal(f.uploading, false);
});

test("an upload address that is not one of the API: the file is refused, nothing is sent", async () => {
  for (const url of ["//evil.test/upload", "https://evil.test/upload"]) {
    const api = tree({ "POST /v1/upload-tokens": { body: { token: "ut", url, maxPartSize: 100, maxSize: 1000 } } });
    globalThis.fetch = uploadFetch({});
    const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
    fire(f.querySelectorAll(".bf-list")[0], "drop", { dataTransfer: { files: [FILE("a.pdf")], types: ["Files"], getData: () => "" } });
    await until(() => f.textContent.includes("The upload address is not one of the API."));
    assert.ok(f.textContent.includes("The upload address is not one of the API."), url);
    assert.equal(globalThis.fetch.calls.length, 0, `nothing sent to ${url}`);
  }
});

// ---- the texts ---------------------------------------------------------------------------------------

test("every text of the block, of folders and of uploading has a German form", async () => {
  const de = await import("../lib/texts-de.js");
  const tables = Object.values(de).filter((v) => v && typeof v === "object");
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  const known = (k) => tables.some((t) => Object.hasOwn(t, k)) || frame.includes(`${JSON.stringify(k)}:`);
  const keys = new Set(["Object", "Folder"]);
  for (const file of ["../components/folder.js", "../lib/folders.js", "../lib/uploading.js", "../lib/delete-dialog.js"]) {
    const src = readFileSync(new URL(file, import.meta.url), "utf8");
    for (const m of src.matchAll(/(?:\bT|#t)\("((?:[^"\\]|\\.)+)"\)/g)) keys.add(JSON.parse(`"${m[1]}"`));
    for (const m of src.matchAll(/plural\([^,]+, "([^"]+)", "([^"]+)"/g)) { keys.add(m[1]); keys.add(m[2]); }
    for (const m of src.matchAll(/add\("\w+", "\w+", "\w+", "([^"]+)"\)/g)) keys.add(m[1]);
    for (const m of src.matchAll(/actionLabel\(f, "\w+", "([^"]+)"/g)) keys.add(m[1]);
    for (const m of src.matchAll(/folderPicker\("([^"]+)"|\? "([^"]+)" : "([^"]+)"/g)) for (const k of m.slice(1)) if (k && /[A-Z]/.test(k[0]) && k.endsWith("…")) keys.add(k);
  }
  assert.ok(keys.size > 60, `keys found: ${keys.size}`);
  const missing = [...keys].filter((k) => !known(k));
  assert.deepEqual(missing, []);
});

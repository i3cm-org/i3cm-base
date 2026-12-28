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

/** A root A with the compartment B and the subfolder C; A lists D and E. */
const tree = (extra = {}) => fakeApi({
  ...VERSION,
  [`GET /v1/folders/${A}`]: { body: { id: A, name: "Projektmappe", path: [], compartments: [{ id: B, title: "Verträge", hasChildren: false }], children: [{ id: C, name: "Zeichnungen" }] } },
  [`GET /v1/folders/${B}`]: { body: { id: B, name: "Verträge", path: [{ id: A, name: "Projektmappe" }], compartment: true } },
  [`GET /v1/folders/${C}`]: { body: { id: C, name: "Zeichnungen", path: [{ id: A, name: "Projektmappe" }] } },
  [`GET /v1/folders/${A}/items`]: { body: { items: [{ id: D, title: "Angebot", type: "dms:Document" }, { id: E, title: "Brief", type: "dms:Document" }] } },
  [`GET /v1/folders/${B}/items`]: { body: { items: [] } },
  [`GET /v1/folders/${C}/items`]: { body: { items: [{ id: R, title: "Plan" }] } },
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
    [`GET /v1/folders/${A}`]: { body: { id: A, name: "Projektmappe", path: [], _may: { file: true, upload: false },
      compartments: [{ id: B, title: "Verträge", hasChildren: false }], children: [{ id: C, name: "Zeichnungen" }] } },
    [`GET /v1/folders/${A}/items`]: { body: { items: [{ id: D, title: "Angebot", types: [{ type: "dms:Document", displayName: "Dokument" }], _may: { delete: false } }], hidden: 2 } },
  });
  const f = await block(api, { ready: (x) => x.textContent.includes("Angebot") });
  const text = f.textContent;
  for (const s of ["Projektmappe", "Verträge", "Zeichnungen", "Angebot", "Dokument", "2 more entries you cannot read"]) assert.ok(text.includes(s), s);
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
    [`GET /v1/folders/${A}`]: { body: { id: A, name: "Leer", frozen: true, coincident: true, kind: "k" } },
    [`GET /v1/folders/${A}/items`]: { body: { items: [], hidden: 1 } },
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

test("without folder: the readable roots with the object they belong to", async () => {
  const api = fakeApi({
    "GET /v1/version": { body: { features: ["folders"] } },
    "GET /v1/folders": { body: [{ id: A, name: "Akte 1", of: { id: D, title: "Projekt X" } }, { id: B, name: "Frei" }], headers: { "I3cm-Next": "c2" } },
  });
  const f = await block(api, { folder: null, ready: (x) => x.textContent.includes("Akte 1") });
  assert.ok(f.textContent.includes("Frei"));
  assert.ok(f.textContent.includes("Projekt X"), "the object it belongs to");
  assert.ok(f.textContent.includes("Load more"));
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
  const api = tree({ [`GET /v1/folders/${X}`]: { body: { id: X, name: "Fremd", path: [{ id: D, name: "Andere" }] } } });
  const f = await block(api, { hash: `#p=m/x&fo=${X}`, ready: (x) => x.selected === A });
  assert.equal(f.selected, A);
  assert.equal(globalThis.location.hash, "#p=m/x");
  assert.equal(browser.entries.length, 1);
});

test("a deep link without path: the block climbs through parent and opens the tree down to it", async () => {
  const api = tree({
    [`GET /v1/folders/${C}`]: { body: { id: C, name: "Zeichnungen", parent: A, children: [{ id: X, name: "Details" }] } },
    [`GET /v1/folders/${X}`]: { body: { id: X, name: "Details", parent: { id: C } } },
    [`GET /v1/folders/${X}/items`]: { body: { items: [{ id: R, title: "Skizze" }] } },
  });
  const f = await block(api, { hash: `#p=m/x&fo=${X}`, ready: (x) => x.selected === X });
  await until(() => f.textContent.includes("Skizze"));
  assert.equal(f.selected, X);
  assert.equal(globalThis.location.hash, `#p=m/x&fo=${X}`, "under the root: the address stays");
  assert.ok(byKey(f, `t:${X}`), "the folder is shown in the tree");
  assert.equal(byKey(f, `t:${C}`).getAttribute("aria-expanded"), "true");
});

test("two blocks on a page: fo is read by the block whose root is on its way, the other shows its root", async () => {
  browser = fakeBrowser(`#p=m/x&fo=${C}`);
  const api = tree({
    [`GET /v1/folders/${X}`]: { body: { id: X, name: "Zweite", path: [] } },
    [`GET /v1/folders/${X}/items`]: { body: { items: [] } },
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
    [`GET /v1/folders/${A}/items`]: { body: { items: [{ id: C, title: "Zeichnungen", types: ["base:Folder"] }, { id: R, title: "Fremdmappe", types: [{ type: "dms:Binder", supertypes: ["base:Folder"] }] }] } },
    [`GET /v1/folders/${R}`]: { body: { id: R, name: "Fremdmappe", path: [{ id: X, name: "Anderswo" }] } },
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
    [`GET /v1/folders/${A}/items`]: () => ({ body: { items: [{ id: D, title: "Angebot" }, { id: E, title: "Brief" }].filter((x) => filed.has(x.id)) } }),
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
  const api = tree({ [`GET /v1/folders/${A}`]: { body: { id: A, name: "Raum 1", coincident: true, path: [] } } });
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
  const api = tree({ [`GET /v1/folders/${A}`]: { body: { id: A, name: "Raum 1", coincident: true, path: [] } } });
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
    [`GET /v1/folders/${A}`]: { body: { id: A, name: "Raum 1", coincident: true, path: [] } },
    "GET /v1/folders": { body: [{ id: X, name: "Ablage" }] },
    [`GET /v1/folders/${X}`]: { body: { id: X, name: "Ablage", path: [] } },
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
    [`DELETE /v1/objects/${D}?dry_run=true`]: { body: { dry_run: true, folders: 2 } },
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

// Rooms protected against writing: the state and the actions (lib/room-protect.js), the read once
// per room of the marks in lists, <base-room-protect> against a fake api, and the texts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  PROTECT_FEATURE, protectionOf, protectActions, protectRequest, statusKey, splitAt, timeText, roomTitle, isRoomEntry, ProtectionCache,
} from "../lib/room-protect.js";
import { PROTECT_DE } from "../lib/texts-de.js";
import { subfolder } from "../lib/folders.js";
import { fakeApi, installDom, settle, resetFocus } from "../lib/testing.js";

const R = "11111111-1111-4111-8111-111111111111", TOP = "22222222-2222-4222-8222-222222222222";
const AT = "2026-12-01T09:30:00Z";
const de = (en) => PROTECT_DE[en] ?? en;

test("protectionOf: none, own, inherited; the right only by an explicit true", () => {
  assert.deepEqual(protectionOf({ id: R, protected: false, protectedAt: null, protectedBy: null, _may: { protect: true } }),
    { room: R, state: "none", by: null, at: null, canProtect: true });
  assert.deepEqual(protectionOf({ id: R, protected: true, protectedAt: AT, protectedBy: R, _may: { protect: false } }),
    { room: R, state: "own", by: R, at: AT, canProtect: false });
  assert.deepEqual(protectionOf({ id: R, protected: true, protectedAt: AT, protectedBy: TOP, _may: {} }),
    { room: R, state: "inherited", by: TOP, at: AT, canProtect: false });
  assert.equal(protectionOf({ id: R, protected: true, protectedBy: R.toUpperCase() }).state, "own", "ids compare without case");
  assert.equal(protectionOf({ id: R, protected: true, protectedBy: null }).state, "own", "protected without a room named: the room itself");
  assert.equal(protectionOf({ id: R, protected: false }).canProtect, false, "no _may: no button");
  assert.equal(protectionOf({ protected: false }, R).room, R, "the id asked when the answer names none");
  assert.equal(protectionOf(null), null);
  assert.equal(protectionOf({ protected: true }), null);
});

test("protectActions: protect, lift here, lift at the protecting room with a confirmation", () => {
  const v = (o) => protectionOf({ id: R, protected: false, ...o });
  assert.deepEqual(protectActions(v({ _may: { protect: true } })), [{ op: "protect", room: R, label: "Protect room", confirm: false }]);
  assert.deepEqual(protectActions(v({})), [], "without the right: nothing");
  assert.deepEqual(protectActions(v({ protected: true, protectedBy: R, _may: { protect: true } })), [{ op: "unprotect", room: R, label: "Remove protection", confirm: false }]);
  assert.deepEqual(protectActions(v({ protected: true, protectedBy: R })), []);
  const inherited = v({ protected: true, protectedBy: TOP, _may: { protect: true } });
  assert.deepEqual(protectActions(inherited), [], "lifting here would change nothing; the protecting room was not read");
  const above = protectionOf({ id: TOP, protected: true, protectedBy: TOP, _may: { protect: true } });
  assert.deepEqual(protectActions(inherited, above), [{ op: "unprotect", room: TOP, label: "Remove protection of {room}", confirm: true }]);
  assert.deepEqual(protectActions(inherited, { ...above, canProtect: false }), [], "no right at the protecting room");
  assert.deepEqual(protectActions(inherited, { ...above, room: R }), [], "an answer of another room does not count");
  assert.deepEqual(protectActions(null), []);
});

test("protectRequest: POST to protect or unprotect; anything else is refused", () => {
  assert.deepEqual(protectRequest({ op: "protect", room: R }), { path: `/v1/rooms/${R}/protect`, init: { method: "POST" } });
  assert.deepEqual(protectRequest({ op: "unprotect", room: "a/b" }), { path: "/v1/rooms/a%2Fb/unprotect", init: { method: "POST" } });
  assert.throws(() => protectRequest({ op: "delete", room: R }), TypeError);
  assert.throws(() => protectRequest({ op: "protect" }), TypeError);
});

test("the status line, its placeholders and the time", () => {
  assert.equal(statusKey(protectionOf({ id: R, protected: false })), null);
  assert.equal(statusKey(protectionOf({ id: R, protected: true, protectedBy: R })), "Write-protected since {time}.");
  assert.equal(statusKey(protectionOf({ id: R, protected: true, protectedBy: TOP })), "Write-protected through {room} since {time}.");
  assert.deepEqual(splitAt("Write-protected through {room} since 1.", "room"), ["Write-protected through ", " since 1."]);
  assert.deepEqual(splitAt("Schreibgeschützt seit 1.", "room"), ["Schreibgeschützt seit 1.", null]);
  assert.equal(timeText(AT, "en"), new Date(AT).toLocaleString("en"));
  assert.equal(timeText(null, "en"), "");
  assert.equal(timeText("not a time", "en"), "not a time");
});

test("roomTitle and isRoomEntry", () => {
  assert.equal(roomTitle({ types: [{ type: "base:Room", implied: true, displayName: "implied" }, { type: "p:Project", implied: false, displayName: "Project X" }] }), "Project X");
  assert.equal(roomTitle({ types: [{ type: "base:Room", implied: true, displayName: "Only" }] }), "Only");
  assert.equal(roomTitle({ types: [] }), null);
  assert.equal(roomTitle(null), null);
  assert.equal(isRoomEntry({ id: R, type: "base:Room" }), true);
  assert.equal(isRoomEntry({ id: R, coincident: true }), true);
  assert.equal(isRoomEntry({ id: R, type: "p:Task" }), false);
  assert.equal(isRoomEntry({ type: "base:Room" }), false, "no object: nothing to ask");
  assert.equal(isRoomEntry({ id: R, type: "base:Room", file: true }), false);
  assert.equal(subfolder({ id: R, title: "Room", coincident: true }).coincident, true, "a subfolder that is a room keeps it");
  assert.equal(subfolder({ id: R, title: "Folder" }).coincident, false);
});

test("ProtectionCache: one read per room until cleared, nothing without the feature, failures show nothing", async () => {
  const api = fakeApi({
    [`GET /v1/rooms/${R}`]: { body: { id: R, protected: true, protectedAt: AT, protectedBy: R, _may: { protect: false } } },
    [`GET /v1/rooms/${TOP}`]: { status: 400, body: { error_id: "room.unknown" } },
  });
  const c = new ProtectionCache(api, async () => true);
  const [a, b] = await Promise.all([c.get(R), c.get(R.toUpperCase())]);
  assert.equal(a.state, "own");
  assert.equal(b, a);
  assert.equal(await c.get(TOP), null, "a room one cannot ask about: no mark");
  assert.equal(await c.get(TOP), null);
  assert.equal(api.calls.filter((x) => x.path === `/v1/rooms/${R}`).length, 1);
  assert.equal(api.calls.filter((x) => x.path === `/v1/rooms/${TOP}`).length, 1);
  assert.equal(c.peek(R).state, "own");
  assert.equal(c.peek("33333333-3333-4333-8333-333333333333"), undefined);
  c.clear();
  assert.equal(c.size, 0);
  await c.get(R);
  assert.equal(api.calls.filter((x) => x.path === `/v1/rooms/${R}`).length, 2, "read again after clear");
  const none = fakeApi({});
  const n = new ProtectionCache(none, async () => false);
  assert.equal(await n.get(R), null);
  assert.equal(none.calls.length, 0, "a server without the feature is not asked");
  const failing = new ProtectionCache(api, async () => { throw new Error("no version"); });
  assert.equal(await failing.get(R), null);
  assert.equal(PROTECT_FEATURE, "room-protect");
});

test("every text of the protection has a German entry, informal and in the frame", () => {
  const src = ["../lib/room-protect.js", "../components/room-protect.js"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  for (const m of src.matchAll(/(?:\bT|#T)\("((?:[^"\\]|\\.)+)"\)/g)) keys.add(m[1]);
  for (const m of src.matchAll(/\blabel: "([^"]+)"/g)) keys.add(m[1]);
  for (const m of src.matchAll(/"(Write-protected[^"]*\{time\}\.)"/g)) keys.add(m[1]);
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  for (const m of frame.matchAll(/\bT\("(write-protected)"\)/g)) keys.add(m[1]);
  assert.ok(keys.size >= 9, `${keys.size} texts`);
  for (const k of keys) assert.ok(PROTECT_DE[k], `German for: ${k}`);
  assert.match(frame, /\.\.\.PROTECT_DE,/, "the frame merges the table");
  assert.equal(de("Remove protection of {room}"), "Schutz von {room} aufheben");
});

// ---- the block ----
installDom();
globalThis.document.addEventListener ??= () => {};
const { BaseRoomProtect } = await import("../components/room-protect.js");

const version = (features) => ({ body: { features } });
const own = (may = true) => ({ body: { id: R, protected: true, protectedAt: AT, protectedBy: R, _may: { protect: may } } });
const none = (may = true) => ({ body: { id: R, protected: false, protectedAt: null, protectedBy: null, _may: { protect: may } } });
const inherited = (may = false) => ({ body: { id: R, protected: true, protectedAt: AT, protectedBy: TOP, _may: { protect: may } } });
function block(routes, features = [PROTECT_FEATURE]) {
  const b = document.createElement("base-room-protect");
  b.setAttribute("room", R);
  b.lang = "en";
  document.connect(b);
  const events = [];
  b.addEventListener("i3cm-changed", () => events.push("i3cm-changed"));
  b.addEventListener("room-protect-changed", (ev) => events.push(ev.detail?.state));
  b.addEventListener("protect-absent", () => events.push("absent"));
  b.api = fakeApi({ "GET /v1/version": version(features), ...routes });
  return { b, events };
}
const text = (e) => (e == null ? "" : typeof e !== "object" ? String(e) : e.children?.length ? e.children.map(text).join("") : e.textContent ?? "");
const find = (root, pred) => { const out = []; const walk = (e) => { for (const c of e.children ?? []) if (typeof c === "object") { if (pred(c)) out.push(c); walk(c); } }; walk(root); return out; };
const button = (root, label) => find(root, (e) => e.localName === "fluent-button" && text(e) === label)[0];
const click = (e) => e.dispatchEvent({ type: "click" });
const live = (b) => find(b, (e) => e.getAttribute("role") === "status")[0];
const when = () => new Date(AT).toLocaleString("en");

test("<base-room-protect>: a server without the feature is asked nothing but its version", async () => {
  const { b, events } = block({}, ["seats"]);
  assert.equal(await b.load(), "absent");
  assert.equal(b.hidden, true);
  assert.deepEqual(b.api.calls.map((c) => c.path), ["/v1/version"]);
  assert.ok(events.includes("absent"));
});

test("<base-room-protect>: a room one cannot ask about, or one not protected without the right, shows nothing", async () => {
  const { b } = block({ [`GET /v1/rooms/${R}`]: { status: 400, body: { error_id: "room.unknown" } } });
  assert.equal(await b.load(), "absent");
  assert.equal(b.hidden, true);
  const { b: c } = block({ [`GET /v1/rooms/${R}`]: none(false) });
  await c.load();
  assert.equal(c.hidden, true);
  assert.equal(c.absent, true);
  assert.equal(text(c), "");
});

test("<base-room-protect>: own protection with the right: the line, Remove protection, then Protect room with the focus and the news", async () => {
  resetFocus();
  let state = "own";
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: () => (state === "own" ? own() : none()),
    [`POST /v1/rooms/${R}/unprotect`]: () => { state = "none"; return { body: { results: [] } }; },
  });
  await b.load();
  assert.equal(b.hidden, false);
  assert.match(text(b), new RegExp(`Write-protected since ${when().replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\.`));
  const lock = find(b, (e) => e.getAttribute("class") === "rp-lock")[0];
  assert.equal(lock.getAttribute("aria-hidden"), "true", "the symbol is not read; the text says it");
  assert.equal(button(b, "Protect room"), undefined);
  click(button(b, "Remove protection"));
  await settle(); await settle(); await settle();
  assert.ok(b.api.calls.some((c) => c.method === "POST" && c.path === `/v1/rooms/${R}/unprotect`));
  assert.equal(b.view.state, "none");
  assert.doesNotMatch(text(b), /Write-protected/);
  const protect = button(b, "Protect room");
  assert.ok(protect);
  assert.equal(document.activeElement, protect, "the focus on the button now offered");
  assert.equal(text(live(b)), "The room is no longer write-protected.");
  assert.deepEqual(events.filter((e) => e !== "absent"), ["i3cm-changed", "none"]);
});

test("<base-room-protect>: Protect room without a confirmation; the line is said after it", async () => {
  let state = "none";
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (state === "own" ? own() : none()),
    [`POST /v1/rooms/${R}/protect`]: () => { state = "own"; return { body: {} }; },
  });
  await b.load();
  assert.doesNotMatch(text(b), /Write-protected/);
  click(button(b, "Protect room"));
  assert.equal(button(b, "Protect room").getAttribute("disabled"), "", "disabled while the request runs");
  await settle(); await settle(); await settle();
  assert.match(text(live(b)), /^Write-protected since /);
  assert.equal(document.activeElement, button(b, "Remove protection"));
});

test("<base-room-protect>: inherited: the protecting room as a link; lifting there is asked first", async () => {
  resetFocus();
  let lifted = false;
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (lifted ? none(false) : inherited(false)),
    [`GET /v1/rooms/${TOP}`]: { body: { id: TOP, protected: true, protectedAt: AT, protectedBy: TOP, _may: { protect: true } } },
    [`GET /v1/objects/${TOP}`]: { body: { id: TOP, types: [{ type: "base:Room", implied: false, displayName: "Top room" }] } },
    [`POST /v1/rooms/${TOP}/unprotect`]: () => { lifted = true; return { body: {} }; },
  });
  await b.load();
  assert.match(text(b), /Write-protected through Top room since /);
  const a = find(b, (e) => e.localName === "a")[0];
  assert.equal(a.getAttribute("href"), `#a=_id&n=o:${TOP}`);
  click(button(b, "Remove protection of Top room"));
  await settle();
  assert.equal(b.api.calls.filter((c) => c.method === "POST").length, 0, "nothing sent before the confirmation");
  const q = find(b, (e) => e.getAttribute("data-focus") === "question")[0];
  assert.equal(document.activeElement, q, "the question takes the focus");
  assert.match(text(q), /Remove the protection of Top room\?This lifts the write protection of Top room and of everything below it\./);
  // Escape closes it, the focus back on the button
  q.dispatchEvent({ type: "keydown", key: "Escape" });
  assert.equal(find(b, (e) => e.getAttribute("data-focus") === "question").length, 0);
  assert.equal(document.activeElement, button(b, "Remove protection of Top room"));
  click(button(b, "Remove protection of Top room"));
  click(find(b, (e) => e.getAttribute("data-focus") === "confirm")[0]);
  await settle(); await settle(); await settle();
  assert.ok(b.api.calls.some((c) => c.method === "POST" && c.path === `/v1/rooms/${TOP}/unprotect`), "lifted at the protecting room");
  assert.equal(b.hidden, true, "not protected and no right here: nothing left to show");
});

test("<base-room-protect>: inherited without the right at the protecting room: the line, no button; an unreadable room by its id", async () => {
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(true),
    [`GET /v1/rooms/${TOP}`]: { status: 400, body: { error_id: "room.unknown" } },
  });
  await b.load();
  assert.match(text(b), new RegExp(`Write-protected through ${TOP} since `));
  assert.equal(find(b, (e) => e.localName === "fluent-button").length, 0, "lifting here changes nothing: no button");
});

test("<base-room-protect>: a refusal is shown with the server's text, role alert; the button stays and keeps the focus", async () => {
  resetFocus();
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: own(),
    [`POST /v1/rooms/${R}/unprotect`]: { status: 403, body: { error_id: "rights.denied", description: "not allowed" } },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settle(); await settle();
  const err = find(b, (e) => e.getAttribute("role") === "alert")[0];
  assert.ok(err);
  assert.match(text(err), /rights\.denied: not allowed/);
  const again = button(b, "Remove protection");
  assert.equal(again.getAttribute("disabled"), null);
  assert.equal(document.activeElement, again);
  assert.deepEqual(events, [], "nothing changed: no event");
});

test("<base-room-protect>: German texts through t", async () => {
  const { b } = block({ [`GET /v1/rooms/${R}`]: own() });
  b.t = de;
  await b.load();
  assert.match(text(b), /^🔒 Schreibgeschützt seit /);
  assert.ok(button(b, "Schutz aufheben"));
});

test("the frame: the block in the Details of a room, the marks in the tree, no new showing of the node after a change", () => {
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(frame, /return el\("div", \{\}, box, roomProtection\(id, object\), seats\.box\);/);
  assert.match(frame, /typesOfObject\(o\)\.includes\("base:Room"\)/);
  assert.match(frame, /localName === "base-room-protect"\) \{ remarkRooms\(\); return; \}/);
  assert.match(frame, /protectMark\(item, entry\);/);
  assert.match(frame, /querySelectorAll\("base-room-seats, base-room-protect"\)/);
  const folder = readFileSync(new URL("../components/folder.js", import.meta.url), "utf8");
  assert.match(folder, /features\.has\(PROTECT_FEATURE\)/);
});

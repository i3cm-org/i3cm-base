// Rooms protected against writing: the state and the actions (lib/room-protect.js), the read once
// per room of the marks in lists, <base-room-protect> against a fake api, and the texts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  PROTECT_FEATURE, PROTECT_STAYS, LIFT_TEXTS, protectionOf, protectActions, protectRequest, statusKey, splitAt, timeText, roomTitle, isRoomEntry, ProtectionCache,
  RoomMarks, roomTypes, entryTypes, ROOM_ONLY,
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

test("protectActions: protect, remove here, remove at the protecting room with a confirmation, protect under a protection from above", () => {
  const v = (o) => protectionOf({ id: R, protected: false, ...o });
  const base = { confirm: false, note: null, question: null, describe: null, focus: "act" };
  const protect = { ...base, op: "protect", room: R, label: "Protect room" };
  assert.deepEqual(protectActions(v({ _may: { protect: true } })), [protect]);
  assert.deepEqual(protectActions(v({})), [], "without the right: nothing");
  assert.deepEqual(protectActions(v({ protected: true, protectedBy: R, _may: { protect: true } })), [{ ...base, op: "unprotect", room: R, label: "Remove protection" }]);
  assert.deepEqual(protectActions(v({ protected: true, protectedBy: R })), []);
  const inherited = v({ protected: true, protectedBy: TOP, _may: { protect: true } });
  const itself = { ...protect, label: "Protect this room itself", note: PROTECT_STAYS };
  assert.deepEqual(protectActions(inherited), [itself],
    "the room's own protection may be added (it stays when the protection above is removed); removing here would change nothing");
  const above = protectionOf({ id: TOP, protected: true, protectedBy: TOP, _may: { protect: true } });
  const lift = { ...base, op: "unprotect", room: TOP, confirm: true, focus: "lift", label: "Remove protection of {room}",
    question: "Remove the protection of {room}?",
    describe: "This removes the write protection that {room} gives to everything below it. Rooms that are protected themselves, or through a room further up, stay protected." };
  assert.deepEqual(protectActions(inherited, above), [itself, lift]);
  const noRightHere = v({ protected: true, protectedBy: TOP });
  assert.deepEqual(protectActions(noRightHere, above), [lift], "only the right at the protecting room");
  assert.deepEqual(protectActions(noRightHere, above, { titled: false }), [{ ...lift, label: "Remove protection of the room above",
    question: "Remove the protection of the room above?",
    describe: "This removes the write protection that the room above gives to everything below it. Rooms that are protected themselves, or through a room further up, stay protected." }],
    "a protecting room without a title: named as the room above, never by its id");
  assert.deepEqual(protectActions(noRightHere, { ...above, canProtect: false }), [], "no right at the protecting room");
  assert.deepEqual(protectActions(noRightHere, { ...above, room: R }), [], "an answer of another room does not count");
  assert.deepEqual(protectActions(null), []);
  for (const a of protectActions(inherited, above)) for (const k of ["label", "note", "question", "describe"]) assert.doesNotMatch(String(a[k]), /\blift/, "one verb: remove");
});

test("protectRequest: POST to protect or unprotect; anything else is refused", () => {
  assert.deepEqual(protectRequest({ op: "protect", room: R }), { path: `/v1/rooms/${R}/protect`, init: { method: "POST" } });
  assert.deepEqual(protectRequest({ op: "unprotect", room: "a/b" }), { path: "/v1/rooms/a%2Fb/unprotect", init: { method: "POST" } });
  assert.throws(() => protectRequest({ op: "delete", room: R }), TypeError);
  assert.throws(() => protectRequest({ op: "protect" }), TypeError);
});

test("the status line: own, inherited, a protecting room one cannot read, without a time; placeholders and the time", () => {
  const own = protectionOf({ id: R, protected: true, protectedBy: R, protectedAt: AT });
  const inh = protectionOf({ id: R, protected: true, protectedBy: TOP, protectedAt: AT });
  assert.equal(statusKey(protectionOf({ id: R, protected: false })), null);
  assert.equal(statusKey(own), "This room has been write-protected since {time}.");
  assert.equal(statusKey({ ...own, at: null }), "This room is write-protected.");
  assert.equal(statusKey(inh), "Write-protected by a room above, {room}, since {time}.");
  assert.equal(statusKey({ ...inh, at: null }), "Write-protected by a room above, {room}.");
  assert.equal(statusKey(inh, { readable: true, titled: false }), "Write-protected by a room above since {time}.", "readable without a title: not called unreadable");
  assert.equal(statusKey({ ...inh, at: null }, { titled: false }), "Write-protected by a room above.");
  assert.equal(statusKey(inh, { readable: false }), "Write-protected by a room above that you cannot read, since {time}.");
  assert.equal(statusKey({ ...inh, at: null }, { readable: false }), "Write-protected by a room above that you cannot read.");
  assert.deepEqual(splitAt("Write-protected by a room above, {room}, since 1.", "room"), ["Write-protected by a room above, ", ", since 1."]);
  assert.deepEqual(splitAt("Dieser Raum ist seit 1 schreibgeschützt.", "room"), ["Dieser Raum ist seit 1 schreibgeschützt.", null]);
  assert.equal(timeText(AT, "en"), new Date(AT).toLocaleString("en"));
  assert.equal(timeText(null, "en"), "");
  assert.equal(timeText("not a time", "en"), "not a time");
});

test("roomTitle, roomTypes and isRoomEntry: module types that are rooms count, a list of types is used", () => {
  assert.equal(roomTitle({ types: [{ type: "base:Room", implied: true, displayName: "implied" }, { type: "p:Project", implied: false, displayName: "Project X" }] }), "Project X");
  assert.equal(roomTitle({ types: [{ type: "base:Room", implied: true, displayName: "Only" }] }), "Only");
  assert.equal(roomTitle({ types: [] }), null);
  assert.equal(roomTitle(null), null);
  assert.equal(roomTitle({ id: TOP, displayName: TOP }), null, "the id is no title");
  assert.equal(roomTitle({ id: TOP, displayName: TOP.toUpperCase() }), null, "case ignored");
  assert.equal(roomTitle({ displayName: "room-7" }, "ROOM-7"), null, "the id given");
  assert.equal(roomTitle({ id: "x", displayName: R }), null, "any UUID is no title");
  assert.equal(roomTitle({ displayName: "Raum Archiv", parts: [{ type: "base:Room", attributes: { name: "Archiv" } }] }), "Archiv", "the room's name, not its display name");
  assert.equal(roomTitle({ displayName: "Raum Archiv", parts: [{ type: "base:Room", attributes: { name: "" } }] }), "Raum Archiv", "no name: the display name");
  assert.equal(roomTitle({ displayName: "Raum Archiv", parts: [{ type: "base:Room", attributes: { kind: null } }, { type: "base:Structure", attributes: { name: "Archiv" } }] }), "Archiv", "the name as the kernel sends it: in the part base:Structure");
  assert.equal(roomTitle({ displayName: "Raum Archiv", parts: [{ type: "base:Structure", attributes: { name: "" } }] }), "Raum Archiv", "an empty name there: the display name");
  assert.equal(roomTitle({ displayName: "Raum Archiv", parts: [{ type: "base:Room", attributes: { name: "Alt" } }, { type: "base:Structure", attributes: { name: "Archiv" } }] }), "Archiv", "both carry a name: base:Structure first");
  assert.equal(roomTitle({ id: "x", displayName: "Raum Archiv", parts: [{ type: "base:Structure", attributes: { name: "X" } }, { type: "base:Room", attributes: { name: "Archiv" } }] }), "Archiv", "the id there: the name of base:Room");
  assert.equal(roomTitle({ id: TOP, displayName: TOP, types: [{ type: "p:Project", implied: false, displayName: "Project" }] }), "Project", "then the type's name");
  assert.equal(roomTitle({ id: TOP, displayName: "Top room" }), "Top room");
  const rooms = roomTypes({ types: [
    { name: "base:Room" },
    { name: "p:Project", extends: "base:Room" },
    { name: "p:SubProject", extends: "p:Project" },
    { name: "crm:Deal", brings: ["base:Room"] },
    { name: "hr:Team", imprintsOn: ["base:Room"] },
    { name: "p:Task", extends: "p:Base" }, { name: "p:Base" },
    { name: "x:A", extends: "x:B" }, { name: "x:B", extends: "x:A" },
  ] });
  assert.deepEqual([...rooms].sort(), ["base:Room", "crm:Deal", "hr:Team", "p:Project", "p:SubProject"]);
  assert.deepEqual([...roomTypes(null)], ["base:Room"], "no catalog: base:Room alone");
  assert.equal(isRoomEntry({ id: R, type: "base:Room" }), true);
  assert.equal(isRoomEntry({ id: R, type: "p:Project" }), false, "without the catalog only base:Room");
  assert.equal(isRoomEntry({ id: R, type: "p:Project" }, rooms), true, "a module type that is a room");
  assert.equal(isRoomEntry({ id: R, type: "p:SubProject" }, rooms), true);
  assert.equal(isRoomEntry({ id: R, type: "p:Task", types: ["p:Task", { type: "crm:Deal" }] }, rooms), true, "the list of types is used");
  assert.deepEqual(entryTypes({ type: "a:X", types: ["b:Y", { type: "c:Z" }, null] }), ["b:Y", "c:Z"]);
  assert.equal(isRoomEntry({ id: R, coincident: true }), true);
  assert.equal(isRoomEntry({ id: R, type: "p:Task" }, rooms), false);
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

test("ProtectionCache: no api keeps null (peek ends), drop reads one room again, clear counts generations", async () => {
  const c = new ProtectionCache(null, async () => true);
  assert.equal(await c.get(R), null);
  assert.equal(c.peek(R), null, "known as nothing to show, not undefined for ever");
  assert.equal(c.peek(null), null);
  const api = fakeApi({ [`GET /v1/rooms/${R}`]: { body: { id: R, protected: true, protectedAt: AT, protectedBy: R } } });
  const d = new ProtectionCache(api, async () => true);
  await d.get(R);
  d.drop(R.toUpperCase());
  assert.equal(d.peek(R), undefined);
  await d.get(R);
  assert.equal(api.calls.filter((x) => x.path === `/v1/rooms/${R}`).length, 2);
  const g = d.generation;
  d.clear();
  assert.equal(d.generation, g + 1);
});

test("ProtectionCache: at most six reads at once, the rest wait; clear drops the waiting ones unasked", async () => {
  const open = [];
  const api = (path) => new Promise((resolve) => open.push({ path, resolve }));
  const c = new ProtectionCache(api, async () => true);
  const ids = Array.from({ length: 10 }, (_, i) => `00000000-0000-4000-8000-00000000000${i}`.slice(-36));
  const all = ids.map((id) => c.get(id));
  await settle();
  assert.equal(open.length, 6, "six asked");
  assert.equal(c.running, 6);
  assert.equal(c.waiting, 4);
  const answer = (o) => o.resolve({ json: async () => ({ id: o.path.split("/").pop(), protected: false }) });
  answer(open[0]);
  await settle(); await settle();
  assert.equal(open.length, 7, "one done, the next one asked");
  assert.equal(c.running, 6);
  c.clear();
  assert.equal(c.waiting, 0);
  const rest = await Promise.all(all.slice(7));
  assert.deepEqual(rest, [null, null, null], "the waiting reads were not sent");
  await settle();
  assert.equal(open.length, 7);
  for (const o of open.slice(1)) answer(o);
  await Promise.all(all);
  assert.equal(c.running, 0);
  assert.equal(c.size, 0, "answers of before the clear are not kept");
});

/** Items of a fake tree: `{ name, parent, expanded }`; hidden when an item above is collapsed. */
function fakeTree() {
  const entries = new Map(), puts = [];
  const item = (name, entry, parent = null, expanded = true) => { const it = { name, parent, expanded }; entries.set(it, entry); return it; };
  const hidden = (it) => { for (let p = it.parent; p; p = p.parent) if (!p.expanded) return true; return false; };
  return { entries, puts, item, hidden, entryOf: (it) => entries.get(it) ?? null, put: (it, on) => puts.push([it.name, on]) };
}

test("RoomMarks: a lock on rooms that are protected (module room types too), nothing on other entries", async () => {
  const api = fakeApi({
    [`GET /v1/rooms/${R}`]: { body: { id: R, protected: true, protectedBy: R } },
    [`GET /v1/rooms/${TOP}`]: { body: { id: TOP, protected: false } },
  });
  const t = fakeTree();
  const rooms = roomTypes({ types: [{ name: "p:Project", extends: "base:Room" }] });
  const marks = new RoomMarks(new ProtectionCache(api, async () => true), { put: t.put, entryOf: t.entryOf, hidden: t.hidden, rooms: async () => rooms });
  const a = t.item("a", { id: R, type: "p:Project" }), b = t.item("b", { id: TOP, type: "base:Room" }), c = t.item("c", { id: "x", type: "p:Task" });
  assert.equal(await marks.mark(a), true);
  assert.equal(await marks.mark(b), false);
  assert.equal(await marks.mark(c), null, "not a room: not asked");
  assert.deepEqual(t.puts, [["a", true], ["b", false]]);
  assert.ok(!api.calls.some((x) => x.path === "/v1/rooms/x"));
  const fallback = new RoomMarks(new ProtectionCache(api, async () => true), { put: () => {}, rooms: async () => { throw new Error("no catalog"); } });
  assert.equal(await fallback.mark(a, { id: R, type: "p:Project" }), null, "no catalog: base:Room alone");
  assert.equal(await fallback.mark(b, { id: R, type: "base:Room" }), true);
});

test("RoomMarks: answers of an older generation and older marks of the same item are dropped", async () => {
  let release;
  const gate = new Promise((r) => (release = r));
  let protectedNow = true;
  const api = async () => { await gate; return { json: async () => ({ id: R, protected: protectedNow, protectedBy: protectedNow ? R : null }) }; };
  const t = fakeTree();
  const marks = new RoomMarks(new ProtectionCache(api, async () => true), { put: t.put, entryOf: t.entryOf, hidden: t.hidden });
  const a = t.item("a", { id: R, type: "base:Room" });
  const old = marks.mark(a);
  const g = marks.generation;
  const again = marks.remark([a]);
  assert.equal(marks.generation, g + 1);
  release();
  assert.equal(await old, null, "the answer of before the remark is dropped");
  await again;
  assert.deepEqual(t.puts, [["a", true]], "one lock, from the new reading");
  // a newer mark of the same item wins over an older one still running
  protectedNow = false;
  marks.drop(R);
  const first = marks.mark(a);
  marks.drop(R);
  const second = marks.mark(a);
  assert.equal(await first, null);
  assert.equal(await second, false);
  marks.reset();
  assert.equal(marks.generation, g + 2);
});

test("RoomMarks: a remark passes over items under a collapsed entry and marks them once shown", async () => {
  const api = fakeApi({ [`GET /v1/rooms/${R}`]: { body: { id: R, protected: true, protectedBy: R } }, [`GET /v1/rooms/${TOP}`]: { body: { id: TOP, protected: true, protectedBy: TOP } } });
  const t = fakeTree();
  const marks = new RoomMarks(new ProtectionCache(api, async () => true), { put: t.put, entryOf: t.entryOf, hidden: t.hidden });
  const top = t.item("top", { id: TOP, type: "base:Room" }, null, false);
  const below = t.item("below", { id: R, type: "base:Room" }, top);
  const plain = t.item("plain", null);
  await marks.remark([top, below, plain]);
  assert.deepEqual(t.puts, [["top", true]]);
  assert.equal(marks.pending(below), true);
  assert.ok(!api.calls.some((x) => x.path === `/v1/rooms/${R}`), "not asked while not shown");
  await marks.reveal([below]);
  assert.deepEqual(t.puts, [["top", true]], "still collapsed: still waiting");
  top.expanded = true;
  await marks.reveal([below]);
  assert.deepEqual(t.puts, [["top", true], ["below", true]]);
  assert.equal(marks.pending(below), false);
  await marks.reveal([below]);
  assert.equal(t.puts.length, 2, "marked once");
  // a lock under a collapsed entry whose room changed: deferred, marked anew once shown
  top.expanded = false;
  marks.drop(R);
  marks.defer(below);
  assert.equal(marks.pending(below), true);
  const asked = api.calls.length;
  top.expanded = true;
  await marks.reveal([below]);
  assert.equal(api.calls.length, asked + 1, "read again once shown");
  assert.equal(marks.pending(below), false);
});

test("every text of the protection has a German entry in the frame", () => {
  const src = ["../lib/room-protect.js", "../components/room-protect.js"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  for (const m of src.matchAll(/(?:\bT|#T)\("((?:[^"\\]|\\.)+)"\)/g)) keys.add(m[1]);
  for (const m of src.matchAll(/\blabel: "([^"]+)"/g)) keys.add(m[1]);
  keys.add(PROTECT_STAYS);
  for (const k of LIFT_TEXTS) keys.add(k);
  const v = protectionOf({ id: R, protected: true, protectedBy: TOP, protectedAt: AT });
  for (const view of [v, { ...v, at: null }, { ...v, state: "own" }, { ...v, state: "own", at: null }]) for (const readable of [true, false]) for (const titled of [true, false]) keys.add(statusKey(view, { readable, titled }));
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  for (const m of frame.matchAll(/\bT\("(write-protected)"\)/g)) keys.add(m[1]);
  const folder = readFileSync(new URL("../components/folder.js", import.meta.url), "utf8");
  for (const m of folder.matchAll(/\bT\("((?:W|w)rite-protected)"\)/g)) keys.add(m[1]);
  assert.ok(keys.has("Write-protected") && keys.has("write-protected"), "the badge capitalised, the tree title lower case");
  assert.ok(keys.size >= 24, `${keys.size} texts`);
  for (const k of keys) assert.ok(PROTECT_DE[k], `German for: ${k}`);
  assert.match(frame, /\.\.\.PROTECT_DE,/, "the frame merges the table");
  assert.equal(de("Remove protection of {room}"), "Schutz von {room} aufheben");
  assert.equal(de("This room has been write-protected since {time}."), "Dieser Raum ist seit {time} schreibgeschützt.");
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
  b.addEventListener("room-protect-changed", (ev) => events.push(ev.detail === null ? null : ev.detail?.state));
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

const re = (x) => new RegExp(x.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
const settled = async (n = 8) => { for (let i = 0; i < n; i++) await settle(); };
const byFocus = (b, key) => find(b, (e) => e.getAttribute("data-focus") === key)[0];
const TOP_ROOM = { body: { id: TOP, protected: true, protectedAt: AT, protectedBy: TOP, _may: { protect: true } } };
const TOP_OBJECT = { body: { id: TOP, types: [{ type: "base:Room", implied: false, displayName: "Top room" }] } };

test("<base-room-protect>: own protection with the right: the line, Remove protection, then Protect room with the focus and the news", async () => {
  resetFocus();
  let state = "own";
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: () => (state === "own" ? own() : none()),
    [`POST /v1/rooms/${R}/unprotect`]: () => { state = "none"; return { body: { results: [] } }; },
  });
  await b.load();
  assert.equal(b.hidden, false);
  assert.match(text(b), re(`This room has been write-protected since ${when()}.`));
  const lock = find(b, (e) => e.getAttribute("class") === "rp-lock")[0];
  assert.equal(lock.getAttribute("aria-hidden"), "true", "the symbol is not read; the text says it");
  assert.equal(button(b, "Protect room"), undefined);
  click(button(b, "Remove protection"));
  await settled();
  assert.ok(b.api.calls.some((c) => c.method === "POST" && c.path === `/v1/rooms/${R}/unprotect`));
  assert.equal(b.view.state, "none");
  assert.doesNotMatch(text(b), /write-protected since/);
  assert.match(text(byFocus(b, "line")), /^The room is no longer write-protected\.$/, "the new state stays shown");
  const protect = button(b, "Protect room");
  assert.ok(protect);
  assert.equal(document.activeElement, protect, "the focus on the button now offered");
  assert.equal(text(live(b)), "The room is no longer write-protected.");
  assert.deepEqual(events.filter((e) => e !== "absent"), ["i3cm-changed", "none"]);
  // a load from outside: the line of the change goes
  await b.load();
  assert.equal(byFocus(b, "line"), undefined);
});

test("<base-room-protect>: Protect room without a confirmation; the line is said after it", async () => {
  let state = "none";
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (state === "own" ? own() : none()),
    [`POST /v1/rooms/${R}/protect`]: () => { state = "own"; return { body: {} }; },
  });
  await b.load();
  assert.doesNotMatch(text(b), /write-protected/i);
  click(button(b, "Protect room"));
  assert.equal(button(b, "Protect room").getAttribute("disabled"), "", "disabled while the request runs");
  await settled();
  assert.match(text(live(b)), /^This room has been write-protected since /);
  assert.equal(document.activeElement, button(b, "Remove protection"));
});

test("<base-room-protect>: without protectedAt the line names no time", async () => {
  const { b } = block({ [`GET /v1/rooms/${R}`]: { body: { id: R, protected: true, protectedAt: null, protectedBy: R, _may: { protect: false } } } });
  await b.load();
  assert.equal(text(byFocus(b, "line")), "🔒 This room is write-protected.");
});

test("<base-room-protect>: inherited: the protecting room as a link; lifting there is asked first; afterwards the line stays shown and focused", async () => {
  resetFocus();
  let lifted = false;
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: () => (lifted ? none(false) : inherited(false)),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${TOP}/unprotect`]: () => { lifted = true; return { body: {} }; },
  });
  await b.load();
  assert.match(text(b), /Write-protected by a room above, Top room, since /);
  const a = find(b, (e) => e.localName === "a")[0];
  assert.equal(a.getAttribute("href"), `#a=_id&n=o:${TOP}`);
  assert.equal(button(b, "Protect room"), undefined, "no right here: no own protection offered");
  click(button(b, "Remove protection of Top room"));
  await settle();
  assert.equal(b.api.calls.filter((c) => c.method === "POST").length, 0, "nothing sent before the confirmation");
  const q = byFocus(b, "question");
  assert.equal(document.activeElement, q, "the question takes the focus");
  assert.equal(q.getAttribute("role"), "group");
  const said = find(q, (e) => e.getAttribute("id") === q.getAttribute("aria-describedby"))[0];
  assert.equal(text(said), "This removes the write protection that Top room gives to everything below it. Rooms that are protected themselves, or through a room further up, stay protected.", "the sentence describes the question");
  assert.ok(find(q, (e) => e.getAttribute("id") === q.getAttribute("aria-labelledby"))[0]);
  // Escape closes it, the focus back on the button
  q.dispatchEvent({ type: "keydown", key: "Escape" });
  assert.equal(byFocus(b, "question"), undefined);
  assert.equal(document.activeElement, button(b, "Remove protection of Top room"));
  click(button(b, "Remove protection of Top room"));
  click(byFocus(b, "confirm"));
  await settled();
  assert.ok(b.api.calls.some((c) => c.method === "POST" && c.path === `/v1/rooms/${TOP}/unprotect`), "lifted at the protecting room");
  assert.equal(b.hidden, false, "the block stays: the new state is said and keeps the focus");
  const line = byFocus(b, "line");
  assert.equal(text(line), "The room is no longer write-protected.");
  assert.equal(line.getAttribute("tabindex"), "-1");
  assert.equal(document.activeElement, line, "no button left: the focus on the line");
  assert.equal(text(live(b)), "", "the focused line says it itself: not said twice");
  assert.deepEqual(events, ["i3cm-changed", "none"]);
});

test("<base-room-protect>: inherited with the right here: Protect this room itself, with a note right after it that the protection then stays", async () => {
  resetFocus();
  let mine = false;
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (mine ? own() : inherited(true)),
    [`GET /v1/rooms/${TOP}`]: { body: { ...TOP_ROOM.body, _may: { protect: false } } },
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${R}/protect`]: () => { mine = true; return { body: {} }; },
  });
  await b.load();
  const protect = button(b, "Protect this room itself");
  assert.ok(protect, "the room's own protection may be added");
  assert.equal(button(b, "Remove protection of Top room"), undefined, "no right at the protecting room");
  const note = find(b, (e) => e.getAttribute("id") === protect.getAttribute("aria-describedby"))[0];
  assert.equal(text(note), "This room then stays write-protected even when the protection above it is removed.");
  const bar = protect.parentNode, row = bar.parentNode.children;
  assert.equal(row[row.indexOf(bar) + 1], note, "the note right after its button");
  click(protect);
  await settled();
  assert.ok(b.api.calls.some((c) => c.method === "POST" && c.path === `/v1/rooms/${R}/protect`), "protected here, not above");
  assert.equal(b.view.state, "own");
  assert.match(text(live(b)), /^This room has been write-protected since /);
  assert.equal(document.activeElement, button(b, "Remove protection"));
});

test("<base-room-protect>: own protection under a protected room above: after lifting its own, the line turns inherited and is said", async () => {
  resetFocus();
  let mine = true;
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (mine ? own() : inherited(true)),
    [`GET /v1/rooms/${TOP}`]: { body: { ...TOP_ROOM.body, _may: { protect: false } } },
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${R}/unprotect`]: () => { mine = false; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  assert.equal(b.view.state, "inherited");
  assert.match(text(byFocus(b, "line")), /Write-protected by a room above, Top room, since /);
  assert.match(text(live(b)), /^Write-protected by a room above, Top room, since /);
  assert.equal(document.activeElement, button(b, "Protect this room itself"), "the focus on the button now offered");
});

test("<base-room-protect>: inherited from a room one cannot read: its own text, no link, no id; no button", async () => {
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(false),
    [`GET /v1/rooms/${TOP}`]: { status: 400, body: { error_id: "room.unknown" } },
    [`GET /v1/objects/${TOP}`]: { status: 404, body: { error_id: "object.not_found" } },
  });
  await b.load();
  assert.equal(text(byFocus(b, "line")), `🔒 Write-protected by a room above that you cannot read, since ${when()}.`);
  assert.doesNotMatch(text(b), re(TOP));
  assert.equal(find(b, (e) => e.localName === "a").length, 0);
  assert.equal(find(b, (e) => e.localName === "fluent-button").length, 0, "lifting here changes nothing: no button");
});

test("<base-room-protect>: a re-read that fails after the change: an error, no claimed state; Try again reads once more", async () => {
  resetFocus();
  let sent = false, broken = false;
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: () => (broken ? { status: 500, body: { error_id: "internal" } } : sent ? none() : own()),
    [`POST /v1/rooms/${R}/unprotect`]: () => { sent = true; broken = true; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  assert.equal(b.hidden, false);
  const err = find(b, (e) => e.getAttribute("role") === "alert")[0];
  assert.equal(text(err), "The change was made, but the room could not be read again.");
  assert.equal(document.activeElement, err);
  assert.doesNotMatch(text(b), /no longer write-protected|since/);
  assert.deepEqual(find(b, (e) => e.localName === "fluent-button").map(text), ["Try again"], "only reading again is offered");
  assert.equal(text(live(b)), "", "nothing wrong said");
  assert.deepEqual(events, ["i3cm-changed", null]);
  // read again while it still fails: the error stays (the same node), with the focus
  click(button(b, "Try again"));
  await settled();
  assert.equal(find(b, (e) => e.getAttribute("role") === "alert")[0], err);
  assert.equal(document.activeElement, err);
  // now it works: the new state is shown and said, the focus on the button now offered
  broken = false;
  click(button(b, "Try again"));
  await settled();
  assert.equal(find(b, (e) => e.getAttribute("role") === "alert").length, 0);
  assert.equal(text(byFocus(b, "line")), "The room is no longer write-protected.");
  assert.equal(document.activeElement, button(b, "Protect room"));
  assert.equal(text(live(b)), "The room is no longer write-protected.");
  assert.deepEqual(events, ["i3cm-changed", null], "no further change claimed");
});

test("<base-room-protect>: a load from outside overtaking the re-read: said and focused only after a read that worked", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    [`GET /v1/rooms/${R}`]: async () => { if (sent) await gate; return sent ? { status: 400, body: { error_id: "room.unknown" } } : own(); },
    [`POST /v1/rooms/${R}/unprotect`]: () => { sent = true; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settle(); await settle();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.equal(b.hidden, true, "the room cannot be asked about any more: nothing shown");
  assert.equal(text(live(b)), "", "nothing said");
  assert.notEqual(document.activeElement?.getAttribute?.("data-focus"), "line");
});

test("<base-room-protect>: a load from outside overtaking the re-read with the room still protected: no claim it is not", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    // the change was undone meanwhile (another block protected the room again)
    [`GET /v1/rooms/${R}`]: async () => { if (sent) await gate; return own(); },
    [`POST /v1/rooms/${R}/unprotect`]: () => { sent = true; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settle(); await settle();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.doesNotMatch(text(b), /no longer/);
  assert.doesNotMatch(text(live(b)), /no longer/);
  assert.match(text(live(b)), /^This room has been write-protected since /);
  assert.equal(document.activeElement, button(b, "Remove protection"));
});

test("<base-room-protect>: inherited from a readable room without a title: no id anywhere, not called unreadable", async () => {
  resetFocus();
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(false),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: { body: { id: TOP, types: [{ type: "base:Room", implied: false }] } },
  });
  await b.load();
  assert.equal(text(byFocus(b, "line")), `🔒 Write-protected by a room above since ${when()}.`);
  click(button(b, "Remove protection of the room above"));
  const q = byFocus(b, "question");
  assert.equal(text(find(q, (e) => e.getAttribute("id") === q.getAttribute("aria-labelledby"))[0]), "Remove the protection of the room above?");
  assert.match(text(find(q, (e) => e.getAttribute("id") === q.getAttribute("aria-describedby"))[0]), /^This removes the write protection that the room above gives/);
  assert.doesNotMatch(text(b), re(TOP), "no id");
  assert.doesNotMatch(text(b), /cannot read/);
});

test("<base-room-protect>: a protecting room that cannot be read but may be unprotected: no id in the button or the question", async () => {
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(false),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: { status: 404, body: { error_id: "object.not_found" } },
  });
  await b.load();
  assert.match(text(byFocus(b, "line")), /^🔒 Write-protected by a room above that you cannot read, since /);
  click(button(b, "Remove protection of the room above"));
  assert.ok(byFocus(b, "question"));
  assert.doesNotMatch(text(b), re(TOP));
});

test("<base-room-protect>: Cancel and Escape give the focus back to the button that asked, also with Protect this room itself before it", async () => {
  resetFocus();
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(true),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
  });
  await b.load();
  assert.ok(button(b, "Protect this room itself"));
  const lift = () => button(b, "Remove protection of Top room");
  click(lift());
  click(byFocus(b, "cancel"));
  assert.equal(document.activeElement, lift(), "Cancel: back on the button that asked");
  click(lift());
  byFocus(b, "question").dispatchEvent({ type: "keydown", key: "Escape" });
  assert.equal(document.activeElement, lift(), "Escape: likewise");
});

test("<base-room-protect>: two blocks of the same room have ids of their own", async () => {
  const routes = { [`GET /v1/rooms/${R}`]: inherited(true), [`GET /v1/rooms/${TOP}`]: TOP_ROOM, [`GET /v1/objects/${TOP}`]: TOP_OBJECT };
  const { b: one } = block(routes), { b: two } = block(routes);
  await one.load(); await two.load();
  click(button(one, "Remove protection of Top room"));
  click(button(two, "Remove protection of Top room"));
  const ids = (x) => find(x, (e) => e.getAttribute("id")).map((e) => e.getAttribute("id"));
  assert.equal(ids(one).length, 3, "the note, the question, its sentence");
  for (const id of ids(one)) assert.ok(!ids(two).includes(id), `${id} only once`);
  for (const x of [one, two]) for (const e of find(x, (e) => e.getAttribute("aria-describedby") || e.getAttribute("aria-labelledby"))) {
    for (const ref of [e.getAttribute("aria-describedby"), e.getAttribute("aria-labelledby")].filter(Boolean)) assert.ok(ids(x).includes(ref), "refers inside its own block");
  }
});

test("<base-room-protect>: after a refusal the room is read again; the refusal stays and the state shown is the new one; the state flipped: the focus on the refusal", async () => {
  resetFocus();
  let reads = 0;
  const { b } = block({
    // someone else protected the room meanwhile: the refusal is why, the new state shows it
    [`GET /v1/rooms/${R}`]: () => (++reads === 1 ? none() : own()),
    [`POST /v1/rooms/${R}/protect`]: { status: 403, body: { error_id: "rights.denied", description: "not allowed" } },
  });
  await b.load();
  click(button(b, "Protect room"));
  await settled();
  assert.equal(reads, 2, "read again after the refusal");
  assert.match(text(find(b, (e) => e.getAttribute("role") === "alert")[0]), /rights\.denied/);
  assert.match(text(byFocus(b, "line")), /^🔒 This room has been write-protected since /);
  // the button in the place of the one pressed does the opposite now: a second Enter must not remove the protection
  assert.ok(button(b, "Remove protection"));
  assert.equal(document.activeElement, byFocus(b, "error"), "the focus on the refusal, not on the opposite action");
});

test("<base-room-protect>: a load from outside overtaking the re-read after a refusal, the state flipped: the focus on the line, not lost", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    // someone else protected the room meanwhile; another block's load clears the refusal
    [`GET /v1/rooms/${R}`]: async () => { if (sent) { await gate; return own(); } return none(); },
    [`POST /v1/rooms/${R}/protect`]: () => { sent = true; return { status: 403, body: { error_id: "rights.denied", description: "not allowed" } }; },
  });
  await b.load();
  click(button(b, "Protect room"));
  await settled();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.ok(button(b, "Remove protection"));
  assert.equal(document.activeElement, byFocus(b, "line"), "the line takes the focus, not the opposite action");
});

test("<base-room-protect>: a refused removal overtaken by a load from outside that finds the room unprotected: the line says so and takes the focus", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    // someone else removed the protection meanwhile; another block's load clears the refusal
    [`GET /v1/rooms/${R}`]: async () => { if (sent) { await gate; return none(); } return own(); },
    [`POST /v1/rooms/${R}/unprotect`]: () => { sent = true; return { status: 403, body: { error_id: "rights.denied", description: "not allowed" } }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.ok(button(b, "Protect room"));
  const line = byFocus(b, "line");
  assert.equal(text(line), "The room is no longer write-protected.");
  assert.equal(document.activeElement, line, "the focus on the line, not lost");
});

test("<base-room-protect>: a refused protect overtaken by a load that finds the room unprotected and no right: no claim it is no longer protected", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    // the right was revoked meanwhile; another block's load clears the refusal
    [`GET /v1/rooms/${R}`]: async () => { if (sent) { await gate; return none(false); } return none(); },
    [`POST /v1/rooms/${R}/protect`]: () => { sent = true; return { status: 403, body: { error_id: "rights.denied", description: "not allowed" } }; },
  });
  await b.load();
  click(button(b, "Protect room"));
  await settled();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.ok(!/no longer/.test(text(b)), "never protected: nothing claims it is no longer");
});

test("<base-room-protect>: a refusal is shown at once, before the room is read again", async () => {
  resetFocus();
  let sent = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    [`GET /v1/rooms/${R}`]: async () => { if (sent) await gate; return own(); },
    [`POST /v1/rooms/${R}/unprotect`]: () => { sent = true; return { status: 403, body: { error_id: "rights.denied", description: "not allowed" } }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  const err = find(b, (e) => e.getAttribute("role") === "alert")[0];
  assert.match(text(err), /rights\.denied: not allowed/, "shown while the re-read still runs");
  assert.equal(button(b, "Remove protection").getAttribute("disabled"), "", "the buttons wait for the re-read");
  release();
  await settled();
  assert.equal(find(b, (e) => e.getAttribute("role") === "alert")[0], err, "the same node: not said twice");
  assert.equal(document.activeElement, button(b, "Remove protection"), "the same action still offered: the focus back on it");
});

test("<base-room-protect>: a refusal inside the confirmation when the protection above is gone meanwhile: the question closes, the focus on the refusal", async () => {
  resetFocus();
  let reads = 0;
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (++reads === 1 ? inherited(true) : none(true)),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${TOP}/unprotect`]: { status: 409, body: { error_id: "room.not_protected", description: "already lifted" } },
  });
  await b.load();
  click(button(b, "Remove protection of Top room"));
  click(byFocus(b, "confirm"));
  await settled();
  assert.equal(byFocus(b, "question"), undefined, "the action asked about is no longer offered");
  assert.ok(button(b, "Protect room"), "the opposite action in its place");
  const err = find(b, (e) => e.getAttribute("role") === "alert")[0];
  assert.match(text(err), /room\.not_protected/);
  assert.equal(document.activeElement, err);
});

test("<base-room-protect>: the live region is cleared by a load and when an action is sent", async () => {
  resetFocus();
  let state = "own", release = null;
  const { b } = block({
    [`GET /v1/rooms/${R}`]: () => (state === "own" ? own() : none()),
    [`POST /v1/rooms/${R}/unprotect`]: () => { state = "none"; return { body: {} }; },
    [`POST /v1/rooms/${R}/protect`]: async () => { await new Promise((r) => (release = r)); state = "own"; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  assert.equal(text(live(b)), "The room is no longer write-protected.");
  click(button(b, "Protect room"));
  await settle();
  assert.equal(text(live(b)), "", "cleared when sent");
  release();
  await settled();
  assert.match(text(live(b)), /^This room has been write-protected since /);
  await b.load();
  assert.equal(text(live(b)), "", "cleared by a load");
});

test("<base-room-protect>: a load from outside overtaking the re-read after lifting from above, no right here: the line stays and takes the focus", async () => {
  resetFocus();
  let lifted = false, release;
  const gate = new Promise((r) => (release = r));
  const { b } = block({
    [`GET /v1/rooms/${R}`]: async () => { if (lifted) { await gate; return none(false); } return inherited(false); },
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${TOP}/unprotect`]: () => { lifted = true; return { body: {} }; },
  });
  await b.load();
  click(button(b, "Remove protection of Top room"));
  click(byFocus(b, "confirm"));
  await settle(); await settle();
  const outside = b.load();
  release();
  await outside; await settled();
  assert.equal(b.hidden, false, "the block stays");
  const line = byFocus(b, "line");
  assert.equal(text(line), "The room is no longer write-protected.");
  assert.equal(document.activeElement, line, "the focus on the line, not lost");
});

test("<base-room-protect>: a refusal is shown with the server's text, role alert; the button stays and keeps the focus", async () => {
  resetFocus();
  const { b, events } = block({
    [`GET /v1/rooms/${R}`]: own(),
    [`POST /v1/rooms/${R}/unprotect`]: { status: 403, body: { error_id: "rights.denied", description: "not allowed" } },
  });
  await b.load();
  click(button(b, "Remove protection"));
  await settled();
  const err = find(b, (e) => e.getAttribute("role") === "alert")[0];
  assert.ok(err);
  assert.match(text(err), /rights\.denied: not allowed/);
  const again = button(b, "Remove protection");
  assert.equal(again.getAttribute("disabled"), null);
  assert.equal(document.activeElement, again);
  assert.deepEqual(events, [], "nothing changed: no event");
  // a read from outside clears the refusal
  await b.load();
  assert.equal(find(b, (e) => e.getAttribute("role") === "alert").length, 0);
});

test("<base-room-protect>: a refusal inside the confirmation stays there with the focus; a read from outside closes the question", async () => {
  resetFocus();
  const { b } = block({
    [`GET /v1/rooms/${R}`]: inherited(false),
    [`GET /v1/rooms/${TOP}`]: TOP_ROOM,
    [`GET /v1/objects/${TOP}`]: TOP_OBJECT,
    [`POST /v1/rooms/${TOP}/unprotect`]: { status: 403, body: { error_id: "room.root_fixed", description: "the root stays" } },
  });
  await b.load();
  click(button(b, "Remove protection of Top room"));
  click(byFocus(b, "confirm"));
  await settled();
  const q = byFocus(b, "question");
  assert.ok(q, "the question stays open");
  const err = find(q, (e) => e.getAttribute("role") === "alert")[0];
  assert.match(text(err), /room\.root_fixed: the root stays/);
  assert.equal(document.activeElement, byFocus(b, "confirm"), "the focus stays in the confirmation");
  assert.ok(q.contains(document.activeElement));
  await b.load();
  assert.equal(byFocus(b, "question"), undefined);
  assert.equal(find(b, (e) => e.getAttribute("role") === "alert").length, 0);
});

test("<base-room-protect>: disabled (a form is open): the buttons do not work", async () => {
  const { b } = block({ [`GET /v1/rooms/${R}`]: own() });
  await b.load();
  b.disabled = true;
  assert.equal(button(b, "Remove protection").getAttribute("disabled"), "");
  await b.act(b.actions[0]);
  assert.equal(b.api.calls.filter((c) => c.method === "POST").length, 0);
  b.disabled = false;
  assert.equal(button(b, "Remove protection").getAttribute("disabled"), null);
});

test("<base-room-protect>: German texts through t", async () => {
  const { b } = block({ [`GET /v1/rooms/${R}`]: own() });
  b.t = de;
  await b.load();
  assert.match(text(b), /^🔒 Dieser Raum ist seit .+ schreibgeschützt\./);
  assert.ok(button(b, "Schutz aufheben"));
});

test("the frame: the block in the Details of a room, the marks in the trees, no new showing of the node after a change", () => {
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(frame, /return el\("div", \{\}, guarded\.box, box, protection\.box, seats\.box\);/);
  assert.match(frame, /typesOfObject\(o\)\.some\(\(t\) => rooms\.has\(t\)\)/, "module room types count in the Details");
  assert.match(frame, /catalogOnce\(\)\.then\(roomTypes/);
  assert.match(frame, /roomMarks\.mark\(item, entry\);/);
  assert.match(frame, /querySelectorAll\("base-room-seats, base-room-protect, base-protected-by"\)/);
  assert.match(frame, /protection\.disabled\(true\)/, "no change of the protection while a form is open");
  // the frame's listener: the protection is handled before the early returns, and the tree is not read again
  const h = frame.slice(frame.indexOf('document.addEventListener("i3cm-changed"'));
  const branch = h.indexOf('source?.localName === "base-room-protect"');
  assert.ok(branch > 0 && branch < h.indexOf('if (!$("#page").hidden) return;') && branch < h.indexOf("treeAfterWrite(aspect, entry)"));
  assert.match(frame, /if \(from === "base-room-protect" \|\| from === "base-room-seats"\) return;/, "the pane of <base-aspect-tree> leaves both alone");
  assert.match(frame, /function remarkRooms\(\) \{ roomMarks\.remark\(document\.querySelectorAll\("fluent-tree-item"\)\); \}/, "every tree, also those of pages");
  assert.match(frame, /Promise\.all\(items\.map\(refreshItem\)\)\.then\(remarkRooms\)/, "after the pause of treeAfterWrite, once the entries are matched");
  assert.match(frame, /Promise\.all\(plan\.reload\.map\(refreshItem\)\)\.then\(remarkRooms\)/, "after an operation's done, once the entries are matched");
  assert.match(frame, /Promise\.all\(refreshes\)\.then\(remarkRooms\)/, "after a delete, once the entries are matched");
  assert.match(frame, /if \(moved && e\.id\) \{ roomMarks\.drop\(e\.id\); roomMarks\.mark\(c\); \}/, "an entry matched again is read again only when it changed");
  assert.match(frame, /if \(underCollapsed\(item\)\) roomMarks\.defer\(item\); else roomMarks\.mark\(item\);/, "a stale lock under a collapsed entry is marked once shown");
  assert.match(frame, /for \(const b of document\.querySelectorAll\("base-room-protect"\)\) if \(b !== source\)/, "the other blocks read themselves again");
  assert.match(frame, /detailsChanged\?\.\(\);/, "the Details tab reads Edit and Delete again");
  assert.match(frame, /editBtn\.hidden = !offersEdit\(o\)/);
  assert.match(frame, /for \(const b of \$\("#summary"\)\.querySelectorAll\("base-room-protect"\)\) b\.disabled = true;/, "a template block is off while a form is open");
  assert.match(frame, /if \(entry\.id\) remarkRoom\(entry\.id\);/, "the room chosen is read again");
  assert.match(frame, /roomMarks\.reveal\(item\.querySelectorAll\("fluent-tree-item"\)\)/, "marked on expand");
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  assert.match(html, /\.protect-mark \{ pointer-events: none; \}/, "a click on the lock in the frame's tree reaches the entry");
  assert.doesNotMatch(frame, /class: "protect-mark", title/, "no tooltip where the lock takes no clicks");
  const folder = readFileSync(new URL("../components/folder.js", import.meta.url), "utf8");
  assert.match(folder, /features\.has\(PROTECT_FEATURE\)/);
  assert.match(folder, /class: "bf-lock" \}, el\("span", \{ "aria-hidden": "true", title: T\("write-protected"\) \}/, "the folder tree keeps the tooltip on the glyph, which is not read (the text is said once)");
});

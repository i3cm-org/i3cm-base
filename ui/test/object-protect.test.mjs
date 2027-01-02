// Objects a protected room keeps from being written: `protectedBy` of the object's answer, the line
// <base-protected-by> in the Details tab, and the link to the protecting room under a refusal
// `room.protected` (lib/room-protect.js, components/room-protect.js).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { protectedByOf, protectedRoomOf, objectStatusKey, unreadable, ProtectedLineGate } from "../lib/room-protect.js";
import { PROTECT_DE } from "../lib/texts-de.js";
import { ApiError } from "../lib/api-error.js";
import { fakeApi, installDom } from "../lib/testing.js";

const O = "33333333-3333-4333-8333-333333333333", TOP = "22222222-2222-4222-8222-222222222222";
const AT = "2026-12-01T09:30:00Z";
const de = (en) => PROTECT_DE[en] ?? en;
const re = (id) => new RegExp(id, "i");

test("protectedByOf: only the field of the answer; absent, empty or not a string is none", () => {
  assert.equal(protectedByOf({ id: O, protectedBy: TOP }), TOP);
  assert.equal(protectedByOf({ id: O }), null, "a kernel without the feature, or an object not write-protected");
  assert.equal(protectedByOf({ id: O, protectedBy: "" }), null);
  assert.equal(protectedByOf({ id: O, protectedBy: null }), null);
  assert.equal(protectedByOf({ id: O, placements: [{ room: TOP, protected: true }] }), null, "never worked out from placements");
  assert.equal(protectedByOf(null), null);
});

test("protectedRoomOf: params.room of a refusal room.protected only", () => {
  assert.equal(protectedRoomOf(new ApiError(403, { error_id: "room.protected", params: { room: TOP, art: "write" } })), TOP);
  assert.equal(protectedRoomOf(new ApiError(403, { error_id: "room.protected", params: {} })), null);
  assert.equal(protectedRoomOf(new ApiError(403, { error_id: "access.denied", params: { room: TOP } })), null);
  assert.equal(protectedRoomOf(null), null);
  const e = new ApiError(403, { error_id: "room.protected", params: { room: TOP } });
  assert.equal(protectedRoomOf(e, TOP.toUpperCase()), null, "the object at hand is the room: no link to where the person is");
  assert.equal(protectedRoomOf(e, O), TOP);
});

test("unreadable: only 403 and 404 mean a room one cannot read", () => {
  assert.equal(unreadable(new ApiError(403, {})), true);
  assert.equal(unreadable(new ApiError(404, {})), true);
  assert.equal(unreadable(new ApiError(500, {})), false);
  assert.equal(unreadable(new ApiError(502, {})), false);
  assert.equal(unreadable(new TypeError("network failure")), false);
  assert.equal(unreadable(new SyntaxError("not JSON")), false);
});

test("ProtectedLineGate: nothing before the types are known, never for a room, the latest answer, nothing without the field, gone when it goes", () => {
  const run = (steps) => { const out = []; const g = new ProtectedLineGate((r) => out.push(r)); for (const [k, v] of steps) g[k](v); return { out, g }; };
  const by = (room) => ({ id: O, ...(room ? { protectedBy: room } : {}) });
  const OTHER = "44444444-4444-4444-8444-444444444444";
  assert.deepEqual(run([["object", by(TOP)]]).out, [], "types not known yet: nothing");
  assert.deepEqual(run([["object", by(TOP)], ["types", false]]).out, [TOP]);
  assert.deepEqual(run([["types", false], ["object", by(TOP)]]).out, [TOP], "either order");
  assert.deepEqual(run([["object", by(TOP)], ["types", true]]).out, [], "a room has its block");
  assert.deepEqual(run([["object", by(TOP)], ["types", true], ["object", by(OTHER)]]).out, []);
  assert.deepEqual(run([["object", by(TOP)], ["object", by(OTHER)], ["types", false]]).out, [OTHER], "the latest answer counts");
  assert.deepEqual(run([["object", by(null)], ["types", false], ["object", by(null)]]).out, [], "without the field: nothing, so nothing is read");
  const { out, g } = run([["types", false], ["object", by(TOP)], ["object", by(OTHER)], ["object", by(null)], ["object", by(null)]]);
  assert.deepEqual(out, [TOP, OTHER, null], "follows the answers; the field gone takes the line away once");
  assert.equal(g.shown, null);
  assert.deepEqual(run([["types", false], ["object", by(TOP)], ["object", by(TOP)]]).out, [TOP, TOP], "read again: the same room is read again (its time may have changed)");
  // the first answer arrives after a newer re-read: the newer one stays
  assert.deepEqual(run([["object", by(OTHER)], ["first", by(TOP)], ["types", false]]).out, [OTHER], "the first answer, late, does not override");
  assert.deepEqual(run([["types", false], ["object", by(null)], ["first", by(TOP)]]).out, [], "a newer answer without the field stays");
  assert.deepEqual(run([["types", false], ["object", by(OTHER)], ["first", by(TOP)]]).out, [OTHER]);
  assert.deepEqual(run([["first", by(TOP)], ["types", false]]).out, [TOP], "the first answer when it is the only one");
});

test("objectStatusKey: titled, untitled, unreadable; with and without the time; under a refusal never the time", () => {
  assert.equal(objectStatusKey({ at: AT }), "Write-protected by the room {room} since {time}.");
  assert.equal(objectStatusKey({}), "Write-protected by the room {room}.");
  assert.equal(objectStatusKey({ at: AT, titled: false }), "Write-protected by a room since {time}.");
  assert.equal(objectStatusKey({ titled: false }), "Write-protected by a room.");
  assert.equal(objectStatusKey({ at: AT, readable: false }), "Write-protected by a room you cannot read, since {time}.");
  assert.equal(objectStatusKey({ readable: false }), "Write-protected by a room you cannot read.");
  assert.equal(objectStatusKey({ at: AT, refusal: true }), "Write-protected by the room {room}.");
});

test("every line of an object has a German entry, in the du form", () => {
  const keys = new Set();
  for (const at of [AT, null]) for (const readable of [true, false]) for (const titled of [true, false]) keys.add(objectStatusKey({ at, readable, titled }));
  assert.equal(keys.size, 6);
  for (const k of keys) assert.ok(PROTECT_DE[k], `German for: ${k}`);
  assert.equal(de("Write-protected by the room {room}."), "Schreibgeschützt durch den Raum {room}.");
  assert.equal(de("Write-protected by the room {room} since {time}."), "Schreibgeschützt durch den Raum {room} seit {time}.");
  assert.equal(de("Write-protected by a room you cannot read."), "Schreibgeschützt durch einen Raum, den du nicht lesen kannst.");
});

// ---- the line ----
installDom();
globalThis.document.addEventListener ??= () => {};
const { BaseProtectedBy, protectedRefusal } = await import("../components/room-protect.js");

const text = (e) => (e == null ? "" : typeof e !== "object" ? String(e) : e.children?.length ? e.children.map(text).join("") : e.textContent ?? "");
const find = (root, pred) => { const out = []; const walk = (e) => { for (const c of e.children ?? []) if (typeof c === "object") { if (pred(c)) out.push(c); walk(c); } }; walk(root); return out; };
const links = (root) => find(root, (e) => e.localName === "a");
const when = () => new Date(AT).toLocaleString("en");
const roomObj = (name) => ({ body: { id: TOP, displayName: `Room ${name}`, types: [{ type: "base:Room" }], parts: [{ type: "base:Room", attributes: { kind: null } }, { type: "base:Structure", attributes: { name } }] } });
const roomProt = { body: { id: TOP, protected: true, protectedAt: AT, protectedBy: TOP } };
const denied = { status: 404, body: { error_id: "object.not_found" } };

function line(routes, room = TOP) {
  const b = document.createElement("base-protected-by");
  b.setAttribute("room", room);
  b.lang = "en";
  b.api = fakeApi(routes);
  return b;
}

test("<base-protected-by>: a readable room: its name as a link to its object, since when; no id in the text; not a live region", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: roomObj("Archive"), [`GET /v1/rooms/${TOP}`]: roomProt });
  assert.ok(b instanceof BaseProtectedBy);
  await b.load();
  assert.equal(text(b), `🔒 Write-protected by the room Archive since ${when()}.`);
  assert.equal(b.statusText(), `Write-protected by the room Archive since ${when()}.`);
  const [a] = links(b);
  assert.equal(a.getAttribute("href"), `#a=_id&n=o:${TOP}`, "the same link form as the room block");
  assert.equal(text(a), "Archive", "the name (part base:Structure), not the display name \"Room …\"");
  assert.doesNotMatch(text(b), re(TOP));
  assert.equal(find(b, (e) => e.getAttribute("role") === "status" || e.hasAttribute("aria-live")).length, 0);
  assert.equal(find(b, (e) => e.localName === "fluent-button").length, 0, "no buttons: the protection is changed on the room's page");
  assert.equal(find(b, (e) => ["p", "div"].includes(e.localName)).length, 0, "inline content: it may stand in a span");
  assert.deepEqual(b.api.calls.map((c) => c.path).sort(), [`/v1/objects/${TOP}`, `/v1/rooms/${TOP}`], "one read of each, no more");
});

test("<base-protected-by>: without a known time the line names none", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: roomObj("Archive"), [`GET /v1/rooms/${TOP}`]: denied });
  await b.load();
  assert.equal(text(b), "🔒 Write-protected by the room Archive.");
});

test("<base-protected-by>: a room one cannot read: its own text, no link, never the id", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: denied, [`GET /v1/rooms/${TOP}`]: { status: 400, body: { error_id: "room.unknown" } } });
  await b.load();
  assert.equal(text(b), "🔒 Write-protected by a room you cannot read.");
  assert.equal(links(b).length, 0);
  assert.doesNotMatch(text(b), re(TOP));
  assert.deepEqual(b.state, { room: TOP, readable: false, title: null, at: null });
});

test("<base-protected-by>: a read of the room's object failing otherwise (5xx, no answer): a room, with the time, not called unreadable", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: { status: 503, body: { error_id: "server.unavailable" } }, [`GET /v1/rooms/${TOP}`]: roomProt });
  await b.load();
  assert.equal(text(b), `🔒 Write-protected by a room since ${when()}.`);
  assert.equal(links(b).length, 0);
  assert.doesNotMatch(text(b), re(TOP));
  const n = line({ [`GET /v1/objects/${TOP}`]: () => { throw new TypeError("network failure"); }, [`GET /v1/rooms/${TOP}`]: denied });
  n.t = de;
  await n.load();
  assert.equal(text(n), "🔒 Schreibgeschützt durch einen Raum.");
  const r = protectedRefusal(refusal(), { api: fakeApi({ [`GET /v1/objects/${TOP}`]: { status: 500, body: {} } }) });
  await r.load();
  assert.equal(r.hidden, true, "under a refusal: no link to give, nothing shown");
  assert.equal(text(r), "");
});

test("<base-protected-by>: a readable room without a title (its name is its id): a room, no id, not called unreadable", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: { body: { id: TOP, displayName: TOP, parts: [{ type: "base:Structure", attributes: { name: TOP } }] } }, [`GET /v1/rooms/${TOP}`]: roomProt });
  await b.load();
  assert.equal(text(b), `🔒 Write-protected by a room since ${when()}.`);
  assert.equal(links(b).length, 0);
  assert.doesNotMatch(text(b), re(TOP));
});

test("<base-protected-by>: German through t", async () => {
  const b = line({ [`GET /v1/objects/${TOP}`]: roomObj("Archiv"), [`GET /v1/rooms/${TOP}`]: roomProt });
  b.t = de; b.lang = "de";
  await b.load();
  assert.equal(text(b), `🔒 Schreibgeschützt durch den Raum Archiv seit ${new Date(AT).toLocaleString("de")}.`);
  const u = line({ [`GET /v1/objects/${TOP}`]: denied, [`GET /v1/rooms/${TOP}`]: denied });
  u.t = de;
  await u.load();
  assert.equal(text(u), "🔒 Schreibgeschützt durch einen Raum, den du nicht lesen kannst.");
});

test("<base-protected-by>: the object read again: another room is read and shown; none takes the line away", async () => {
  const OTHER = "44444444-4444-4444-8444-444444444444";
  const b = line({ [`GET /v1/objects/${TOP}`]: roomObj("Archive"), [`GET /v1/rooms/${TOP}`]: roomProt,
    [`GET /v1/objects/${OTHER}`]: { body: { id: OTHER, parts: [{ type: "base:Structure", attributes: { name: "Vault" } }] } } });
  await b.load();
  await b.show(OTHER);
  assert.equal(text(b), "🔒 Write-protected by the room Vault.");
  assert.equal(links(b)[0].getAttribute("href"), `#a=_id&n=o:${OTHER}`);
  await b.show(null);
  assert.equal(b.hidden, true);
  assert.equal(text(b), "");
  assert.equal(b.state, null);
});

test("<base-protected-by>: show(another room): the old room is neither named nor linked while the new one is read; the same room keeps its line", async () => {
  const OTHER = "44444444-4444-4444-8444-444444444444";
  let release;
  const slow = new Promise((r) => { release = r; });
  const b = line({ [`GET /v1/objects/${TOP}`]: roomObj("Archive"), [`GET /v1/rooms/${TOP}`]: denied,
    [`GET /v1/objects/${OTHER}`]: async () => { await slow; return { body: { id: OTHER, parts: [{ type: "base:Structure", attributes: { name: "Vault" } }] } }; },
    [`GET /v1/rooms/${OTHER}`]: denied });
  await b.load();
  const again = b.show(TOP);
  assert.equal(text(b), "🔒 Write-protected by the room Archive.", "a re-read of the same room keeps the line");
  await again;
  const next = b.show(OTHER);
  assert.equal(b.hidden, true);
  assert.doesNotMatch(text(b), /Archive/);
  assert.equal(links(b).length, 0);
  release();
  await next;
  assert.equal(text(b), "🔒 Write-protected by the room Vault.");
});

test("<base-protected-by>: an older read answering after a newer one is dropped", async () => {
  let release;
  const slow = new Promise((r) => { release = r; });
  const OTHER = "44444444-4444-4444-8444-444444444444";
  const b = line({ [`GET /v1/objects/${TOP}`]: async () => { await slow; return roomObj("Archive"); }, [`GET /v1/rooms/${TOP}`]: denied,
    [`GET /v1/objects/${OTHER}`]: { body: { id: OTHER, parts: [{ type: "base:Structure", attributes: { name: "Vault" } }] } }, [`GET /v1/rooms/${OTHER}`]: denied });
  const first = b.load();
  await b.show(OTHER);
  release();
  await first;
  assert.equal(text(b), "🔒 Write-protected by the room Vault.");
});

// ---- refusals ----
const refusal = (room = TOP) => new ApiError(403, { error_id: "room.protected", description: "The room is write-protected.", hint: "Ask someone who may remove the protection.", params: { room, art: "write" } });

test("protectedRefusal: a link to the protecting room, without the time, only its object is read", async () => {
  const api = fakeApi({ [`GET /v1/objects/${TOP}`]: roomObj("Archive") });
  const b = protectedRefusal(refusal(), { api, lang: "en" });
  assert.equal(b.refusal, true);
  await b.load();
  assert.equal(text(b), "🔒 Write-protected by the room Archive.");
  assert.equal(links(b)[0].getAttribute("href"), `#a=_id&n=o:${TOP}`);
  assert.deepEqual(api.calls.map((c) => c.path), [`/v1/objects/${TOP}`]);
  assert.doesNotMatch(text(b), re(TOP));
});

test("protectedRefusal: hidden until it has something to show; none for the object at hand", async () => {
  const api = fakeApi({ [`GET /v1/objects/${TOP}`]: roomObj("Archive") });
  const b = protectedRefusal(refusal(), { api });
  assert.equal(b.hidden, true, "no margin, no empty line while the room is read");
  await b.load();
  assert.equal(b.hidden, false);
  assert.equal(protectedRefusal(refusal(), { api, self: TOP }), null, "a protected room written from its own page");
  assert.ok(protectedRefusal(refusal(), { api, self: O }));
});

test("protectedRefusal: a room one cannot read adds nothing (the refusal says the rest); other failures none", async () => {
  const b = protectedRefusal(refusal(), { api: fakeApi({}), t: de });
  await b.load();
  assert.equal(b.hidden, true);
  assert.equal(text(b), "");
  assert.equal(b.statusText(), null);
  assert.equal(protectedRefusal(new ApiError(403, { error_id: "access.denied" }), { api: fakeApi({}) }), null);
  assert.equal(protectedRefusal(new ApiError(403, { error_id: "room.protected", params: {} }), { api: fakeApi({}) }), null);
  assert.equal(protectedRefusal(refusal(), {}), null, "without an api nothing");
});

test("protectedRefusal: German", async () => {
  const b = protectedRefusal(refusal(), { api: fakeApi({ [`GET /v1/objects/${TOP}`]: roomObj("Archiv") }), t: de });
  await b.load();
  assert.equal(text(b), "🔒 Schreibgeschützt durch den Raum Archiv.");
});

// ---- the object form ----
const { BaseObjectForm } = await import("../components/object-form.js");
const def = { type: { name: "notes:Note", attributes: [{ name: "title", vt: { kind: "string" } }] }, references: [] };

test("the object form: a save refused with room.protected keeps the server's text and links the room, the same node across renders", async () => {
  const f = document.createElement("base-object-form");
  assert.ok(f instanceof BaseObjectForm);
  f.api = fakeApi({ "GET /v1/types/notes%3ANote": { body: def }, "GET /v1/objects/o/locks": { body: { locks: [] } },
    "GET /v1/objects/o": { body: { id: "o", _version: 3, parts: [{ type: "notes:Note", attributes: { title: "X" } }], types: [{ type: "notes:Note" }] } },
    "POST /v1/orders": { status: 403, body: refusalBody() },
    [`GET /v1/objects/${TOP}`]: roomObj("Archive") });
  document.connect(f);
  await f.edit("o");
  f.setValue("notes:Note.title", "Y");
  await f.save();
  assert.match(text(f), /The room is write-protected\. — Ask someone who may remove the protection\./, "the kernel's description and hint stay");
  const [b] = find(f, (e) => e.localName === "base-protected-by");
  assert.ok(b, "the link to the room");
  await b.load();
  assert.equal(text(b), "🔒 Write-protected by the room Archive.");
  f.render();
  assert.equal(find(f, (e) => e.localName === "base-protected-by")[0], b, "kept across renders: the room is read once");
  // a new try takes the old link away
  f.api = fakeApi({ "POST /v1/orders": { body: { txn: 4 } } });
  await f.save().catch(() => {});
  assert.equal(find(f, (e) => e.localName === "base-protected-by").length, 0);
});

test("the object form: a protected room saved from its own form gets no link to itself", async () => {
  const f = document.createElement("base-object-form");
  f.api = fakeApi({ [`GET /v1/types/base%3ARoom`]: { body: { type: { name: "base:Room", attributes: [{ name: "name", vt: { kind: "string" } }] }, references: [] } },
    [`GET /v1/objects/${TOP}/locks`]: { body: { locks: [] } },
    [`GET /v1/objects/${TOP}`]: { body: { id: TOP, _version: 2, parts: [{ type: "base:Room", attributes: { name: "Archive" } }], types: [{ type: "base:Room" }] } },
    "POST /v1/orders": { status: 403, body: refusalBody() } });
  document.connect(f);
  await f.edit(TOP);
  f.setValue("base:Room.name", "Vault");
  await f.save();
  assert.match(text(f), /The room is write-protected\./);
  assert.equal(find(f, (e) => e.localName === "base-protected-by").length, 0);
});
function refusalBody() { return { error_id: "room.protected", description: "The room is write-protected.", hint: "Ask someone who may remove the protection.", params: { room: TOP, art: "write" } }; }

// ---- the frame and the folder block ----
test("the frame: the line in the Details only from protectedBy, not for rooms, updated on a re-read; refusals link the room", () => {
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(frame, /return el\("div", \{\}, guarded\.box, box, protection\.box, seats\.box\);/, "at the top of the Details");
  assert.match(frame, /const guarded = protectedBy\(object\);/, "from the answer the Details tab read (no read of its own)");
  assert.match(frame, /const gate = new ProtectedLineGate\(/, "the decision is the tested gate's");
  assert.match(frame, /update: \(o\) => gate\.object\(o\)/);
  assert.match(frame, /gate\.first\(o\); gate\.types\(typesOfObject\(o\)\.some\(\(t\) => rooms\.has\(t\)\)\);/, "module room types count");
  assert.doesNotMatch(frame, /protectedByOf/, "the frame does not decide itself");
  assert.match(frame, /const n = \+\+rereads;/);
  assert.match(frame, /if \(!stale\(\) && n === rereads\) \{ offers\(o\); guarded\.update\(o\); \}/, "an older re-read never wins over a newer one");
  assert.match(frame, /link \? refusalRoom\(e\) : null\);/, "errorView: pages, lists and the rest");
  assert.match(frame, /describeFailure\(e, T\)\),\n\s+refusalRoom\(e, id\),/, "the refusal of a delete, not for the object itself");
  // operations: the link beside the live region, not in it, and cleared at the next run
  const action = frame.slice(frame.indexOf("class BaseAction"), frame.indexOf('customElements.define("base-action"'));
  assert.match(action, /this\.append\(this\.btn, this\.msg, this\.roomLine, this\.out\);/);
  assert.match(action, /this\.msg\.replaceChildren\(errorView\(e, "span", \{ link: false \}\)\);/);
  assert.match(action, /this\.roomLine\.replaceChildren\(refusalRoom\(e, this\.context\?\.id \?\? null\) \?\? ""\);/);
  assert.match(action, /this\.msg\.textContent = "…"; this\.roomLine\.replaceChildren\(\);/, "cleared with the message when it runs, not before a confirmation is answered");
  assert.ok(action.indexOf("this.msg.textContent = \"…\"; this.roomLine.replaceChildren();") > action.indexOf("window.confirm("), "a cancelled confirmation keeps the old error with its link");
  assert.match(frame, /this\.pane\.querySelectorAll\("base-room-seats, base-room-protect, base-protected-by"\)/, "a building block of templates in the aspect tree's pane");
  assert.match(frame, /\$\("#summary"\)\.querySelectorAll\("base-room-seats, base-room-protect, base-protected-by"\)\) Object\.assign/, "and in the node's template");
  const folder = readFileSync(new URL("../components/folder.js", import.meta.url), "utf8");
  assert.match(folder, /this\.#actionRoom = this\.#protectedRoom\(e\);/, "filing and moving in folders");
  assert.match(folder, /this\.#describe\(e\)\),\n\s+this\.#protectedRoom\(e\),/, "the refusal of a delete in a folder");
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  assert.match(html, /base-protected-by \.rp-line \{ overflow-wrap: anywhere; \}/, "wraps on narrow screens");
  assert.match(html, /base-folder \.bf-result \{ display: flex; flex-wrap: wrap;/, "the room line is not squeezed on narrow panes");
  assert.match(html, /\[hidden\] \{ display: none !important; \}/, "hidden wins over display: block (no margin while empty)");
});

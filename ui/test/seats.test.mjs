// Seats of rooms: the rows and actions (lib/seats.js), <base-room-seats> against a fake api, the
// sections of an object, and fields derived from seats in the object form.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import {
  may, seatsAnswer, seatView, holderKind, pickerCandidates, rightText, hiddenHoldersText, needsProfiles, holderPickerType, holderPickerPath, seatRequest, replaceOrder,
  confirmTexts, seatRefusal, seatsAbsent, servingKinds, typesOfObject, roomOfObject, derivedSeats, derivedNote,
  seatGroupIcon, alsoFor, roomsAbove, holderName,
} from "../lib/seats.js";
import { displayNameOf } from "../lib/display-name.js";
import { SEATS_DE } from "../lib/texts-de.js";
import { fieldsOf } from "../lib/forms.js";
import { fakeApi, installDom, settle, resetFocus } from "../lib/testing.js";
import { ApiError } from "../lib/api-error.js";

const de = (en) => SEATS_DE[en] ?? en;
const A = "11111111-1111-4111-8111-111111111111", B = "22222222-2222-4222-8222-222222222222", C = "33333333-3333-4333-8333-333333333333";
const seat = (o = {}) => seatsAnswer({ seats: [{ name: "lead", title: "Lead", profiles: ["manager"], fill: "grant", holders: [], ...o }] }).seats[0];

test("may: only an explicit false says no; absent is unknown and offered", () => {
  assert.equal(may(undefined, "seat"), true);
  assert.equal(may({}, "seat"), true);
  assert.equal(may({ seat: true }, "seat"), true);
  assert.equal(may({ seat: false }, "seat"), false);
  assert.equal(may({ seat: null }, "seat"), true);
});

test("seatsAnswer keeps every declared seat, vacant ones too, and drops what is not shaped", () => {
  const a = seatsAnswer({ kind: "projects:project", kindTitle: "Project room", serves: [{ id: A, title: "X" }, { title: "no id" }], retired: true,
    seats: [{ name: "lead", title: "Lead", single: true, fill: "operation", operation: "projects:setLead", operationTitle: "Set lead", holders: [{ id: B, displayName: "Braun", type: "base:Account" }, { displayName: "no id" }], hiddenHolders: 2, _may: { operation: true } },
      { name: "members", profiles: [{ name: "member", title: "Member", rights: [{ kinds: ["read"] }], assign: "account" }] }, null, { title: "no name" }] });
  assert.equal(a.kind, "projects:project");
  assert.equal(a.module, "projects");
  assert.equal(a.retired, true);
  assert.deepEqual(a.serves, [{ id: A, title: "X" }]);
  assert.deepEqual(a.seats.map((s) => s.name), ["lead", "members"]);
  assert.equal(a.seats[0].holders.length, 1);
  assert.equal(a.seats[0].hiddenHolders, 2);
  assert.equal(a.seats[1].title, "members", "a seat without a title shows its name");
  assert.equal(a.seats[1].fill, "grant");
  assert.equal(a.seats[1].profiles[0].assign, "account");
  assert.deepEqual(seatsAnswer(null).seats, []);
});

test("seatsAnswer reads the kernel's shape: operation as {name, title}, retired per seat, holders with type", () => {
  const a = seatsAnswer({ room: "r1", kind: "projects:project", kindTitle: "Project room", module: "projects", retired: false, serves: [],
    seats: [{ name: "lead", title: "Lead", description: null, profiles: [{ name: "manager", title: "manager", rights: [], assign: "person" }], single: true, fill: "operation",
      operation: { name: "projects:setLead", title: "Set lead" }, retired: false,
      holders: [{ id: A, type: "account", displayName: "Ada", me: true, _may: { unseat: true } }, { id: B, type: "group", title: "Sales", _may: { unseat: false } }, { id: C, type: "account", title: "Bot" }],
      hiddenHolders: 1, _may: { seat: false, unseat: false, operation: true } },
    { name: "free", title: "Free", profiles: [], single: false, fill: "grant", operation: null, retired: true, holders: [], hiddenHolders: 0, _may: { seat: false, unseat: false, operation: false } }] });
  assert.equal(a.room, "r1");
  assert.equal(a.absent, false);
  assert.deepEqual([a.seats[0].operation, a.seats[0].operationTitle], ["projects:setLead", "Set lead"]);
  assert.equal(a.seats[0].description, "", "a seat without a description");
  assert.deepEqual([a.seats[1].operation, a.seats[1].retired], [null, true]);
  const v = seatView(a.seats[0]);
  assert.deepEqual(v.holders.map((h) => [h.kind, h.self, h.leave, h.remove]), [["person", true, true, false], ["group", false, false, "operation"], ["account", false, false, "operation"]]);
  assert.equal(v.fill, null, "a single seat with more holders: nothing to add");
  assert.equal(seatView({ ...a.seats[0], holders: [], hiddenHolders: 0 }).fill.label, "Set lead", "the operation under its title");
  // a retired seat: nothing to add even with _may.seat; others are taken off directly
  const retired = seatView({ ...a.seats[1], _may: { seat: true, unseat: true, operation: true }, holders: [{ id: B, type: "account", displayName: "Bob", _may: { unseat: true } }] });
  assert.deepEqual([retired.fill, retired.operation, retired.replace], [null, null, false]);
  assert.deepEqual(retired.holders.map((h) => [h.remove, h.leave]), [["grant", false]]);
  // the kind of a holder: a person's account, an agent's account, a group
  assert.deepEqual([{ type: "account", displayName: "Ada" }, { type: "account", title: "Bot" }, { type: "group", title: "Sales" }].map(holderKind), ["person", "account", "group"]);
  // a room without a kind, or of a module that is not active: no section
  assert.equal(seatsAnswer({ room: "r1", kind: null, seats: [] }).absent, true);
  assert.equal(seatsAnswer({ room: "r1", kind: "old:box", kindTitle: null, module: "old", seats: [], unknownKind: true }).absent, true);
});

test("holders: names, the hidden-holders line with singular, vacant only without any holder", () => {
  assert.equal(hiddenHoldersText(0), null);
  assert.equal(hiddenHoldersText(1), "and 1 more you cannot read");
  assert.equal(hiddenHoldersText(3, de), "und 3 weitere, für dich nicht lesbar");
  assert.equal(hiddenHoldersText(1, de), "und 1 weiterer, für dich nicht lesbar");
  assert.equal(seatView(seat()).vacant, true);
  const hiddenOnly = seatView(seat({ hiddenHolders: 1 }));
  assert.equal(hiddenOnly.vacant, false, "a hidden holder is not vacant");
  assert.equal(hiddenOnly.hidden, "and 1 more you cannot read");
  const v = seatView(seat({ holders: [{ id: A, displayName: "Group X", type: "base:Group" }, { id: B, title: "Ada", types: [{ type: "base:Account" }] }] }));
  assert.deepEqual(v.holders.map((h) => [h.name, h.kind]), [["Group X", "group"], ["Ada", "account"]]);
  assert.equal(v.vacant, false);
  // a holder the answer names only by its id has no name (the block shows a text for that)
  assert.equal(holderName({ id: A, type: "account" }), null);
  assert.deepEqual(seatView(seat({ holders: [{ id: A, type: "account" }] })).holders.map((h) => h.name), [null]);
  // nor by its own id or a UUID given as its name
  assert.equal(holderName({ id: A, displayName: A }), null, "the own id is no name");
  assert.equal(holderName({ id: A, title: B.toUpperCase() }), null, "a UUID is no name");
  assert.equal(holderName({ id: "h-1", name: "h-1" }), null, "the own id, also when it is no UUID");
  assert.equal(holderName({ id: A, displayName: A, title: "Ada" }), "Ada", "the next text that is a name");
  assert.equal(holderName({ id: A, displayName: `Login ${A}` }), null, "a text containing a UUID is no name, as in the picker");
  assert.equal(holderName({ id: "1", name: "Room 1" }), "Room 1", "a short id rules out only itself");
});

test("fill grant: Fill seat… by _may.seat, Remove per holder by its _may.unseat, Leave seat for myself", () => {
  const v = seatView(seat({ holders: [{ id: A, displayName: "Ada" }, { id: B, displayName: "Bob", _may: { unseat: false } }, { id: C, displayName: "Me" }] }), { me: C });
  assert.equal(v.fill.via, "grant");
  assert.equal(v.fill.label, "Fill seat…");
  assert.equal(v.fill.aria, "Fill: Lead");
  assert.deepEqual(v.holders.map((h) => [h.remove, h.leave]), [["grant", false], [false, false], [false, true]]);
  assert.equal(v.replace, false, "not single: no Replace…");
  assert.equal(seatView(seat({ _may: { seat: false } })).fill, null);
  // the caller may not unseat even themselves: no Leave seat
  assert.equal(seatView(seat({ holders: [{ id: C, _may: { unseat: false } }] }), { me: C }).holders[0].leave, false);
  // a seat with an operation besides grant offers it under its title
  const op = seatView(seat({ operation: "projects:setLead", operationTitle: "Set lead" }));
  assert.equal(op.operation.label, "Set lead");
  assert.equal(op.operation.aria, "Set lead: Lead");
  assert.equal(seatView(seat({ operation: "projects:setLead", _may: { operation: false } })).operation, null);
});

test("single and grant: Replace… only with one readable holder; a taken seat offers no Fill seat…", () => {
  const one = seatView(seat({ single: true, holders: [{ id: A, displayName: "Ada" }] }));
  assert.equal(one.replace, true);
  assert.equal(one.fill, null);
  assert.equal(one.single, true);
  const hidden = seatView(seat({ single: true, hiddenHolders: 1 }));
  assert.equal(hidden.replace, false, "the holder is not readable");
  assert.equal(hidden.fill, null, "only after others removed the holder");
  assert.equal(seatView(seat({ single: true })).fill.via, "grant", "vacant: fill");
  assert.equal(seatView(seat({ single: true, holders: [{ id: A, _may: { unseat: false } }] })).replace, false);
  // seats.single_violated: all holders, Remove only
  const two = seatView(seat({ single: true, holders: [{ id: A }, { id: B }] }));
  assert.equal(two.violated, true);
  assert.equal(two.replace, false);
  assert.deepEqual(two.holders.map((h) => h.remove), ["grant", "grant"]);
});

test("fill operation: the operation under its title, Remove through it, never Replace…; without one: filled by the module", () => {
  const s = seat({ fill: "operation", single: true, operation: "projects:setLead", operationTitle: "Set lead", holders: [{ id: A, displayName: "Ada" }] });
  const v = seatView(s, { me: A });
  assert.deepEqual([v.fill.via, v.fill.label, v.fill.aria], ["operation", "Set lead", "Set lead: Lead"]);
  assert.equal(v.replace, false);
  assert.equal(v.holders[0].remove, false, "the caller does not remove itself through the operation");
  assert.equal(v.holders[0].leave, true, "fill governs seating only: the caller leaves");
  const other = seatView(s, { me: B });
  assert.deepEqual([other.holders[0].remove, other.holders[0].leave], ["operation", false]);
  assert.equal(seatView(seat({ fill: "operation", operation: "projects:setLead" })).fill.label, "Fill seat…", "no title: Fill seat…");
  const none = seatView(seat({ fill: "operation", holders: [{ id: A }, { id: B, me: true, _may: { unseat: true } }] }), { module: "projects" }, de);
  assert.equal(none.fill, null);
  assert.equal(none.filledBy, "wird von projects besetzt");
  assert.deepEqual(none.holders.map((h) => [h.remove, h.leave]), [["grant", false], [false, true]], "without an operation: others taken off directly, the caller leaves");
  const noRight = seatView(seat({ fill: "operation", _may: { unseat: false }, holders: [{ id: A }] }));
  assert.equal(noRight.holders[0].remove, false, "without _may.unseat nobody is taken off");
  const denied = seatView(seat({ fill: "operation", operation: "projects:setLead", _may: { operation: false } }));
  assert.equal(denied.fill, null);
});

test("a retired room kind or seat seats nobody but leaves and takes off directly; the read-only block offers nothing", () => {
  for (const [opts, o] of [[{ retired: true }, {}], [{ readonly: true }, {}], [{}, { retired: true }]]) {
    const v = seatView(seat({ holders: [{ id: A }], operation: "m:op", _may: { seat: true, operation: true }, ...o }), opts);
    assert.equal(v.fill, null); assert.equal(v.operation, null); assert.equal(v.replace, false);
    assert.equal(v.holders[0].remove, opts.readonly ? false : "grant");
  }
  // retired: the caller leaves and others are removed by _may.unseat, through the DELETE
  for (const o of [{ retired: true }, {}]) {
    const opts = o.retired ? { retired: true } : {};
    const v = seatView(seat({ retired: !o.retired, holders: [{ id: A, me: true, _may: { unseat: true } }, { id: B, _may: { unseat: true } }, { id: C, _may: { unseat: false } }], operation: "m:op" }), opts);
    assert.deepEqual(v.holders.map((h) => [h.leave, h.remove]), [[true, false], [false, "grant"], [false, false]]);
  }
  assert.equal(seatView(seat({ retired: true, holders: [{ id: A, me: true, _may: { unseat: false } }] })).holders[0].leave, false);
  assert.equal(seatView(seat({ holders: [{ id: A, me: true }] }), { readonly: true }).holders[0].leave, false);
});

test("the holder picker lists carriers without seat groups; accounts only for single or an account profile", () => {
  assert.equal(holderPickerType(seat()), "base:Carrier");
  assert.equal(holderPickerType(seat({ single: true })), "base:Account");
  assert.equal(holderPickerType(seat({ profiles: [{ name: "p", assign: "account" }] })), "base:Account");
  assert.equal(holderPickerType(seat({ profiles: ["p"] }), { p: "account" }), "base:Account", "assign from GET /v1/profiles");
  assert.equal(holderPickerType(seat({ profiles: ["p"] }), { p: "person" }), "base:Carrier");
  assert.equal(holderPickerPath("base:Carrier", { limit: 50, slot: { q: "ad", prefix: "true" } }), "/v1/types/base%3ACarrier/objects?limit=50&seats=false&q=ad&prefix=true");
  assert.equal(holderPickerPath("base:Account", { after: A }), `/v1/types/base%3AAccount/objects?limit=50&seats=false&after=${A}`);
});

test("requests: seat and unseat by route, add and remove through the operation, Replace… as one order", () => {
  const s = seatRequest("seat", { room: "r 1", seat: "lead", holder: A });
  assert.equal(s.path, "/v1/rooms/r%201/seats/lead/holders");
  assert.equal(s.init.method, "POST");
  assert.deepEqual(JSON.parse(s.init.body), { holder: A });
  const u = seatRequest("unseat", { room: "r", seat: "lead", holder: A });
  assert.deepEqual([u.path, u.init.method], [`/v1/rooms/r/seats/lead/holders/${A}`, "DELETE"]);
  const add = seatRequest("add", { room: "r", seat: "lead", holder: A, operation: "projects:setLead", key: "k1" });
  assert.equal(add.path, "/v1/modules/projects/ops/setLead");
  assert.deepEqual(JSON.parse(add.init.body), { room: "r", seat: "lead", holder: A, change: "seat" }, "the operation's form, not the hook's");
  assert.equal(add.init.headers["Idempotency-Key"], "k1");
  assert.equal(JSON.parse(seatRequest("remove", { room: "r", seat: "lead", holder: A, operation: "projects/setLead" }).init.body).change, "unseat");
  assert.throws(() => seatRequest("add", { room: "r", seat: "s", holder: A, operation: null }), TypeError);
  assert.throws(() => seatRequest("bogus", { room: "r", seat: "s", holder: A }), TypeError);
  assert.deepEqual(replaceOrder("r", "lead", A, B), { ops: [{ op: "unseat", room: "r", seat: "lead", holder: A }, { op: "seat", room: "r", seat: "lead", holder: B }] });
});

test("questions: Remove, Remove myself, Leave seat", () => {
  assert.deepEqual(confirmTexts("remove", { holder: "Ada", seat: "Lead" }), { title: "Remove Ada from Lead?", text: "", confirm: "Remove" });
  assert.equal(confirmTexts("remove", { holder: "Ada", seat: "Lead", self: true }).text, "You lose the rights of this seat.");
  assert.deepEqual(confirmTexts("leave", { seat: "Leitung" }, de), { title: "Platz Leitung verlassen?", text: "Du verlierst die Rechte dieses Platzes.", confirm: "Platz verlassen" });
});

test("refusals: reload for stale rows, the named operation for operation_only, nothing special otherwise", () => {
  assert.deepEqual(seatRefusal(new ApiError(409, { error_id: "seat.single_taken" })), { reload: true, operation: null });
  assert.deepEqual(seatRefusal(new ApiError(404, { error_id: "seat.not_holder" })), { reload: true, operation: null });
  assert.deepEqual(seatRefusal(new ApiError(409, { error_id: "seat.retired" })), { reload: true, operation: null });
  assert.deepEqual(seatRefusal(new ApiError(404, { error_id: "seat.unknown" })), { reload: true, operation: null });
  assert.deepEqual(seatRefusal(new ApiError(400, { error_id: "seat.holder_invalid", params: { reason: "group" } })), { reload: false, operation: null });
  assert.deepEqual(seatRefusal(new ApiError(403, { error_id: "seat.operation_only", params: { operation: "projects:setLead" } })), { reload: false, operation: "projects:setLead" });
  assert.deepEqual(seatRefusal(new ApiError(403, { error_id: "grant.reserved", params: { reason: "delegated" } })), { reload: false, operation: null });
  assert.equal(seatsAbsent(new ApiError(404, {})), true);
  assert.equal(seatsAbsent(new ApiError(400, { error_id: "seat.unknown" })), true);
  assert.equal(seatsAbsent(new ApiError(500, {})), false);
});

test("from an object to its room: kinds serving its types, the room in `via`", () => {
  const catalog = { modules: [
    { name: "projects", roomKinds: [{ name: "project", serves: { type: "projects:Project", via: "room" } }, { name: "board", serves: { type: "projects:Project", via: "boardRoom" } }, { name: "other" }] },
    { name: "mail", roomKinds: [{ name: "mailbox", serves: { type: "mail:Box", via: "room" } }] }] };
  assert.deepEqual(servingKinds(catalog, ["projects:Project"]), [{ kind: "projects:project", type: "projects:Project", via: "room" }, { kind: "projects:board", type: "projects:Project", via: "boardRoom" }]);
  assert.deepEqual(servingKinds(null, ["x"]), []);
  const obj = { parts: [{ type: "projects:Project", attributes: { room: A, title: "X" } }], types: [{ type: "projects:Project" }, { type: "base:Thing", implied: true }] };
  assert.deepEqual(typesOfObject(obj), ["projects:Project", "base:Thing"]);
  assert.equal(roomOfObject(obj, "room"), A);
  assert.equal(roomOfObject({ parts: [{ refs: { room: [{ id: B }] } }] }, "room"), B);
  assert.equal(roomOfObject({ parts: [{ attributes: { room: null } }] }, "room"), undefined, "empty: no section");
  assert.equal(roomOfObject(obj, "boardRoom"), null, "not in the answer: read the end");
});

test("derived fields: the type keeps `derived`, the note names the seats of the room, none for another kind", () => {
  const def = { type: { name: "projects:Project", attributes: [{ name: "manager", vt: { kind: "string" }, derived: { seat: "projects:project/manager" } }, { name: "title", vt: { kind: "string" } }] },
    references: [{ name: "projects:Project.members", derived: { seat: ["projects:project/members", "projects:project/manager"] }, holder: { type: "projects:Project", end: "members" }, target: { type: "base:Carrier", end: "_p" } }] };
  const [manager, title, members] = fieldsOf(def);
  assert.deepEqual(manager.derived, { seat: "projects:project/manager" });
  assert.equal(title.derived, undefined);
  assert.deepEqual(derivedSeats(members), ["projects:project/members", "projects:project/manager"]);
  const titles = new Map([["projects:project/manager", "Leitung"], ["projects:project/members", "Mitglieder"]]);
  assert.deepEqual(derivedNote(manager, titles, de), { text: "über Platz Leitung", kind: "projects:project" });
  assert.equal(derivedNote(members, titles, de).text, "über die Plätze Mitglieder, Leitung");
  assert.equal(derivedNote(manager, new Map([["mail:mailbox/owner", "Owner"]])), null, "a room of another kind: no note");
  assert.equal(derivedNote(manager, null), null);
  assert.equal(derivedNote(title, titles), null);
});

test("seat groups show as seats elsewhere; others above, served objects", () => {
  assert.equal(seatGroupIcon({ seat: "projects:project/lead", icon: "object" }), "seat");
  assert.equal(seatGroupIcon({ icon: "node" }), "node");
  assert.deepEqual(alsoFor([{ id: A }, { id: B }], A), [{ id: B }]);
  assert.deepEqual(roomsAbove([{ id: "root", kind: null }, { id: "p", kind: "projects:project" }, { id: "q" }, { id: "self" }], "self").map((r) => r.id), ["q", "p"]);
  assert.deepEqual(roomsAbove({ path: [{ id: "a" }] }, "x").map((r) => r.id), ["a"]);
});

// ---- the component ----
installDom();
globalThis.CSS ??= { escape: (s) => s };
HTMLElement.prototype.focus ??= function () {};
HTMLElement.prototype.contains ??= function (x) { for (let e = x; e; e = e.parentNode) if (e === this) return true; return false; };
const { BaseRoomSeats, seatSections, sectionFor } = await import("../components/room-seats.js");
const { listSearch } = await import("../lib/search-slot.js");
const { serverFeatures } = await import("../lib/features.js");

const answer = (o = {}) => ({ kind: "projects:project", kindTitle: "Project room", module: "projects", serves: [{ id: A, title: "Project X" }, { id: B, title: "Project Y" }],
  seats: [
    { name: "lead", title: "Lead", description: "Leads the project", single: true, fill: "grant", profiles: [{ name: "manager", title: "Manager", rights: [{ kinds: ["write"], types: ["projects:Project"] }] }], holders: [{ id: C, displayName: "Braun", type: "base:Account" }], hiddenHolders: 0, _may: { seat: true } },
    { name: "members", title: "Members", fill: "grant", profiles: ["member"], holders: [], hiddenHolders: 2, _may: {} },
  ], ...o });
const version = (features) => ({ body: { features } });
function block(routes, attrs = { room: "r1" }) {
  const b = document.createElement("base-room-seats");
  for (const [k, v] of Object.entries(attrs)) b.setAttribute(k, v);
  b.me = "me-id";
  document.connect(b);
  b.api = fakeApi({ "GET /v1/version": version(["seats"]), ...routes });
  return b;
}
// the text as shown now (the fake DOM computes textContent only when children are appended)
const text = (e) => (e == null ? "" : typeof e !== "object" ? String(e) : e.children?.length ? e.children.map(text).join("") : e.textContent ?? "");
const find = (root, pred) => { const out = []; const walk = (e) => { for (const c of e.children ?? []) if (typeof c === "object") { if (pred(c)) out.push(c); walk(c); } }; walk(root); return out; };
const button = (root, label) => find(root, (e) => e.localName === "fluent-button" && e.textContent === label)[0];

test("<base-room-seats> shows a row per seat, vacant and hidden holders, the fixed hint and Room of:", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() } });
  await settle(); await settle();
  assert.equal(find(b, (e) => e.localName === "tr" && e.getAttribute("data-seat")).length, 2);
  const t = text(b);
  assert.match(t, /Room of: /);
  assert.match(t, /Project X/);
  assert.match(t, /Braun/);
  assert.match(t, /at most one holder/);
  assert.match(t, /and 2 more you cannot read/);
  assert.doesNotMatch(t, /vacant/, "hidden holders are not vacant");
  assert.match(t, /Further people may have access through rooms above or direct assignments\./);
  assert.ok(button(b, "Replace…"), "single, grant, one readable holder");
  assert.equal(button(b, "Fill seat…").getAttribute("aria-label"), "Fill: Members");
  const th = find(b, (e) => e.localName === "th" && e.getAttribute("scope") === "row")[0];
  assert.ok(th.getAttribute("aria-describedby"), "the description describes the row header");
});

test("at the served object it says Also for: the others", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() } }, { room: "r1", object: A });
  await settle(); await settle();
  assert.match(text(b), /Also for: Project Y/);
  assert.doesNotMatch(text(b), /Project X/);
});

test("a room without a kind or not readable shows nothing", async () => {
  for (const r of [{ status: 400, body: { error_id: "seat.unknown" } }, { status: 404, body: { error_id: "object.not_found" } }]) {
    const b = block({ "GET /v1/rooms/r1/seats": r });
    const absent = [];
    b.addEventListener("seats-absent", () => absent.push(1));
    await settle(); await settle();
    assert.equal(b.hidden, true);
    assert.equal(absent.length, 1);
  }
  const err = block({ "GET /v1/rooms/r1/seats": { status: 500, body: { error_id: "internal", description: "boom", hint: "later" } } });
  await settle(); await settle();
  assert.match(text(err), /boom/);
  assert.ok(button(err, "Try again"));
});

test("a retired room kind: the note, nobody seated, holders only taken off", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ retired: true }) } });
  await settle(); await settle();
  assert.match(text(b), /This room kind is no longer used\./);
  assert.deepEqual(find(b, (e) => e.localName === "fluent-button").map((e) => e.textContent), ["Remove"], "no Fill seat…, no Replace…");
});

test("Fill seat…: the picker lists carriers without seat groups, choosing seats the holder and reloads", async () => {
  let seated = false;
  const b = block({
    "GET /v1/rooms/r1/seats": () => ({ body: answer(seated ? { seats: [answer().seats[0], { ...answer().seats[1], holders: [{ id: A, displayName: "Ada" }] }] } : {}) }),
    "GET /v1/profiles": { body: [{ name: "member", assign: "person" }] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }, { id: B, displayName: "Lead at X", seat: "projects:project/lead" }] },
    "POST /v1/rooms/r1/seats/members/holders": ({ body }) => { assert.deepEqual(body, { holder: A }); seated = true; return { status: 201, body: {} }; },
  });
  const changed = [];
  b.addEventListener("i3cm-changed", (e) => changed.push(e.detail));
  await settle(); await settle();
  await b.openPicker("members", "fill");
  assert.match(text(b), /Ada/);
  assert.doesNotMatch(text(b), /Lead at X/, "a seat group is no holder");
  await b.choose("members", { id: A, displayName: "Ada" });
  assert.deepEqual(changed, [{ room: "r1" }]);
  assert.equal(b.rowState("members"), null);
  assert.equal(b.answer.seats[1].holders[0].id, A);
  assert.match(text(b), /Ada now holds Members\./, "said in the live region");
});

test("Replace…: unseat and seat in one order", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/types/base%3AAccount/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
    "POST /v1/orders": { body: { txn: 1 } } });
  await settle(); await settle();
  await b.openPicker("lead", "replace");
  await b.choose("lead", { id: A, displayName: "Ada" });
  const order = b.api.calls.find((c) => c.method === "POST" && c.path === "/v1/orders");
  assert.deepEqual(order.body, { ops: [{ op: "unseat", room: "r1", seat: "lead", holder: C }, { op: "seat", room: "r1", seat: "lead", holder: A }] });
  assert.ok(order.headers["Idempotency-Key"]);
});

test("Remove asks first; a stale row is read again and the server's text stays at the row", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], holders: [{ id: A, displayName: "Ada" }] }] }) },
    [`DELETE /v1/rooms/r1/seats/members/holders/${A}`]: { status: 404, body: { error_id: "seat.not_holder", description: "not a holder", hint: "reload" } } });
  await settle(); await settle();
  b.ask("members", A, "remove");
  assert.match(text(b), /Remove Ada from Members\?/);
  const before = b.api.calls.filter((c) => c.path === "/v1/rooms/r1/seats").length;
  await b.confirm("members");
  assert.equal(b.api.calls.filter((c) => c.path === "/v1/rooms/r1/seats").length, before + 1, "read again");
  assert.equal(b.rowState("members").panel, "error");
  assert.match(text(b), /not a holder/);
  assert.match(text(b), /reload/);
});

test("seat.operation_only offers the named operation with the same holder", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/profiles": { body: [] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
    "POST /v1/rooms/r1/seats/members/holders": { status: 403, body: { error_id: "seat.operation_only", description: "only through the module", params: { operation: "projects:addMember" } } },
    "POST /v1/modules/projects/ops/addMember": ({ body }) => { assert.deepEqual(body, { room: "r1", seat: "members", holder: A, change: "seat" }); return { body: {} }; } });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  await b.choose("members", { id: A, displayName: "Ada" });
  assert.equal(b.rowState("members").retryOp, "projects:addMember");
  assert.ok(button(b, "projects:addMember"));
  assert.equal(await b.retryWithOperation("members"), true);
  assert.ok(b.api.calls.some((c) => c.path === "/v1/modules/projects/ops/addMember"));
});

test("an invited agent's refusal shows the server's text", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/types/base%3AAccount/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
    "POST /v1/orders": { status: 403, body: { error_id: "grant.reserved", description: "an invited agent ends no membership", params: { reason: "delegated" } } } });
  await settle(); await settle();
  await b.openPicker("lead", "replace");
  await b.choose("lead", { id: A });
  assert.match(text(b), /an invited agent ends no membership/);
});

test("Leave seat: asked, and when the room is gone afterwards the block says so and goes", async () => {
  let left = false;
  const b = block({ "GET /v1/rooms/r1/seats": () => (left ? { status: 404, body: {} } : { body: answer({ seats: [{ ...answer().seats[1], holders: [{ id: "me-id", displayName: "Me" }] }] }) }),
    "DELETE /v1/rooms/r1/seats/members/holders/me-id": () => { left = true; return { status: 204 }; } });
  await settle(); await settle();
  assert.ok(button(b, "Leave seat"));
  assert.equal(button(b, "Remove"), undefined, "myself: Leave seat, not Remove");
  const gone = [];
  b.addEventListener("seats-gone", (e) => gone.push(e.detail.message));
  b.ask("members", "me-id", "leave");
  assert.match(text(b), /Leave seat Members\?You lose the rights of this seat\./);
  await b.confirm("members");
  assert.deepEqual(gone, ["You left the seat. The room is no longer readable for you."]);
  assert.match(text(b), /^You left the seat\./);
});

test("seats of rooms above: read-only blocks of the rooms with a kind", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/rooms/r1/path": { body: [{ id: "root", kind: null }, { id: "p0", name: "Portfolio" }, { id: "r1" }] },
    "GET /v1/rooms/p0/seats": { body: answer({ seats: [{ name: "owner", title: "Owner", holders: [{ id: A, displayName: "Ada" }], _may: { seat: true } }] }) } });
  await settle(); await settle();
  await b.toggleAbove();
  await settle(); await settle();
  const above = find(b, (e) => e.localName === "base-room-seats");
  assert.equal(above.length, 1);
  // the browser connects it when it is shown
  document.connect(above[0]);
  await settle(); await settle();
  assert.equal(above[0].getAttribute("heading"), "Portfolio");
  assert.match(text(above[0]), /Owner/);
  assert.equal(find(above[0], (e) => e.localName === "fluent-button").length, 0, "read only");
});

test("seatSections: a server without `seats` is asked nothing but its version, once", async () => {
  const api = fakeApi({ "GET /v1/version": version(["list-search"]) });
  const box = document.createElement("div");
  assert.deepEqual(await seatSections(box, { api, catalog: async () => ({}), id: A }), []);
  assert.deepEqual(await seatSections(box, { api, catalog: async () => ({}), id: A }), []);
  assert.equal(await listSearch(api), true);
  assert.deepEqual(api.calls.map((c) => c.path), ["/v1/version"], "one read of the version, shared with the search slot");
  assert.equal(box.children.length, 0);
  assert.deepEqual([...await serverFeatures(null)], []);
});

test("seatSections: the room of a served object, and a room itself", async () => {
  const catalog = { modules: [{ name: "projects", roomKinds: [{ name: "project", serves: { type: "projects:Project", via: "room" } }] }] };
  const api = fakeApi({ "GET /v1/version": version(["seats", "room-kinds"]),
    [`GET /v1/objects/${A}`]: { body: { id: A, parts: [{ type: "projects:Project", attributes: {} }], types: [{ type: "projects:Project" }] } },
    [`GET /v1/objects/${A}/ends/room?limit=1&offset=0`]: { body: [{ id: "r1" }] },
    "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/me": { body: { id: "me-id" } },
    [`GET /v1/objects/${B}`]: { body: { id: B, parts: [{ type: "base:Room", attributes: {} }] } }, [`GET /v1/rooms/${B}/seats`]: { body: answer() } });
  const box = document.createElement("div");
  let titles = null;
  const blocks = await seatSections(box, { api, catalog: async () => catalog, id: A, onLoaded: (m) => { titles = m; } });
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].getAttribute("room"), "r1");
  assert.equal(blocks[0].getAttribute("object"), A);
  document.connect(blocks[0]);
  await settle(); await settle();
  assert.equal(titles.get("projects:project/lead"), "Lead");
  const room = await seatSections(document.createElement("div"), { api, catalog: async () => catalog, id: B });
  assert.equal(room[0].getAttribute("room"), B);
  assert.equal(room[0].getAttribute("object"), null, "at the room: Room of:");
});

test("<base-version-history> names the version kinds seat, part and migration", async () => {
  await import("../components/version-history.js");
  const h = document.createElement("base-version-history");
  h.api = fakeApi({ "GET /v1/objects/o1/versions?newest=true": { body: [{ version: 5, kinds: ["state"] }, { version: 4, kinds: ["part"] }, { version: 3, kinds: ["seat"] }, { version: 2, kinds: ["migration", "attributes"] }, { version: 1, kinds: ["created", "state", "attributes"] }] } });
  document.connect(h);
  h.objectId = "o1";
  await settle(); await settle();
  const kinds = find(h, (e) => e.localName === "td" && e.getAttribute("class") === "vh-kinds").map(text);
  assert.deepEqual(kinds, ["deleted or restored", "a part changed", "seat changed", "changed by the system, attributes", "created, attributes"], "state beside created is not shown, alone it is");
  h.t = de;
  h.render();
  assert.deepEqual(find(h, (e) => e.localName === "td" && e.getAttribute("class") === "vh-kinds").map(text).slice(1, 4), ["ein Teil geändert", "Platz geändert", "vom System umgestellt, attributes"]);
});

// ---- derived fields in the object form ----
const { BaseObjectForm } = await import("../components/object-form.js");
const projectDef = { type: { name: "projects:Project", attributes: [{ name: "title", vt: { kind: "string" } }, { name: "manager", vt: { kind: "string" }, derived: { seat: "projects:project/lead" } }] }, references: [] };
function form(routes) {
  const f = document.createElement("base-object-form");
  f.api = fakeApi({ "GET /v1/types/projects%3AProject": { body: projectDef }, "GET /v1/objects/o/locks": { body: { locks: [] } }, ...routes });
  document.connect(f);
  return f;
}

test("a derived field is read-only, says through which seat, and is never sent", async () => {
  const f = form({ "GET /v1/objects/o": { body: { id: "o", _version: 3, room: "r", parts: [{ type: "projects:Project", attributes: { title: "X", manager: "Braun" } }], types: [{ type: "projects:Project" }] } },
    "POST /v1/orders": { body: { txn: 4 } } });
  f.seatTitles = new Map([["projects:project/lead", "Lead"]]);
  await f.edit("o");
  const input = find(f, (e) => e.localName === "input" && e.getAttribute("data-focus") === "projects:Project.manager")[0];
  assert.equal(input.getAttribute("aria-readonly"), "true");
  assert.equal(input.hasAttribute("disabled"), false, "focusable, not disabled");
  assert.match(text(f), /read-only field · through seat Lead/);
  const shown = [];
  f.addEventListener("seats-show", (e) => shown.push(e.detail.kind));
  find(f, (e) => e.localName === "button" && e.textContent === "through seat Lead")[0].dispatchEvent(new Event("click"));
  assert.deepEqual(shown, ["projects:project"]);
  assert.equal(f.values().values["projects:Project.manager"], undefined, "not among the values");
  f.setValue("projects:Project.title", "Y");
  await f.save();
  const sent = f.api.calls.find((c) => c.method === "POST").body;
  assert.deepEqual(sent.ops[0].types, { "projects:Project": { title: "Y" } });
  // a room of another kind (no titles of its seats): read-only without a note
  f.seatTitles = new Map();
  f.render();
  assert.doesNotMatch(text(f), /through seat/);
});

test("a new object has no derived fields", async () => {
  const f = form({});
  await f.create({ types: ["projects:Project"], room: "r" });
  assert.deepEqual(f.fields.map((x) => x.name), ["title"]);
});

test("a derived reference and a derived list show their values; a refusal of the server stays at the field", async () => {
  const def = { type: { name: "projects:Project", attributes: [{ name: "title", vt: { kind: "string" } }, { name: "deputies", vt: { kind: "string" }, list: true, derived: { seat: "projects:project/deputy" } }] },
    references: [{ name: "projects:Project.members", derived: { seat: "projects:project/members" }, holder: { type: "projects:Project", end: "members", min: 0, max: null }, target: { type: "base:Carrier", end: "_p" } }] };
  const f = form({ "GET /v1/types/projects%3AProject": { body: def },
    "GET /v1/objects/o": { body: { id: "o", _version: 3, room: "r", parts: [{ type: "projects:Project", attributes: { title: "X", deputies: ["Ada", "Bob"] } }], types: [{ type: "projects:Project" }] } },
    "GET /v1/objects/o/ends/members?limit=200&offset=0": { body: [{ id: A, displayName: "Ada", link: "l1" }, { id: B, displayName: "Bob", link: "l2" }] },
    "POST /v1/orders": { status: 400, body: { error_id: "attribute.derived", description: "derived from a seat", params: { type: "projects:Project", attribute: "deputies" } } } });
  await f.edit("o");
  const input = (key) => find(f, (e) => e.localName === "input" && e.getAttribute("data-focus") === key)[0];
  assert.equal(input("projects:Project.deputies").getAttribute("value"), "Ada, Bob", "a list, not JSON");
  assert.equal(input("ref:projects:Project.members").getAttribute("value"), "Ada, Bob");
  f.setValue("projects:Project.title", "Y");
  await f.save();
  const field = find(f, (e) => e.getAttribute("data-field") === "projects:Project.deputies")[0];
  assert.match(text(field), /derived from a seat/);
  assert.match(input("projects:Project.deputies").getAttribute("aria-describedby"), /-err$/);
});

// ---- review: rights, the caller, the picker's type ----
test("seatView: the caller by `me`, the seat's _may.unseat for others, a violated single seat offers no operation", () => {
  const mine = seatView(seat({ holders: [{ id: A, displayName: "Me", me: true }, { id: B }] }));
  assert.deepEqual(mine.holders.map((h) => [h.self, h.leave, h.remove]), [[true, true, false], [false, false, "grant"]]);
  // the seat says no: others cannot be removed, unless the holder itself says yes; the caller still leaves
  const no = seatView(seat({ _may: { unseat: false }, holders: [{ id: A }, { id: B, _may: { unseat: true } }, { id: C, me: true }] }));
  assert.deepEqual(no.holders.map((h) => [h.remove, h.leave]), [[false, false], ["grant", false], [false, true]]);
  assert.equal(seatView(seat({ single: true, _may: { unseat: false }, holders: [{ id: A }] })).replace, false);
  const grant = seatView(seat({ single: true, operation: "projects:setLead", holders: [{ id: A }, { id: B }] }));
  assert.equal(grant.operation, null, "violated: Remove only");
  const op = seatView(seat({ fill: "operation", single: true, operation: "projects:setLead", holders: [{ id: A }, { id: B }] }));
  assert.equal(op.fill, null);
  assert.deepEqual(op.holders.map((h) => h.remove), ["operation", "operation"]);
});

test("the picker's type: assign of the answer first, GET /v1/profiles only where it is missing, also under the module's name", () => {
  const withAssign = seatsAnswer({ seats: [{ name: "s", profiles: [{ name: "member", title: "Member", rights: [], assign: null }] }] }).seats[0];
  assert.equal(withAssign.profiles[0].assign, null);
  assert.equal(needsProfiles(withAssign), false, "the answer said it: nothing to ask");
  const without = seatsAnswer({ seats: [{ name: "s", profiles: [{ name: "member" }] }] }).seats[0];
  assert.equal(without.profiles[0].assign, undefined);
  assert.equal(needsProfiles(without), true);
  assert.equal(holderPickerType(without, { "projects:member": "account" }, "projects"), "base:Account");
  assert.equal(holderPickerType(without, { "projects:member": "account" }), "base:Carrier", "no module: the bare name only");
  assert.equal(holderPickerType(withAssign, { member: "account" }), "base:Carrier", "the answer's own value counts");
  assert.equal(holderPickerType(without, null), "base:Carrier");
});

test("seatRequest: an operation without a valid name cannot be built", () => {
  assert.throws(() => seatRequest("add", { room: "r", seat: "s", holder: A, operation: "not an op" }), TypeError);
  // module and operation names as the kernel takes them (digits, dots, dashes, underscores)
  assert.equal(seatRequest("add", { room: "r", seat: "s", holder: A, operation: "acme.crm-2:set_lead" }).path, "/v1/modules/acme.crm-2/ops/set_lead");
  assert.throws(() => seatRequest("remove", { room: "r", seat: "s", holder: A, operation: "m:op:x" }), TypeError);
});

const all = (e) => (e?.children ?? []).flatMap((c) => (c instanceof HTMLElement ? [c, ...all(c)] : []));
const byFocus = (root, key) => all(root).find((e) => e.getAttribute("data-focus") === key);
const focusKey = () => document.activeElement?.getAttribute?.("data-focus") ?? null;

test("<base-room-seats>: buttons follow _may of the seat and of its holders", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [
    { name: "a", title: "A", fill: "grant", operation: "projects:addA", operationTitle: "Add A", holders: [{ id: A, displayName: "Ada" }], _may: { seat: false, operation: false, unseat: false } },
    { name: "b", title: "B", fill: "grant", holders: [{ id: B, displayName: "Bob" }], _may: {} }] }) } });
  await settle(); await settle();
  assert.equal(byFocus(b, "a|fill"), undefined, "_may.seat false");
  assert.equal(byFocus(b, "a|op"), undefined, "_may.operation false");
  assert.equal(byFocus(b, `a|remove|${A}`), undefined, "_may.unseat false on the seat");
  assert.ok(byFocus(b, "b|fill"));
  assert.ok(byFocus(b, `b|remove|${B}`));
  // the kind of a holder is said, not only shown as a symbol
  assert.match(text(byFocus(b, `b|h|${B}`)), /Bob/);
});

test("<base-room-seats>: the caller is the holder marked `me` (or the `me` property); GET /v1/me is never read", async () => {
  const routes = (holders) => ({ "GET /v1/version": version(["seats"]), "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ name: "m", title: "M", fill: "grant", holders }] }) }, "GET /v1/me": { body: { id: A } } });
  const mk = (holders, me) => { const b = document.createElement("base-room-seats"); b.setAttribute("room", "r1"); if (me) b.me = me; document.connect(b); b.api = fakeApi(routes(holders)); return b; };
  const marked = mk([{ id: A, displayName: "Ada", me: true }]);
  await settle(); await settle();
  assert.ok(byFocus(marked, `m|leave|${A}`));
  const unmarked = mk([{ id: A, displayName: "Ada" }]);
  await settle(); await settle();
  assert.equal(byFocus(unmarked, `m|leave|${A}`), undefined, "not marked: someone else");
  assert.ok(byFocus(unmarked, `m|remove|${A}`));
  const byProperty = mk([{ id: A, displayName: "Ada" }], A);
  await settle(); await settle();
  assert.ok(byFocus(byProperty, `m|leave|${A}`), "the property names the caller");
  for (const b of [marked, unmarked, byProperty]) assert.equal(b.api.calls.filter((c) => c.path === "/v1/me").length, 0);
});

test("<base-room-seats>: a room without a kind answers with no seats: no section, no error", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: { room: "r1", kind: null, seats: [] } } });
  const absent = [];
  b.addEventListener("seats-absent", (e) => absent.push(e.detail.error));
  assert.equal(await b.load(), "absent");
  assert.equal(b.absent, true);
  assert.equal(b.hidden, true);
  assert.ok(absent.length >= 1 && absent.every((x) => x === null), "the event names no error");
});

test("<base-room-seats>: assign of the answer chooses accounts without GET /v1/profiles; a failed read of it is asked again", async () => {
  let profiles = { status: 500, body: { error_id: "internal" } };
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [
    { name: "acc", title: "Acc", fill: "grant", profiles: [{ name: "member", title: "Member", rights: [], assign: "account" }], holders: [] },
    { name: "old", title: "Old", fill: "grant", profiles: [{ name: "member", title: "Member", rights: [] }], holders: [] }] }) },
  "GET /v1/profiles": () => profiles,
  "GET /v1/types/base%3AAccount/objects?limit=50&seats=false": { body: [] }, "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [] } });
  await settle(); await settle();
  await b.openPicker("acc", "fill");
  assert.equal(b.api.calls.filter((c) => c.path === "/v1/profiles").length, 0);
  assert.ok(b.api.calls.some((c) => c.path.startsWith("/v1/types/base%3AAccount/")));
  b.closePanel("acc");
  await b.openPicker("old", "fill");
  assert.equal(b.rowState("old").type, "base:Carrier", "the read failed: carriers");
  b.closePanel("old");
  profiles = { body: [{ name: "projects:member", assign: "account" }] };
  await b.openPicker("old", "fill");
  assert.equal(b.api.calls.filter((c) => c.path === "/v1/profiles").length, 2, "not kept as empty");
  assert.equal(b.rowState("old").type, "base:Account", "found under the module's name");
});

test("<base-room-seats>: a holder chosen twice, or a question confirmed twice, writes once", async () => {
  let posts = 0, deletes = 0;
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], profiles: [{ name: "member", assign: null }], holders: [{ id: B, displayName: "Bob" }] }] }) },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
    "POST /v1/rooms/r1/seats/members/holders": () => { posts++; return { status: 201, body: {} }; },
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: () => { deletes++; return { status: 204 }; } });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  const first = b.choose("members", { id: A, displayName: "Ada" });
  assert.equal(b.rowState("members").busy, true);
  assert.equal(byFocus(b, `members|opt|${A}`).getAttribute("aria-disabled"), "true");
  const second = b.choose("members", { id: A, displayName: "Ada" });
  await Promise.all([first, second]);
  assert.equal(posts, 1);
  b.ask("members", B, "remove");
  await Promise.all([b.confirm("members"), b.confirm("members")]);
  assert.equal(deletes, 1);
});

test("<base-room-seats>: the focus stays where it was when the block renders again, caret included", async () => {
  resetFocus();
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/profiles": { body: [] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: Array.from({ length: 50 }, (_, i) => ({ id: `c${i}`, displayName: `Carrier ${i}` })) },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false&after=c49": { body: [{ id: "z", displayName: "Zed" }] } });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  assert.equal(focusKey(), "members|filter", "the picker opens on its field");
  // typing in the filter: the field is made anew, the focus and the caret stay
  const field = byFocus(b, "members|filter");
  field.value = "Car"; field.selectionStart = 3; field.selectionEnd = 3;
  field.dispatchEvent(new Event("input"));
  assert.notEqual(byFocus(b, "members|filter"), field, "rendered anew");
  assert.equal(document.activeElement, byFocus(b, "members|filter"));
  assert.deepEqual([document.activeElement.selectionStart, document.activeElement.selectionEnd], [3, 3]);
  // a page that arrives meanwhile renders too: the focus stays
  await b.morePicker("members");
  assert.equal(focusKey(), "members|filter");
  // the rights toggle keeps it on itself
  byFocus(b, "lead|rights").dispatchEvent(new Event("click"));
  assert.equal(focusKey(), "lead|rights");
  assert.equal(byFocus(b, "lead|rights").getAttribute("aria-expanded"), "true");
  assert.ok(byFocus(b, "lead|rights").getAttribute("aria-controls"));
  byFocus(b, "lead|rights").dispatchEvent(new Event("click"));
  assert.equal(byFocus(b, "lead|rights").getAttribute("aria-controls"), null, "collapsed: controls nothing");
  // the focus outside the block is left alone
  const outside = document.createElement("button");
  outside.focus();
  b.render();
  assert.equal(document.activeElement, outside);
});

test("<base-room-seats>: focus after Remove goes to the next holder's button, else Fill seat…; a question takes the focus and gives it back", async () => {
  resetFocus();
  let holders = [{ id: A, displayName: "Ada" }, { id: B, displayName: "Bob" }];
  const b = block({ "GET /v1/rooms/r1/seats": () => ({ body: answer({ seats: [{ ...answer().seats[1], hiddenHolders: 0, holders }] }) }),
    [`DELETE /v1/rooms/r1/seats/members/holders/${A}`]: () => { holders = holders.filter((h) => h.id !== A); return { status: 204 }; },
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: () => { holders = holders.filter((h) => h.id !== B); return { status: 204 }; } });
  await settle(); await settle();
  byFocus(b, `members|remove|${A}`).focus();
  b.ask("members", A, "remove");
  assert.equal(focusKey(), "members|question", "the question, not the button that removes");
  assert.equal(byFocus(b, "members|question").getAttribute("role"), "group");
  b.closePanel("members");
  assert.equal(focusKey(), `members|remove|${A}`, "cancelled: back to the button that asked");
  b.ask("members", A, "remove");
  await b.confirm("members");
  assert.equal(focusKey(), `members|remove|${B}`);
  assert.match(text(b), /Ada removed from Members\./);
  b.ask("members", B, "remove");
  await b.confirm("members");
  assert.equal(focusKey(), "members|fill", "no holder left: Fill seat…");
});

test("<base-room-seats>: a room gone after Replace… or after removing a group says so neutrally; after replacing myself as leaving", async () => {
  for (const [holder, me, message] of [
    [{ id: B, displayName: "Sales", type: "base:Group" }, "me-id", "The room is no longer readable for you."],
    [{ id: "me-id", displayName: "Me" }, "me-id", "You left the seat. The room is no longer readable for you."],
  ]) {
    let gone = false;
    const b = block({ "GET /v1/rooms/r1/seats": () => (gone ? { status: 404, body: {} } : { body: answer({ seats: [{ ...answer().seats[0], holders: [holder] }] }) }),
      "GET /v1/types/base%3AAccount/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
      "POST /v1/orders": () => { gone = true; return { body: { txn: 1 } }; } });
    b.me = me;
    await settle(); await settle();
    const said = [];
    b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
    await b.openPicker("lead", "replace");
    assert.equal(await b.choose("lead", { id: A, displayName: "Ada" }), true);
    assert.deepEqual(said, [message]);
  }
  // removing a group through which I read the room
  let gone = false;
  const b = block({ "GET /v1/rooms/r1/seats": () => (gone ? { status: 404, body: {} } : { body: answer({ seats: [{ ...answer().seats[1], holders: [{ id: B, displayName: "Sales", type: "base:Group" }] }] }) }),
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: () => { gone = true; return { status: 204 }; } });
  await settle(); await settle();
  const said = [];
  b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
  b.ask("members", B, "remove");
  await b.confirm("members");
  assert.deepEqual(said, ["The room is no longer readable for you."]);
  assert.equal(de("The room is no longer readable for you."), "Der Raum ist für dich nicht mehr lesbar.");
});

test("<base-room-seats>: a stale row whose room is gone on reading again goes with the message", async () => {
  let reads = 0;
  const b = block({ "GET /v1/rooms/r1/seats": () => (++reads > 1 ? { status: 404, body: {} } : { body: answer({ seats: [{ ...answer().seats[1], holders: [{ id: A, displayName: "Ada" }] }] }) }),
    [`DELETE /v1/rooms/r1/seats/members/holders/${A}`]: { status: 404, body: { error_id: "seat.not_holder", description: "not a holder" } } });
  await settle(); await settle();
  const said = [];
  b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
  b.ask("members", A, "remove");
  assert.equal(await b.confirm("members"), false);
  assert.deepEqual(said, ["The room is no longer readable for you."]);
});

test("<base-room-seats>: an operation that cannot be called is an error of the row, not an exception", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ name: "x", title: "X", fill: "operation", operation: "not an op", operationTitle: "Add X", holders: [], _may: {} }] }) },
    "GET /v1/profiles": { body: [] }, "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] } });
  await settle(); await settle();
  await b.openPicker("x", "operation");
  const group = all(b).find((e) => e.getAttribute("role") === "group" && e.getAttribute("class")?.includes("of-picker"));
  assert.equal(group.getAttribute("aria-label"), "Add X: X", "the picker is named by the operation");
  assert.equal(await b.choose("x", { id: A, displayName: "Ada" }), false);
  assert.equal(b.rowState("x").panel, "error");
  assert.match(text(b), /not an operation/);
  assert.equal(focusKey(), "x|close");
});

test("<base-room-seats>: operation_only offers the seat's operation under its title; Escape closes the error", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], operation: "projects:addMember", operationTitle: "Add member", _may: { operation: false } }] }) },
    "GET /v1/profiles": { body: [] }, "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }] },
    "POST /v1/rooms/r1/seats/members/holders": { status: 403, body: { error_id: "seat.operation_only", description: "only through the module", params: { operation: "projects:addMember" } } } });
  await settle(); await settle();
  await b.openPicker("members", "fill", "members|fill");
  await b.choose("members", { id: A, displayName: "Ada" });
  assert.ok(button(b, "Add member"));
  assert.equal(focusKey(), "members|retry");
  const panel = byFocus(b, "members|retry").parentNode;
  panel.dispatchEvent(Object.assign(new Event("keydown"), { key: "Escape" }));
  assert.equal(b.rowState("members"), null);
  assert.equal(focusKey(), "members|fill", "back to what opened it");
});

test("<base-room-seats>: a read overtaken by a newer one resolves to the newer one's result", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() } });
  await settle(); await settle();
  const [x, y] = await Promise.all([b.load(), b.load()]);
  assert.deepEqual([x, y], ["ok", "ok"]);
});

test("<base-room-seats>: rooms above are read once; a room without a kind drops out for good; a failed path offers Try again", async () => {
  let path = { status: 500, body: { error_id: "internal", description: "path failed" } };
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/rooms/r1/path": () => path,
    "GET /v1/rooms/p0/seats": { body: answer({ seats: [{ name: "owner", title: "Owner", holders: [] }] }) },
    "GET /v1/rooms/p1/seats": { status: 400, body: { error_id: "seat.unknown" } } });
  await settle(); await settle();
  await b.toggleAbove();
  assert.match(text(b), /path failed/);
  path = { body: [{ id: "p1", name: "Plain" }, { id: "p0", name: "Portfolio", kind: "projects:portfolio" }, { id: "r1" }] };
  button(b, "Try again").dispatchEvent(new Event("click"));
  await settle(); await settle();
  let above = find(b, (e) => e.localName === "base-room-seats");
  assert.equal(above.length, 2);
  for (const x of above) document.connect(x);
  await settle(); await settle();
  above = find(b, (e) => e.localName === "base-room-seats");
  assert.deepEqual(above.map((x) => x.room), ["p0"], "seat.unknown: out of the list");
  assert.equal(above[0].getAttribute("level"), "4");
  assert.equal(find(above[0], (e) => e.localName === "h4").length, 1, "a heading below the block's own");
  const reads = () => b.api.calls.filter((c) => /^\/v1\/rooms\/p[01]\/seats$/.test(c.path)).length;
  const before = reads();
  // shown again (the browser connects them anew on every render): nothing is read again
  for (let i = 0; i < 3; i++) { b.render(); for (const x of find(b, (e) => e.localName === "base-room-seats")) document.connect(x); }
  await settle();
  assert.equal(reads(), before);
});

test("<base-room-seats>: the table is named by its heading; the description is not part of the row header's name", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() } });
  await settle(); await settle();
  const table = find(b, (e) => e.localName === "table")[0];
  const h = find(b, (e) => e.localName === "h3")[0];
  assert.equal(table.getAttribute("aria-labelledby"), h.getAttribute("id"));
  const th = byFocus(b, "lead|head");
  const desc = all(th).find((e) => e.getAttribute("id") === th.getAttribute("aria-describedby"));
  assert.equal(desc.hasAttribute("hidden"), true);
  assert.equal(text(desc), "Leads the project");
  const tip = byFocus(b, "lead|tip");
  assert.deepEqual([text(tip), tip.getAttribute("aria-label")], ["i", "About Lead"], "a plain letter (drawn as a circle by CSS), named by the seat");
  const css = fs.readFileSync(new URL("../index.html", import.meta.url), "utf8").match(/\.rs-tip \{[^}]*\}/)?.[0] ?? "";
  assert.match(css, /border-radius: 50%/, "the frame draws the circle");
  assert.match(css, /border: 1px solid currentColor/);
  const keep = all(byFocus(b, "lead|head")).find((e) => e.getAttribute("class") === "rs-nowrap");
  assert.ok(keep && keep.children.includes(tip) && text(keep).startsWith("Lead"), "the last word and the circle on one line");
  assert.match(fs.readFileSync(new URL("../index.html", import.meta.url), "utf8"), /\.rs-nowrap \{ white-space: nowrap; \}/);
  // a title of several words: only its last word goes with the circle
  const b2 = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: answer().seats.map((x) => (x.name === "lead" ? { ...x, title: "Project lead" } : x)) }) } });
  await settle(); await settle();
  const head2 = byFocus(b2, "lead|head"), keep2 = all(head2).find((e) => e.getAttribute("class") === "rs-nowrap");
  assert.equal(head2.children[0], "Project ");
  assert.equal(text(keep2).startsWith("lead"), true, "the prefix wraps freely, the last word stays with the button");
  assert.match(fs.readFileSync(new URL("../index.html", import.meta.url), "utf8"), /\.rs-tip::after \{[^}]*inset: -5px/, "the hit area reaches 24 px beyond the 1px border");
  tip.dispatchEvent(new Event("click"));
  const shown = all(byFocus(b, "lead|head")).find((e) => e.getAttribute("class") === "rs-desc");
  assert.equal(shown.getAttribute("aria-hidden"), "true", "shown, and said by the live region");
  assert.match(text(b), /Leads the project$/);
  // the holder's kind as text for a screen reader
  assert.ok(all(b).some((e) => e.getAttribute("class") === "sr-only" && text(e) === "Account: "));
});

test("seatSections: the object read once by the caller; headings only when more than one section shows; errors say so with Try again", async () => {
  const catalog = { modules: [{ name: "projects", roomKinds: [{ name: "project", serves: { type: "projects:Project", via: "room" } }, { name: "board", serves: { type: "projects:Project", via: "board" } }] }] };
  const obj = { id: A, parts: [{ type: "projects:Project", attributes: { room: "r1", board: "r2" } }], types: [{ type: "projects:Project" }] };
  const api = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/rooms/r2/seats": { status: 400, body: { error_id: "seat.unknown" } } });
  const box = document.createElement("div");
  const blocks = await seatSections(box, { api, catalog, id: A, object: Promise.resolve(obj), t: (s) => s });
  assert.equal(api.calls.filter((c) => c.path.startsWith("/v1/objects/")).length, 0, "no second read of the object");
  assert.equal(blocks.length, 2);
  for (const b of blocks) { b.me = null; document.connect(b); }
  await settle(); await settle(); await settle();
  assert.equal(blocks[1].absent, true);
  assert.equal(blocks[0].getAttribute("heading"), null, "the other room has no kind: one section, titled Seats");
  assert.equal(sectionFor(box, "projects:board"), blocks[0], "no section of that kind: the first shown");
  assert.equal(sectionFor(box, "projects:project"), blocks[0]);
  // both shown: each titled with its kind
  const api2 = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/rooms/r2/seats": { body: answer({ kind: "projects:board", kindTitle: "Board" }) } });
  const box2 = document.createElement("div");
  const two = await seatSections(box2, { api: api2, catalog, id: A, object: obj });
  for (const b of two) { b.me = null; document.connect(b); }
  await settle(); await settle(); await settle();
  assert.deepEqual(two.map((b) => b.getAttribute("heading")), ["Project room", "Board"]);
  assert.equal(sectionFor(box2, "projects:board"), two[1]);
  // a failed read of the object (not 404): the error and Try again
  let fail = true;
  const api3 = fakeApi({ "GET /v1/version": version(["seats"]), [`GET /v1/objects/${A}`]: () => (fail ? { status: 500, body: { error_id: "internal", description: "object failed" } } : { body: obj }),
    "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/rooms/r2/seats": { status: 404, body: {} } });
  const box3 = document.createElement("div");
  assert.deepEqual(await seatSections(box3, { api: api3, catalog, id: A }), []);
  assert.match(text(box3), /object failed/);
  fail = false;
  button(box3, "Try again").dispatchEvent(new Event("click"));
  await settle(); await settle();
  assert.equal(find(box3, (e) => e.localName === "base-room-seats").length, 2);
  assert.doesNotMatch(text(box3), /object failed/);
  // not there (404): no section, no error
  const api4 = fakeApi({ "GET /v1/version": version(["seats"]) });
  const box4 = document.createElement("div");
  assert.deepEqual(await seatSections(box4, { api: api4, catalog, id: A }), []);
  assert.equal(box4.children.length, 0);
});

// ---- review, second round ----
test("<base-room-seats>: Load more keeps its focus; at the end of the list it moves to the first option that came; Escape closes the picker", async () => {
  resetFocus();
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() }, "GET /v1/profiles": { body: [] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: Array.from({ length: 50 }, (_, i) => ({ id: `c${i}`, displayName: `Carrier ${i}` })) },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false&after=c49": { body: [{ id: "z", displayName: "Zed" }] } });
  await settle(); await settle();
  await b.openPicker("members", "fill", "members|fill");
  byFocus(b, "members|more").focus();
  await b.morePicker("members");
  assert.equal(byFocus(b, "members|more"), undefined, "the list ended");
  assert.equal(focusKey(), "members|opt|z", "not the body");
  const picker = all(b).find((e) => e.getAttribute("class")?.includes("of-picker"));
  picker.dispatchEvent(Object.assign(new Event("keydown"), { key: "Escape" }));
  assert.equal(b.rowState("members"), null);
  assert.equal(focusKey(), "members|fill");
});

test("<base-room-seats>: a focus dropped by the buttons disabled while loading comes back", async () => {
  resetFocus();
  let drop = false;
  const b = block({ "GET /v1/rooms/r1/seats": () => { if (drop) document.activeElement = document.body; return { body: answer() }; } });
  await settle(); await settle();
  byFocus(b, "members|fill").focus();
  drop = true;
  assert.equal(await b.load(), "ok");
  assert.equal(focusKey(), "members|fill");
  // moved elsewhere meanwhile: left there
  const outside = document.createElement("button");
  b.api = fakeApi({ "GET /v1/rooms/r1/seats": () => { outside.focus(); return { body: answer() }; } });
  byFocus(b, "members|fill").focus();
  await b.load();
  assert.equal(document.activeElement, outside);
});

test("<base-room-seats>: a failed read is said once by the alert region and not read again when the block is shown again", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { status: 500, body: { error_id: "internal", description: "boom", hint: "later" } } });
  await settle(); await settle();
  const alert = b.children.find((e) => e.getAttribute?.("role") === "alert");
  assert.equal(alert.textContent, "boom later");
  assert.equal(all(b).filter((e) => e.getAttribute("role") === "alert").length, 1, "the line itself has no role");
  const reads = () => b.api.calls.filter((c) => c.path === "/v1/rooms/r1/seats").length;
  for (let i = 0; i < 3; i++) document.connect(b);
  await settle();
  assert.equal(reads(), 1);
  button(b, "Try again").dispatchEvent(new Event("click"));
  await settle();
  assert.equal(reads(), 2);
});

test("<base-room-seats>: a text being composed is filtered once done; a text typed before the slot came goes on in it", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], profiles: [{ name: "member", assign: null }] }] }) },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }, { id: B, displayName: "Bob" }] } });
  await settle(); await settle();
  const opening = b.openPicker("members", "fill");
  const field = byFocus(b, "members|filter");
  field.value = "Bo";
  field.dispatchEvent(Object.assign(new Event("input"), { isComposing: true }));
  assert.equal(b.rowState("members").filter, "", "still composing");
  field.dispatchEvent(new Event("compositionend"));
  assert.equal(b.rowState("members").filter, "Bo");
  await opening;
  assert.equal(b.rowState("members").slot, null, "this server's lists take no search: the filter stays");
  assert.ok(!text(b).includes("Ada"), "filtered");
  // a server whose lists take the search slot: the slot takes over the text
  const c = block({ "GET /v1/version": version(["seats", "list-search"]), "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], profiles: [{ name: "member", assign: null }] }] }) },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [] } });
  await settle(); await settle();
  const open2 = c.openPicker("members", "fill");
  const f2 = byFocus(c, "members|filter");
  f2.value = "Bo";
  f2.dispatchEvent(new Event("input"));
  await open2;
  assert.equal(c.rowState("members").slot.value, "Bo");
});

test("seatSections: Try again after a failed read keeps the focus on the sections", async () => {
  resetFocus();
  const api = fakeApi({ "GET /v1/version": version(["seats"]), [`GET /v1/objects/${A}`]: { status: 500, body: { error_id: "internal", description: "object failed" } } });
  const box = document.createElement("div");
  await seatSections(box, { api, catalog: {}, id: A });
  const again = button(box, "Try again");
  again.focus();
  again.dispatchEvent(new Event("click"));
  await settle(); await settle();
  assert.notEqual(button(box, "Try again"), again, "a new section");
  assert.equal(document.activeElement, button(box, "Try again"));
});

// ---- review, third round ----
test("<base-room-seats>: the focus held over overlapping loads; the alert region is emptied after a read that succeeded", async () => {
  resetFocus();
  let fail = true;
  const b = block({ "GET /v1/rooms/r1/seats": () => {
    if (!fail) document.activeElement = document.body;
    return fail ? { status: 500, body: { error_id: "internal", description: "boom" } } : { body: answer() };
  } });
  await settle(); await settle();
  const alert = b.children.find((e) => e.getAttribute?.("role") === "alert");
  assert.equal(alert.textContent, "boom");
  fail = false;
  byFocus(b, "again").focus();
  // two loads at once: the second starts after the first dropped the focus to the body
  const [x, y] = await Promise.all([b.load(), b.load()]);
  assert.deepEqual([x, y], ["ok", "ok"]);
  assert.equal(alert.textContent, "", "nothing to say any more");
  assert.equal(focusKey(), "head", "\"Try again\" went: its row falls back to the heading, not the body");
});

test("<base-search-slot>: a text being composed is searched once it is done", async () => {
  await import("../components/search-slot.js");
  const s = document.createElement("base-search-slot");
  document.connect(s);
  s.delay = 0;
  const asked = [];
  s.search = async (text) => { asked.push(text); return { items: [], more: false }; };
  s.input.value = "Bo";
  s.input.dispatchEvent(Object.assign(new Event("input"), { isComposing: true }));
  await settle(); await settle();
  assert.deepEqual(asked, []);
  s.input.dispatchEvent(new Event("compositionend"));
  await settle(); await settle();
  assert.deepEqual(asked, ["Bo"]);
});

test("<base-room-seats>: a retired room kind still lets the caller leave its seat and take others off", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ retired: true, seats: [{ ...answer().seats[1], retired: true, holders: [{ id: A, type: "account", displayName: "Me", me: true, _may: { unseat: true } }, { id: B, type: "account", displayName: "Bob", _may: { unseat: true } }], _may: { seat: false, unseat: true, operation: false } }] }) },
    [`DELETE /v1/rooms/r1/seats/members/holders/${A}`]: { status: 204 } });
  await settle(); await settle();
  assert.match(text(b), /This room kind is no longer used\./);
  assert.ok(button(b, "Leave seat"));
  assert.ok(byFocus(b, `members|remove|${B}`), "others are taken off directly");
  assert.equal(button(b, "Fill seat…"), undefined);
  b.ask("members", A, "leave");
  assert.match(text(b), /Leave seat Members\?/);
  await b.confirm("members");
  assert.ok(b.api.calls.some((c) => c.method === "DELETE" && c.path === `/v1/rooms/r1/seats/members/holders/${A}`));
});

const memberSeat = (holders, o = {}) => answer({ seats: [{ ...answer().seats[1], holders, _may: { seat: true, unseat: true, operation: false }, ...o }] });
const bob = { id: B, type: "account", displayName: "Bob", _may: { unseat: true } };

test("<base-room-seats>: Leave on a seat a module fills sends the DELETE, not the operation", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: memberSeat([{ id: A, type: "account", displayName: "Me", me: true, _may: { unseat: true } }], { fill: "operation", operation: { name: "projects:addMember", title: "Add member" }, _may: { seat: false, unseat: false, operation: true } }) },
    [`DELETE /v1/rooms/r1/seats/members/holders/${A}`]: { status: 204 } });
  await settle(); await settle();
  b.ask("members", A, "leave");
  await b.confirm("members");
  assert.ok(b.api.calls.some((c) => c.method === "DELETE" && c.path === `/v1/rooms/r1/seats/members/holders/${A}`));
  assert.equal(b.api.calls.filter((c) => c.path.startsWith("/v1/modules/")).length, 0);
});

test("<base-room-seats>: a kind of a module that is not active: no section", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: { room: "r1", kind: "old:box", kindTitle: null, module: "old", seats: [], unknownKind: true } } });
  assert.equal(await b.load(), "absent");
  assert.equal(b.hidden, true);
});

for (const gone of [{ room: "r1", kind: null, seats: [] }, { room: "r1", kind: "projects:project", kindTitle: null, module: "projects", seats: [], unknownKind: true }]) {
  test(`<base-room-seats>: a refusal after which the room has no seats says the refusal, never "You left" (${gone.kind ? "unknownKind" : "kind null"})`, async () => {
    let reads = 0;
    const b = block({ "GET /v1/rooms/r1/seats": () => ({ body: ++reads > 1 ? gone : memberSeat([{ id: "me-id", type: "account", displayName: "Me", me: true, _may: { unseat: true } }]) }),
      "DELETE /v1/rooms/r1/seats/members/holders/me-id": { status: 404, body: { error_id: "seat.unknown", description: "no such seat", hint: "read the seats again" } } });
    await settle(); await settle();
    const said = [];
    b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
    b.ask("members", "me-id", "leave");
    assert.equal(await b.confirm("members"), false);
    assert.deepEqual(said, ["no such seat read the seats again"]);
    assert.doesNotMatch(text(b), /You left/);
  });
}

test("<base-room-seats>: a refusal after which the room is not readable says so, never \"You left\"", async () => {
  let reads = 0;
  const b = block({ "GET /v1/rooms/r1/seats": () => (++reads > 1 ? { status: 404, body: { error_id: "object.not_found" } } : { body: memberSeat([{ id: "me-id", type: "account", displayName: "Me", me: true, _may: { unseat: true } }]) }),
    "DELETE /v1/rooms/r1/seats/members/holders/me-id": { status: 409, body: { error_id: "seat.not_holder", description: "not a holder" } } });
  await settle(); await settle();
  const said = [];
  b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
  b.ask("members", "me-id", "leave");
  await b.confirm("members");
  assert.deepEqual(said, ["The room is no longer readable for you."]);
});

test("<base-room-seats>: after a write the room without a kind goes with what was done", async () => {
  let reads = 0;
  const b = block({ "GET /v1/rooms/r1/seats": () => ({ body: ++reads > 1 ? { room: "r1", kind: null, seats: [] } : memberSeat([bob]) }),
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: { status: 204 } });
  await settle(); await settle();
  const said = [];
  b.addEventListener("seats-gone", (e) => said.push(e.detail.message));
  b.ask("members", B, "remove");
  assert.equal(await b.confirm("members"), true);
  assert.deepEqual(said, ["Bob removed from Members."]);
});

test("<base-room-seats>: seat.retired is read again and shown at the row", async () => {
  let reads = 0;
  const b = block({ "GET /v1/rooms/r1/seats": () => { reads++; return { body: memberSeat([bob]) }; },
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: { status: 409, body: { error_id: "seat.retired", description: "kind retired" } } });
  await settle(); await settle();
  const before = reads;
  b.ask("members", B, "remove");
  await b.confirm("members");
  assert.equal(reads, before + 1, "read again");
  assert.equal(b.rowState("members").panel, "error");
  assert.match(text(b), /kind retired/);
});

test("<base-room-seats>: seat.unknown with the row gone after reading again: the refusal above the table, focus on the heading", async () => {
  resetFocus();
  let reads = 0;
  const other = { name: "lead", title: "Lead", fill: "grant", profiles: [], holders: [], hiddenHolders: 0, _may: { seat: true } };
  const b = block({ "GET /v1/rooms/r1/seats": () => ({ body: ++reads > 1 ? answer({ seats: [other] }) : answer({ seats: [other, memberSeat([bob]).seats[0]] }) }),
    [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: { status: 404, body: { error_id: "seat.unknown", description: "no such seat" } } });
  await settle(); await settle();
  b.ask("members", B, "remove");
  assert.equal(await b.confirm("members"), false);
  assert.equal(b.absent, false);
  assert.equal(b.rowState("members"), null);
  assert.match(text(b), /no such seat/);
  assert.equal(document.activeElement?.getAttribute?.("data-focus"), "head");
});

const heard = [];
for (const [how, again] of [["i3cm-changed from elsewhere", () => { for (const f of heard.splice(0)) f({ type: "i3cm-changed", target: {} }); }], ["Try again (load)", (b) => b.load()]]) {
  test(`<base-room-seats>: the notice of a refusal ends with the next reading: ${how}`, async () => {
    let reads = 0;
    const other = { name: "lead", title: "Lead", fill: "grant", profiles: [], holders: [], hiddenHolders: 0, _may: { seat: true } };
    // the block listens for i3cm-changed on the document: its listener is kept to call it
    const listen = document.addEventListener;
    document.addEventListener = (t, f) => { if (t === "i3cm-changed") heard.push(f); };
    let b;
    try {
      b = block({ "GET /v1/rooms/r1/seats": () => ({ body: ++reads > 1 ? answer({ seats: [other] }) : answer({ seats: [other, memberSeat([bob]).seats[0]] }) }),
        [`DELETE /v1/rooms/r1/seats/members/holders/${B}`]: { status: 404, body: { error_id: "seat.unknown", description: "no such seat" } } });
    } finally { document.addEventListener = listen; }
    await settle(); await settle();
    b.ask("members", B, "remove");
    await b.confirm("members");
    assert.match(text(b), /no such seat/, "kept by the reading right after the refusal");
    const before = reads;
    await again(b);
    await settle(); await settle();
    assert.ok(reads > before, "read again");
    assert.doesNotMatch(text(b), /no such seat/);
  });
}

test("<base-room-seats>: a person's account and an agent's account are said as such", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: memberSeat([{ id: A, type: "account", displayName: "Ada" }, { id: C, type: "account", title: "Bot" }, { id: B, type: "group", title: "Sales" }]) } });
  await settle(); await settle();
  assert.match(text(byFocus(b, `members|h|${A}`)), /Person: .*Ada/);
  assert.match(text(byFocus(b, `members|h|${C}`)), /Account: .*Bot/);
  assert.match(text(byFocus(b, `members|h|${B}`)), /Group: .*Sales/);
});

test("rightText reads the kernel's {sign, art, types}; older keys still count", () => {
  assert.equal(rightText({ sign: "+", art: ["read", "write"], types: ["rstest:Desk", "base:Room"] }), "read, write — rstest:Desk, base:Room");
  assert.equal(rightText({ sign: "+", art: "read", types: ["x:T"] }), "read — x:T", "one art as a string");
  assert.equal(rightText({ sign: "block", art: ["delete"], types: ["x:T"] }), "blocked: delete — x:T");
  assert.equal(rightText({ sign: "+", art: ["*"], types: ["*"] }, de), "alle Rechte — alle Typen");
  assert.equal(rightText({ sign: "+", art: ["place"], types: [] }), "place — all types");
  assert.equal(rightText({ kinds: ["read"], types: ["x:T"] }), "read — x:T", "the older key");
  assert.equal(rightText({ types: ["x:T"] }), "? — x:T");
});

test("the holder picker: a type name as displayName is no name; registered accounts stay (drones among them)", () => {
  const named = (x, type = "") => displayNameOf(x, { type });
  assert.equal(named({ id: A, displayName: "Ada" }, "base:Carrier"), "Ada");
  assert.equal(named({ id: A, displayName: "base:Carrier", types: ["base:Carrier", "base:PersonAccount"] }, "base:Carrier"), "", "no name, and not the id");
  assert.equal(named({ id: A, displayName: "base:PersonAccount", types: ["base:PersonAccount"], login: "ada" }, "base:Carrier"), "ada");
  assert.equal(named({ id: A, displayName: "", title: "Sales" }), "Sales");
  assert.equal(named({ id: A, displayName: "Note: urgent" }, "base:Carrier"), "Note: urgent", "a colon alone is no type name");
  const list = pickerCandidates([{ id: A, displayName: "base:Carrier", types: ["base:Carrier"], name: "ada" },
    { id: B, displayName: "Lead at X", seat: "projects:project/lead" },
    { id: C, displayName: "base:Carrier", types: ["base:Account", "base:Registered", "base:Carrier"] }, null, { displayName: "no id" }], "base:Carrier");
  assert.deepEqual(list.map((x) => [x.id, x.label]), [[A, "ada"], [C, ""]], "a candidate without a name has no label, never its id");
});

test("<base-room-seats>: picker options named by the list where no object is read, the live text names the holder as the seats read again do; a refusal of a choice shows its text at the row", async () => {
  let seated = false;
  const b = block({
    "GET /v1/rooms/r1/seats": () => ({ body: answer(seated ? { seats: [answer().seats[0], { ...answer().seats[1], holders: [{ id: A, type: "account", displayName: "Ada" }] }] } : {}) }),
    "GET /v1/profiles": { body: [{ name: "member", assign: "person" }] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "base:Carrier", types: ["base:Carrier"], login: "ada" },
      { id: C, displayName: "base:Carrier", types: ["base:Account", "base:Carrier", "base:Registered"] }] },
    "POST /v1/rooms/r1/seats/members/holders": ({ body }) => (body.holder === C
      ? { status: 400, body: { error_id: "seat.holder_invalid", description: "this holder cannot take the seat", params: { reason: "carrier" } } }
      : (seated = true, { status: 201, body: {} })),
  });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  assert.match(text(byFocus(b, `members|opt|${A}`)), /ada/);
  assert.ok(byFocus(b, `members|opt|${C}`), "a registered account is offered like any account");
  assert.doesNotMatch(text(b), /base:Carrier/);
  byFocus(b, `members|opt|${C}`).dispatchEvent(new Event("click"));
  await settle(); await settle(); await settle();
  assert.match(text(b), /this holder cannot take the seat/);
  assert.equal(b.rowState("members").panel, "error");
  b.closePanel("members");
  await b.openPicker("members", "fill");
  byFocus(b, `members|opt|${A}`).dispatchEvent(new Event("click"));
  await settle(); await settle(); await settle();
  assert.match(text(b), /Ada now holds Members\./, "named from the seats read again, not the picker label");
});

test("<base-room-seats>: the holder picker names carriers from their objects (a person, a module's carrier), never by id", async () => {
  // base:Carrier has no name rule: the list names every entry by the type name (crates/i3cm-core/src/i18n.rs
  // `names`: without a message the type's name). The objects come from POST /v1/objects/batch, the parts
  // as the kernel keeps them: a person's account (base:Account login, base:Person names) and a module's
  // carrier, an agent account with login and purpose (crates/i3cm-store/src/tenant.rs, carriers) and
  // base:Registered `<module>:<name>` (docs/developer/types.md, base:Registered).
  const objects = {
    [A]: { id: A, types: [{ type: "base:Person", implied: false, displayName: "Anna Arendt" }, { type: "base:PersonAccount", implied: false, displayName: "Login anna" }],
      parts: [{ attributes: { login: "anna" }, type: "base:Account" }, { attributes: {}, type: "base:Carrier" }, { attributes: { firstName: "Anna", lastName: "Arendt" }, type: "base:Person" }, { attributes: {}, type: "base:PersonAccount" }] },
    [C]: { id: C, types: [{ type: "base:AgentAccount", implied: false, displayName: "Agent system" }],
      parts: [{ attributes: { login: "system" }, type: "base:Account" }, { attributes: { purpose: "module tasks" }, type: "base:AgentAccount" }, { attributes: {}, type: "base:Carrier" }, { attributes: { key: "tasks:system" }, type: "base:Registered" }] },
  };
  const b = block({
    "GET /v1/rooms/r1/seats": { body: answer() },
    "GET /v1/profiles": { body: [{ name: "member", assign: "person" }] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ displayName: "base:Carrier", id: A, types: ["base:Carrier"] },
      { displayName: "base:Carrier", id: C, types: ["base:Carrier"] }, { displayName: "base:Carrier", id: B, types: ["base:Carrier"] }] },
    "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.map((id) => objects[id]).filter(Boolean), missing: body.ids.filter((id) => !objects[id]) } }),
  });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  await settle();
  assert.match(text(byFocus(b, `members|opt|${A}`)), /Anna Arendt/);
  assert.match(text(byFocus(b, `members|opt|${C}`)), /tasks:system/);
  assert.match(text(byFocus(b, `members|opt|${B}`)), /\(no name\)/, "not readable: a text, not the id");
  for (const id of [A, B, C]) assert.doesNotMatch(text(b), new RegExp(id));
  assert.doesNotMatch(text(b), /base:Carrier/);
});

test("<base-room-seats>: the names of a page overtaken while its objects are read are dropped", async () => {
  // the first page's batch read answers after "Load more" read the page again: only the newer one counts
  let first = null, reads = 0;
  const anna = { id: A, types: [{ type: "base:Person", implied: false, displayName: "Anna Arendt" }], parts: [{ attributes: { firstName: "Anna", lastName: "Arendt" }, type: "base:Person" }] };
  const b = block({
    "GET /v1/rooms/r1/seats": { body: answer() },
    "GET /v1/profiles": { body: [{ name: "member", assign: "person" }] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ displayName: "base:Carrier", id: A, types: ["base:Carrier"] }] },
    "POST /v1/objects/batch": () => (++reads === 1 ? new Promise((r) => { first = r; }) : { body: { objects: [anna], missing: [] } }),
  });
  await settle(); await settle();
  const opening = b.openPicker("members", "fill");
  for (let i = 0; i < 10 && !first; i++) await settle();
  assert.ok(first, "the first page's objects are being read");
  await b.morePicker("members");
  first({ body: { objects: [anna], missing: [] } });
  await opening; await settle();
  const opts = all(b).filter((e) => e.getAttribute("data-focus") === `members|opt|${A}`);
  assert.equal(opts.length, 1, "the overtaken page added nothing");
  assert.match(text(opts[0]), /Anna Arendt/);
});

test("<base-room-seats>: a holder the seats read again name only by id is said by the picker's label", async () => {
  let seated = false;
  const b = block({
    "GET /v1/rooms/r1/seats": () => ({ body: answer(seated ? { seats: [answer().seats[0], { ...answer().seats[1], holders: [{ id: A, type: "account" }] }] } : {}) }),
    "GET /v1/profiles": { body: [{ name: "member", assign: "person" }] },
    "GET /v1/types/base%3ACarrier/objects?limit=50&seats=false": { body: [{ id: A, displayName: "base:Carrier", types: ["base:Carrier"], login: "ada" }] },
    "POST /v1/rooms/r1/seats/members/holders": () => (seated = true, { status: 201, body: {} }),
  });
  await settle(); await settle();
  await b.openPicker("members", "fill");
  byFocus(b, `members|opt|${A}`).dispatchEvent(new Event("click"));
  await settle(); await settle(); await settle();
  assert.match(text(b), /ada now holds Members\./);
  assert.doesNotMatch(text(b), new RegExp(`${A} now holds`));
});

test("<base-room-seats>: the rights of a profile as the kernel names them", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer({ seats: [{ ...answer().seats[1], profiles: [{ name: "rstest:helper", title: "rstest:helper", rights: [{ sign: "+", art: ["read"], types: ["rstest:Desk", "base:Room"] }], assign: "person" }] }] }) } });
  await settle(); await settle();
  byFocus(b, "members|rights").dispatchEvent(new Event("click"));
  assert.match(text(b), /rstest:helper: read — rstest:Desk, base:Room/);
  assert.doesNotMatch(text(b), /\? —/);
});

test("<base-room-seats>: the scroll region of the table is named after the heading", async () => {
  const b = block({ "GET /v1/rooms/r1/seats": { body: answer() } }, { room: "r1", heading: "Project seats" });
  await settle(); await settle();
  assert.equal(byFocus(b, "scroll").getAttribute("aria-label"), "Project seats: table, scrolls sideways");
});

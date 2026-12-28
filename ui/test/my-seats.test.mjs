// "My seats" (a tab of "My settings"): the rows of GET /v1/me/seats (lib/seats.js) and
// <base-my-seats> against a fake api: the feature, links, "via group", leaving a seat, focus.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mySeatsAnswer, mySeatView, focusAfterLeave } from "../lib/seats.js";
import { SEATS_DE, CONSOLE_DE, BLOCKS_DE, SEARCH_DE } from "../lib/texts-de.js";
import { fakeApi, installDom, settle, resetFocus } from "../lib/testing.js";

const DE = { ...CONSOLE_DE, ...SEARCH_DE, ...BLOCKS_DE, ...SEATS_DE };
const de = (en) => DE[en] ?? en;
const R1 = "11111111-1111-4111-8111-111111111111", R2 = "22222222-2222-4222-8222-222222222222";
const P1 = "33333333-3333-4333-8333-333333333333", G = "44444444-4444-4444-8444-444444444444", ME = "55555555-5555-4555-8555-555555555555";

const my = (list) => mySeatsAnswer({ seats: list });
const rows = () => [
  { room: R1, roomTitle: "Room X", serves: [{ id: P1, title: "Project X" }], seat: "lead", seatTitle: "Lead", kind: "projects:project", kindTitle: "Project room", module: "projects", holder: ME, _may: { unseat: true } },
  { room: R1, roomTitle: "Room X", serves: [{ id: P1, title: "Project X" }], seat: "members", seatTitle: "Members", kind: "projects:project", kindTitle: "Project room", module: "projects", via: { id: G, title: "Sales" }, holder: ME, _may: { unseat: false } },
  { room: R2, roomTitle: "Team room", seat: "member", seatTitle: "Member", kind: "teams:team", kindTitle: "Team", module: "teams", holder: ME },
];

test("mySeatsAnswer: the entries of {seats}, via as {id, title?}, entries without room or seat left out", () => {
  const a = my(rows());
  assert.deepEqual(a.map((r) => r.key), [`${R1}|lead|`, `${R1}|members|${G}`, `${R2}|member|`]);
  assert.equal(a[0].via, null);
  assert.equal(a[1].via, G);
  assert.equal(a[1].viaTitle, "Sales");
  assert.equal(a[1].holder, ME, "the holder is the caller, also through a group");
  assert.deepEqual(a[0].serves, [{ id: P1, title: "Project X" }]);
  assert.deepEqual(a[2].serves, []);
  assert.equal(a[2].roomTitle, "Team room");
  assert.equal(a[2].readable, true);
  assert.deepEqual(mySeatsAnswer(rows()), [], "a bare list is not the answer");
  assert.deepEqual(mySeatsAnswer({ items: rows() }), []);
  const loose = my([{ room: R1, seat: "lead", kind: "projects:project", holder: ME },
    { room: R1 }, { seat: "lead" }, null, "x", { room: R1, seat: "lead", kind: "projects:project" }, { room: R1, seat: { name: "x" } }]);
  assert.equal(loose.length, 1, "incomplete and repeated entries are left out");
  assert.equal(loose[0].seatTitle, "lead", "a seat without a title shows its name");
  assert.equal(loose[0].kindTitle, "projects:project");
  assert.equal(loose[0].module, "projects", "the module from the kind");
  assert.equal(loose[0].holder, ME);
  assert.deepEqual(mySeatsAnswer(null), []);
  assert.deepEqual(mySeatsAnswer({}), []);
});

test("mySeatsAnswer: a room the caller does not read and a group without its title", () => {
  const [hidden, untitled] = my([
    { room: R2, seat: "owner", seatTitle: "Owner", kind: "teams:team", kindTitle: "Team", module: "teams", holder: ME, _may: { unseat: true } },
    { room: R1, roomTitle: "Room X", seat: "members", seatTitle: "Members", kind: "projects:project", kindTitle: "Project room", module: "projects", via: { id: G }, holder: ME, _may: { unseat: false } },
  ]);
  assert.equal(hidden.readable, false);
  const hv = mySeatView(hidden);
  assert.deepEqual(hv.links, [], "no link to a room the caller does not read");
  assert.equal(hv.roomText, "a room you cannot read");
  assert.equal(hv.label, "Owner at a room you cannot read (Team)", "the label names the room kind");
  assert.equal(mySeatView({ ...hidden, kindTitle: "" }).label, "Owner at a room you cannot read");
  assert.equal(hv.leave, true, "the holder leaves a seat also at a room it does not read");
  assert.equal(mySeatView(hidden, de).roomText, "ein für dich nicht lesbarer Raum");
  assert.equal(untitled.via, G);
  assert.equal(untitled.viaTitle, null);
  const uv = mySeatView(untitled);
  assert.equal(uv.viaText, "via a group you cannot read");
  assert.equal(uv.leave, false, "through a group: never Leave seat");
  assert.equal(mySeatView({ ...untitled, _may: { unseat: true } }).leave, false, "not even when _may says yes");
  assert.equal(mySeatView(untitled, de).viaText, "über eine für dich nicht lesbare Gruppe");
  assert.equal(mySeatView(hidden, de).label, "Owner an ein für dich nicht lesbarer Raum (Team)");
  // an empty title of a readable room or group shows the id
  const [emptyRoom, emptyGroup] = my([{ room: R2, roomTitle: "", seat: "s", kind: "teams:team", holder: ME },
    { room: R1, roomTitle: "Room X", seat: "m", kind: "projects:project", via: { id: G, title: "" }, holder: ME }]);
  assert.deepEqual([emptyRoom.readable, emptyRoom.roomTitle], [true, R2]);
  assert.equal(emptyGroup.viaTitle, G);
});

test("mySeatView: the room links to what it serves, else to itself; via group; Leave seat only for a direct seat", () => {
  const [lead, members, member] = my(rows()).map((r) => mySeatView(r));
  assert.deepEqual(lead.links, [{ id: P1, title: "Project X" }]);
  assert.equal(lead.label, "Lead at Project X");
  assert.equal(lead.leave, true);
  assert.equal(lead.aria, "Leave seat: Lead at Project X");
  assert.equal(lead.viaText, null);
  assert.equal(members.viaText, "via group Sales");
  assert.equal(members.leave, false, "through a group: not left here");
  assert.equal(members.aria, null);
  assert.deepEqual(member.links, [{ id: R2, title: "Team room" }]);
  assert.equal(member.leave, true, "_may absent: offered, the server decides");
  const refused = mySeatView(my([{ ...rows()[0], _may: { unseat: false } }])[0]);
  assert.equal(refused.leave, false);
  const { holder, ...noHolder } = rows()[0];
  assert.equal(mySeatView(my([noHolder])[0]).leave, false, "without its holder an entry cannot be left");
  const german = mySeatView(my(rows())[1], de);
  assert.equal(german.viaText, "über Gruppe Sales");
  assert.equal(mySeatView(my(rows())[0], de).aria, "Platz verlassen: Lead an Project X");
});

test("focusAfterLeave: the next row that offers Leave seat, else the heading", () => {
  const v = (key, leave) => ({ key, leave });
  const before = [v("a", true), v("b", true), v("c", false), v("d", true)];
  assert.equal(focusAfterLeave(before, "a", [v("b", true), v("c", false), v("d", true)]), "b");
  assert.equal(focusAfterLeave(before, "b", [v("a", true), v("c", false), v("d", true)]), "d", "a row without the action is skipped");
  assert.equal(focusAfterLeave(before, "d", [v("a", true), v("b", true), v("c", false)]), null, "the last: the heading");
  assert.equal(focusAfterLeave(before, "a", [v("c", false)]), null);
});

// ---- the component ----
installDom();
globalThis.CSS ??= { escape: (s) => s };
HTMLElement.prototype.contains ??= function (x) { for (let e = x; e; e = e.parentNode) if (e === this) return true; return false; };
const { BaseMySeats } = await import("../components/my-seats.js");

const version = (features) => ({ body: { features } });
function block(routes, { features = ["seats"] } = {}) {
  const b = document.createElement("base-my-seats");
  document.connect(b);
  b.api = fakeApi({ "GET /v1/version": version(features), ...routes });
  return b;
}
const text = (e) => (e == null ? "" : typeof e !== "object" ? String(e) : e.children?.length ? e.children.map(text).join("") : e.textContent ?? "");
const all = (e) => (e?.children ?? []).flatMap((c) => (c instanceof HTMLElement ? [c, ...all(c)] : []));
const byFocus = (root, key) => all(root).find((e) => e.getAttribute("data-focus") === key);
const focusKey = () => document.activeElement?.getAttribute?.("data-focus") ?? null;
const live = (b) => all(b).find((e) => e.getAttribute("role") === "status");
const K = { lead: `${R1}|lead|`, members: `${R1}|members|${G}`, member: `${R2}|member|` };

test("<base-my-seats>: without the feature seats nothing is asked but the version, and nothing shown", async () => {
  const b = block({}, { features: ["list-search"] });
  await settle(); await settle();
  assert.equal(b.unavailable, true);
  assert.equal(b.hidden, true);
  assert.deepEqual(b.api.calls.map((c) => `${c.method} ${c.path}`), ["GET /v1/version"]);
  assert.equal(all(b).filter((e) => e.localName === "table").length, 0);
});

test("<base-my-seats>: one row per seat, room as link, via group, Leave seat only on direct seats", async () => {
  const b = block({ "GET /v1/me/seats": { body: { seats: rows() } } });
  await settle(); await settle();
  assert.equal(b.getAttribute("aria-busy"), "false");
  const trs = all(b).filter((e) => e.localName === "tr" && e.getAttribute("data-key"));
  assert.equal(trs.length, 3);
  assert.match(text(trs[0]), /Project X/);
  assert.match(text(trs[0]), /Project room/);
  assert.match(text(trs[0]), /projects/);
  const links = all(b).filter((e) => e.localName === "a").map((a) => [a.getAttribute("href"), text(a)]);
  assert.deepEqual(links, [[`#a=_id&n=o:${P1}`, "Project X"], [`#a=_id&n=o:${P1}`, "Project X"], [`#a=_id&n=o:${R2}`, "Team room"]]);
  assert.match(text(trs[1]), /via group Sales/);
  assert.ok(byFocus(b, `${K.lead}|leave`));
  assert.equal(byFocus(b, `${K.lead}|leave`).getAttribute("aria-label"), "Leave seat: Lead at Project X");
  assert.equal(byFocus(b, `${K.members}|leave`), undefined, "through a group: no Leave seat");
  assert.ok(byFocus(b, `${K.member}|leave`));
  const th = all(b).filter((e) => e.localName === "th" && e.getAttribute("scope") === "row");
  assert.deepEqual(th.map((e) => text(e).replace(/via group.*/, "")), ["Lead", "Members", "Member"], "the seat is the row header");
  assert.equal(all(b).find((e) => e.localName === "table").getAttribute("aria-labelledby"), all(b).find((e) => e.localName === "h3").getAttribute("id"));
});

test("<base-my-seats>: Leave seat asks, cancelled goes back; confirmed it leaves, the row goes, the focus moves on", async () => {
  resetFocus();
  let list = rows();
  const b = block({ "GET /v1/me/seats": () => ({ body: { seats: list } }),
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: () => { list = list.filter((r) => r.seat !== "lead"); return { status: 204 }; },
    [`DELETE /v1/rooms/${R2}/seats/member/holders/${ME}`]: () => { list = list.filter((r) => r.seat !== "member"); return { status: 204 }; } });
  await settle(); await settle();
  const changed = [];
  b.addEventListener("i3cm-changed", (e) => changed.push(e.detail.room));
  byFocus(b, `${K.lead}|leave`).focus();
  b.ask(K.lead);
  assert.equal(focusKey(), `${K.lead}|question`, "the question takes the focus");
  assert.equal(byFocus(b, `${K.lead}|question`).getAttribute("role"), "group");
  assert.match(text(b), /Leave seat Lead at Project X\?/);
  assert.match(text(b), /You lose the rights of this seat\./);
  b.closePanel();
  assert.equal(focusKey(), `${K.lead}|leave`, "cancelled: back to the button");
  b.ask(K.lead);
  assert.equal(await b.confirm(), true);
  assert.equal(byFocus(b, `${K.lead}|leave`), undefined, "the row is gone");
  assert.equal(all(b).filter((e) => e.localName === "tr" && e.getAttribute("data-key")).length, 2);
  assert.equal(text(live(b)), "You left Lead at Project X.");
  assert.equal(focusKey(), `${K.member}|leave`, "the next row with the action (the group row has none)");
  assert.deepEqual(changed, [R1]);
  b.ask(K.member);
  assert.equal(await b.confirm(), true);
  assert.equal(focusKey(), "head", "no row left with the action: the heading");
  assert.equal(b.api.calls.filter((c) => c.path === "/v1/me").length, 0, "the holder comes from the entry");
});

test("<base-my-seats>: a refusal shows the server's text and hint at the row; a stale row is read again", async () => {
  resetFocus();
  const b = block({ "GET /v1/me/seats": { body: { seats: rows() } },
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: { status: 403, body: { error_id: "grant.reserved", description: "Invited agents cannot leave seats.", hint: "Ask the person." } } });
  await settle(); await settle();
  b.ask(K.lead);
  assert.equal(await b.confirm(), false);
  assert.equal(b.panel.panel, "error");
  assert.match(text(b), /Invited agents cannot leave seats\./);
  assert.match(text(b), /Ask the person\./);
  assert.equal(focusKey(), `${K.lead}|close`);
  b.closePanel();
  assert.equal(focusKey(), `${K.lead}|leave`);
  // seat.not_holder: what was shown is out of date; read again, the row is gone
  let reads = 0;
  const s = block({ "GET /v1/me/seats": () => ({ body: { seats: ++reads > 1 ? [rows()[2]] : rows() } }),
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: { status: 409, body: { error_id: "seat.not_holder", description: "not a holder" } } });
  await settle(); await settle();
  s.ask(K.lead);
  assert.equal(await s.confirm(), false);
  assert.equal(reads, 2, "read again");
  assert.equal(s.panel, null);
  assert.equal(focusKey(), "head");
});

test("<base-my-seats>: no seats, and a failed read with Try again", async () => {
  const empty = block({ "GET /v1/me/seats": { body: { seats: [] } } });
  await settle(); await settle();
  assert.match(text(empty), /You hold no seats\./);
  let fail = true;
  const b = block({ "GET /v1/me/seats": () => (fail ? { status: 500, body: { error_id: "internal", description: "boom", hint: "later" } } : { body: { seats: rows() } }) });
  await settle(); await settle();
  assert.match(text(b), /boom/);
  assert.ok(byFocus(b, "again"));
  fail = false;
  assert.equal(await b.load(), "ok");
  assert.equal(all(b).filter((e) => e.localName === "tr" && e.getAttribute("data-key")).length, 3);
});

test("<base-my-seats>: German, informal; every text of the block has a German entry", async () => {
  const b = document.createElement("base-my-seats");
  b.t = de;
  document.connect(b);
  b.api = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/me/seats": { body: { seats: rows() } } });
  await settle(); await settle();
  assert.match(text(b), /Meine Plätze/);
  assert.match(text(b), /über Gruppe Sales/);
  b.ask(K.lead);
  assert.match(text(b), /Platz Lead an Project X verlassen\?/);
  assert.match(text(b), /Du verlierst die Rechte dieses Platzes\./);
  const src = ["../components/my-seats.js", "../lib/seats.js"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  for (const [, args] of src.matchAll(/\b(?:T|t|this\.#T)\(([^()]*)\)/g)) for (const [, k] of args.matchAll(/"((?:[^"\\]|\\.)+)"/g)) keys.add(k);
  assert.ok(keys.size >= 10, `found ${keys.size} texts`);
  assert.deepEqual([...keys].filter((k) => !(k in DE)), []);
  assert.equal(de("My settings"), "Meine Einstellungen");
});

test("<base-my-seats>: the heading can be for a screen reader only; non-object rooms show as text", async () => {
  const b = document.createElement("base-my-seats");
  b.setAttribute("hide-heading", "");
  document.connect(b);
  b.api = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/me/seats": { body: { seats: [{ ...rows()[2], room: "not-a-uuid", roomTitle: "Odd room" }] } } });
  await settle(); await settle();
  assert.equal(all(b).find((e) => e.localName === "h3").getAttribute("class"), "sr-only");
  assert.equal(all(b).filter((e) => e.localName === "a").length, 0, "no link for an id that is not an object id");
  assert.match(text(b), /Odd room/);
});

test("<base-my-seats>: a room the caller does not read shows as text, and its seat can be left", async () => {
  const b = block({ "GET /v1/me/seats": { body: { seats: [{ room: R2, seat: "owner", seatTitle: "Owner", kind: "teams:team", kindTitle: "Team", module: "teams", holder: ME, _may: { unseat: true } },
    { room: R1, roomTitle: "Room X", seat: "m", seatTitle: "M", kind: "projects:project", kindTitle: "Project room", module: "projects", via: { id: G }, holder: ME, _may: { unseat: false } }] } } });
  await settle(); await settle();
  assert.equal(all(b).filter((e) => e.localName === "a").length, 1, "only the readable room links");
  assert.match(text(b), /a room you cannot read/);
  assert.match(text(b), /via a group you cannot read/);
  assert.ok(byFocus(b, `${R2}|owner||leave`));
  assert.equal(byFocus(b, `${R1}|m|${G}|leave`), undefined);
});

test("<base-my-seats>: Escape in the question closes it and gives the focus back", async () => {
  resetFocus();
  const b = block({ "GET /v1/me/seats": { body: { seats: rows() } } });
  await settle(); await settle();
  b.ask(K.lead);
  const q = byFocus(b, `${K.lead}|question`);
  let prevented = false;
  q.dispatchEvent({ type: "keydown", key: "Escape", preventDefault: () => { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(b.panel, null);
  assert.equal(focusKey(), `${K.lead}|leave`);
});

test("<base-my-seats>: a failed read after leaving keeps the other rows with the error and Try again", async () => {
  let reads = 0;
  const b = block({ "GET /v1/me/seats": () => (++reads > 1 ? { status: 503, body: { error_id: "server.busy", description: "busy" } } : { body: { seats: rows() } }),
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: { status: 204 } });
  await settle(); await settle();
  b.ask(K.lead);
  assert.equal(await b.confirm(), true);
  assert.deepEqual(b.rows.map((r) => r.key), [K.members, K.member]);
  assert.match(text(b), /busy/);
  assert.ok(byFocus(b, "again"));
  assert.equal(text(live(b)), "You left Lead at Project X.");
});

test("<base-my-seats>: 404, seat.unknown and seat.retired on leaving read the list again; a row gone shows the refusal above the table", async () => {
  for (const refusal of [{ status: 404, body: { error_id: "object.not_found", description: "no such room" } },
    { status: 400, body: { error_id: "seat.unknown", description: "no such seat" } },
    { status: 409, body: { error_id: "seat.retired", description: "kind retired" } }]) {
    resetFocus();
    let reads = 0;
    const b = block({ "GET /v1/me/seats": () => ({ body: { seats: ++reads > 1 ? [rows()[2]] : rows() } }),
      [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: refusal });
    await settle(); await settle();
    b.ask(K.lead);
    assert.equal(await b.confirm(), false);
    assert.equal(reads, 2, `${refusal.body.error_id}: read again`);
    assert.equal(b.panel, null);
    assert.equal(focusKey(), "head");
    assert.match(text(b.children[0]), new RegExp(refusal.body.description), "shown, not only said");
  }
  // a refusal that does not make the list stale is not followed by a read
  let reads = 0;
  const b = block({ "GET /v1/me/seats": () => { reads++; return { body: { seats: rows() } }; },
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: { status: 503, body: { error_id: "module.upgrade_pending", description: "update running" } } });
  await settle(); await settle();
  b.ask(K.lead);
  assert.equal(await b.confirm(), false);
  assert.equal(reads, 1);
  assert.equal(b.panel.panel, "error");
});

test("<base-my-seats>: i3cm-changed from elsewhere reads again, its own does not", async () => {
  const listeners = [];
  const had = [document.addEventListener, document.removeEventListener];
  document.addEventListener = (t, f) => { if (t === "i3cm-changed") listeners.push(f); };
  document.removeEventListener = () => {};
  try {
    let reads = 0;
    const b = block({ "GET /v1/me/seats": () => { reads++; return { body: { seats: rows() } }; } });
    await settle(); await settle();
    assert.equal(reads, 1);
    for (const f of listeners) f({ target: b });
    await settle(); await settle();
    assert.equal(reads, 1, "its own write: not read again by the event");
    const other = document.createElement("div");
    for (const f of listeners) f({ target: other });
    await settle(); await settle();
    assert.equal(reads, 2);
  } finally { [document.addEventListener, document.removeEventListener] = had; }
});

test("<base-my-seats>: a newer load() overtakes a running one", async () => {
  let release;
  const held = new Promise((r) => (release = r));
  let reads = 0;
  const b = block({ "GET /v1/me/seats": async () => {
    const n = ++reads;
    if (n === 2) { await held; return { body: { seats: rows() } }; }
    return { body: { seats: n === 1 ? rows() : [rows()[2]] } };
  } });
  await settle(); await settle();
  const first = b.load();
  await settle();
  assert.equal(reads, 2, "the first read is waiting for its answer");
  const second = b.load();
  assert.equal(await second, "ok");
  release();
  assert.equal(await first, "ok", "the older read resolves to the newer one's result");
  assert.deepEqual(b.rows.map((r) => r.key), [K.member], "the older answer is not shown");
});

test("<base-my-seats>: a refusal shown above the table goes with the next read that succeeds", async () => {
  let reads = 0;
  const b = block({ "GET /v1/me/seats": () => ({ body: { seats: ++reads > 1 ? [rows()[2]] : rows() } }),
    [`DELETE /v1/rooms/${R1}/seats/lead/holders/${ME}`]: { status: 409, body: { error_id: "seat.not_holder", description: "not a holder" } } });
  await settle(); await settle();
  b.ask(K.lead);
  assert.equal(await b.confirm(), false);
  assert.match(text(b.children[0]), /not a holder/);
  assert.equal(await b.load(), "ok");
  assert.doesNotMatch(text(b.children[0]), /not a holder/);
});

test("<base-my-seats>: with hide-heading the focus goes to the table, or to the note without seats", async () => {
  resetFocus();
  let list = [rows()[2]];
  const b = document.createElement("base-my-seats");
  b.setAttribute("hide-heading", "");
  document.connect(b);
  b.api = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/me/seats": () => ({ body: { seats: list } }),
    [`DELETE /v1/rooms/${R2}/seats/member/holders/${ME}`]: () => { list = []; return { status: 204 }; } });
  await settle(); await settle();
  b.focusHeading();
  assert.equal(document.activeElement.localName, "table");
  b.ask(K.member);
  assert.equal(await b.confirm(), true);
  assert.equal(focusKey(), "list");
  assert.equal(document.activeElement.localName, "p");
  assert.match(text(document.activeElement), /You hold no seats\./);
});

test("mySeatsAnswer: any via that is there is a group (fail closed)", () => {
  for (const via of [{}, { title: "Sales" }, { name: "sales" }, 7, true]) {
    const [r] = my([{ ...rows()[0], via }]);
    assert.notEqual(r.via, null, JSON.stringify(via));
    assert.equal(mySeatView(r).leave, false);
  }
  for (const via of [null, undefined, "", false]) assert.equal(my([{ ...rows()[0], via }])[0].via, null);
});

test("<base-my-seats>: a focus dropped while reading comes back; with hide-heading a target that is gone falls back to the table", async () => {
  resetFocus();
  const b = block({ "GET /v1/me/seats": { body: { seats: rows() } } });
  await settle(); await settle();
  byFocus(b, `${K.lead}|leave`).focus();
  const p = b.load();
  document.activeElement = document.body; // a disabled button lost the focus
  assert.equal(await p, "ok");
  assert.equal(focusKey(), `${K.lead}|leave`);
  // a focus moved elsewhere meanwhile stays there
  const outside = document.createElement("button");
  const q = b.load();
  outside.focus();
  await q;
  assert.equal(document.activeElement, outside);
  // hide-heading: "Try again" gone after a read that succeeds: the table, not the hidden heading
  resetFocus();
  let fail = true;
  const h = document.createElement("base-my-seats");
  h.setAttribute("hide-heading", "");
  document.connect(h);
  h.api = fakeApi({ "GET /v1/version": version(["seats"]), "GET /v1/me/seats": () => (fail ? { status: 500, body: { description: "boom" } } : { body: { seats: rows() } }) });
  await settle(); await settle();
  byFocus(h, "again").focus();
  fail = false;
  await h.load();
  assert.equal(document.activeElement.localName, "table");
});

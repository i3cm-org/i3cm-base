// The module console with room kinds and seats: the columns sign and condition, seats and the new
// reasons in the activation preview, reports (operator dry run, sync, lastSync) and refusals shown
// at the action.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { rightsPreview, activationPlan, mergeRights, compareRights, showsConditions, titleOf, seatProfiles, normalizeReport, reportEmpty, groupById,
  dryRunView, withdrawalsOf, syncResultView, lastSyncOf, moduleOfError, featuresOf, roomFeatures, paramLines } from "../lib/modules.js";
import { serverFeatures } from "../lib/features.js";
import { fakeApi, installDom, settle } from "../lib/testing.js";

const projects = {
  name: "projects", requires: ["base"], rooms: ["projects", { path: "projects-admin", kind: "admin" }],
  carriers: [{ name: "projects-bot", profiles: ["projects:bot"] }],
  roomKinds: [{ name: "project", title: { de: "Projektraum", en: "Project room" }, serves: { type: "projects:Project", via: "room" },
    seats: [
      { name: "manager", title: { de: "Leitung", en: "Lead" }, profiles: ["manager"], single: true, fill: "operation", operation: "projects:setLead" },
      { name: "members", title: { de: "Mitglieder", en: "Members" }, profiles: ["projects:member", 7], fill: "grant" },
    ] },
    { name: "old", title: "Old kind", retired: true, seats: [{ name: "x", profiles: "not a list" }] }],
  profiles: [
    { name: "projects:manager", rights: [
      { art: ["read", "write"], types: ["projects:Project"] },
      { art: ["read"], types: ["*"] },
      { art: ["grant"], types: ["projects:Project"] },
      { art: ["read"], types: ["projects:Project"], room: "root" },
    ] },
    { name: "projects:member", rights: [
      { art: ["read"], types: ["dms:Document"] },
      { art: ["delete"] },
    ] },
    { name: "projects:clerk", rights: [
      { sign: "+", art: ["write"], types: ["base:Folder"], room: "projects" },
      { art: ["place", "remove"], room: "projects" },
      { sign: "+", art: ["read"], types: ["projects:Project"], room: "projects" },
    ] },
    { name: "projects:bot", rights: [{ art: ["write"], types: ["base:Folder"], room: "projects" }] },
    // a person profile at no seat whose right names no room: it acts where the profile is assigned
    { name: "projects:viewer", rights: [{ art: ["read"], types: ["projects:Project"] }] },
  ],
};
const catalog = { modules: [{ name: "base", requires: [], rooms: [], profiles: [] }, projects], types: [] };

test("sign and condition columns only for minus, block or a condition; plus and no sign do not count", () => {
  assert.equal(showsConditions([{ sign: "+" }, { sign: null }, {}]), false);
  assert.equal(showsConditions([{ sign: "+" }, { sign: "-" }]), true);
  assert.equal(showsConditions([{ sign: "block" }]), true);
  assert.equal(showsConditions([{ sign: "+", when: "owner = %me" }]), true);
  assert.equal(showsConditions([{ sign: "+", when: "" }]), false);
  assert.equal(showsConditions(null), false);
});

test("with room kinds: seat profiles have the room of the seat; reserved kinds, *, other modules' types, room rights and folders are red", () => {
  const r = rightsPreview(catalog, "projects", { rooms: true });
  const row = (profile, art, room) => r.find((x) => x.profile === profile && x.art.join() === art && (room === undefined || x.room === room));
  assert.deepEqual([...seatProfiles(projects)].sort(), ["projects:manager", "projects:member"]);
  const own = row("projects:manager", "read,write");
  assert.deepEqual([own.room, own.seat, own.color, own.reasons], [null, true, "green", []], "a seat right on own types, no sign: green");
  assert.deepEqual([row("projects:manager", "read", null).color, row("projects:manager", "read", null).reasons], ["red", ["any-type"]]);
  assert.deepEqual(row("projects:manager", "grant").reasons, ["reserved-art"]);
  assert.equal(row("projects:manager", "grant").color, "red");
  // a seat profile's right that names a room is judged by that room (the kernel refuses it, but shown honestly)
  const fixed = row("projects:manager", "read", "root");
  assert.deepEqual([fixed.seat, fixed.color, fixed.reasons], [undefined, "red", ["root"]]);
  assert.deepEqual(row("projects:member", "read").reasons, ["foreign-type"]);
  const broad = row("projects:member", "delete");
  assert.deepEqual([broad.color, broad.reasons, broad.typeless, broad.seat], ["red", ["rights.room_art_broad"], true, true]);
  // a person profile with a room of its own
  assert.deepEqual(row("projects:clerk", "write").reasons, ["foreign-type", "rights.folder_broad"]);
  assert.equal(row("projects:clerk", "write").room, "projects");
  assert.deepEqual([row("projects:clerk", "place,remove").reasons, row("projects:clerk", "place,remove").color], [["rights.room_art_broad"], "red"]);
  assert.equal(row("projects:clerk", "read").color, "green");
  // a profile only the module's carrier holds is no profile of people: no folder reason
  assert.deepEqual(row("projects:bot", "write").reasons, ["foreign-type"]);
  assert.ok(!r.some((x) => x.profile === "projects:clerk" && x.seat), "a profile at no seat keeps its room");
  const loose = row("projects:viewer", "read");
  assert.deepEqual([loose.room, loose.unfixed, loose.seat, loose.color, loose.reasons], [null, true, undefined, "green", []],
    "a right without a room at no seat acts where its profile is assigned: no room of another module");
  assert.ok(r.some((x) => x.room === "projects" && x.color === "green"), "an own room given as an object counts as own");
});

test("a profile a seat profile includes stands at the seat too: its reserved kinds stay red", () => {
  const mod = { name: "projects", rooms: ["projects"], roomKinds: [{ name: "project", seats: [{ name: "lead", profiles: ["lead"] }] }],
    profiles: [
      { name: "projects:lead", includes: ["projects:core", "dms:reader"], rights: [] },
      { name: "projects:core", includes: ["projects:deep"], rights: [{ art: ["remove"], types: ["projects:Project"] }] },
      { name: "projects:deep", rights: [{ art: ["read"], types: ["projects:Project"] }] },
      { name: "projects:other", rights: [{ art: ["read"], types: ["projects:Project"] }, { art: ["read"], types: ["*"], room: "" }, { art: ["read"], types: ["dms:Document"] }] },
    ] };
  assert.deepEqual([...seatProfiles(mod)].sort(), ["projects:core", "projects:deep", "projects:lead"], "own includes, also deeper; not other modules'");
  const r = rightsPreview({ modules: [{ name: "base", rooms: [], profiles: [] }, mod], types: [] }, "projects", { rooms: true });
  const core = r.find((x) => x.profile === "projects:core" && !x.extra);
  assert.deepEqual([core.seat, core.unfixed, core.color, core.reasons], [true, undefined, "red", ["reserved-art"]]);
  const other = r.filter((x) => x.profile === "projects:other");
  assert.deepEqual(other.map((x) => [x.seat, x.unfixed, x.room, x.color, x.reasons]), [
    [undefined, true, null, "green", []],
    [undefined, true, null, "red", ["any-type"]],
    [undefined, true, null, "red", ["foreign-type"]]], "room \"\" counts as no room; types are still judged");
});

test("without room kinds the preview stays as before: no seats, no new reasons, a missing sign is not a plus", () => {
  const r = rightsPreview(catalog, "projects");
  const own = r.find((x) => x.profile === "projects:manager" && x.art.join() === "read,write");
  assert.equal(own.room, undefined);
  assert.ok(!("seat" in own));
  assert.equal(own.color, "green", "no sign: not counted as plus (as before)");
  assert.deepEqual(own.reasons, ["room"]);
  const loose = r.find((x) => x.profile === "projects:viewer");
  assert.deepEqual([loose.room, "unfixed" in loose, loose.reasons], [undefined, false, ["room"]], "without room kinds as before");
  assert.ok(!r.some((x) => x.reasons.some((y) => y.startsWith("rights.") || y === "reserved-art")));
});

test("the plan names rooms with their kind, room kinds with their seats; a module without them has none", () => {
  const p = activationPlan(catalog, "projects");
  assert.deepEqual(p.rooms, ["projects", "projects-admin (admin)"]);
  assert.deepEqual(p.roomKinds.map((k) => [k.name, k.retired, k.seats.map((s) => [s.name, s.fill, s.single, s.profiles])]),
    [["project", false, [["manager", "operation", true, ["manager"]], ["members", "grant", false, ["projects:member"]]]], ["old", true, [["x", null, false, []]]]]);
  assert.deepEqual(activationPlan(catalog, "base").roomKinds, []);
  assert.equal(titleOf({ de: "Leitung", en: "Lead" }, "de"), "Leitung");
  assert.equal(titleOf({ de: "Leitung", en: "Lead" }, "fr"), "Lead");
  assert.equal(titleOf("Lead", "de"), "Lead");
  assert.equal(titleOf(null), "");
});

test("the server's reasons win for red rows; a row only the server lists without room is a seat row", () => {
  const preview = rightsPreview(catalog, "projects", { rooms: true });
  const answered = preview.map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color }));
  answered[0] = { ...answered[0], color: "red", reasons: ["rights.folder_broad"] };
  answered.push({ profile: "projects:x", art: ["remove"], types: [], room: null, color: "red", reason: "rights.room_art_broad" });
  const m = mergeRights(preview, answered);
  assert.deepEqual(m[0].reasons, ["rights.folder_broad"]);
  assert.equal(m[0].seat, true, "the catalog's seat mark stays");
  const extra = m.find((x) => x.profile === "projects:x");
  assert.deepEqual([extra.seat, extra.reasons, extra.sign], [true, ["rights.room_art_broad"], null]);
  const plain = mergeRights(preview, preview.map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color })));
  assert.deepEqual(plain.find((x) => x.art.join() === "grant").reasons, ["reserved-art"]);
});

test("red for a reason only the browser judges stays red when the server answers green, and is no deviation", () => {
  const preview = rightsPreview(catalog, "projects", { rooms: true });
  const green = preview.map(({ profile, art, types, room }) => ({ profile, art, types, room: room ?? "", color: "green" }));
  const m = mergeRights(preview, green);
  const row = (profile, art) => m.find((x) => x.profile === profile && x.art.join() === art && !x.extra);
  assert.deepEqual([row("projects:manager", "grant").color, row("projects:manager", "grant").reasons, row("projects:manager", "grant").browserRed], ["red", ["reserved-art"], true]);
  assert.deepEqual([row("projects:member", "delete").color, row("projects:member", "delete").reasons], ["red", ["rights.room_art_broad"]]);
  assert.deepEqual(row("projects:clerk", "write").reasons, ["rights.folder_broad"], "a reason the server judges (types) gives way, the folder reason stays");
  assert.deepEqual([row("projects:manager", "read").color, row("projects:manager", "read").reasons], ["green", []], "* is the server's to judge");
  assert.deepEqual([row("projects:member", "read").color, row("projects:member", "read").reasons], ["green", []], "a type of another module as well");
  assert.deepEqual(compareRights(m, green), [], "after activation the same green answer is no deviation");
  // a row the dry run answered red is the server's: a green activation answer differs
  const red = mergeRights(preview, preview.map(({ profile, art, types, room }) => ({ profile, art, types, room: room ?? "", color: "red" })));
  const redGrant = red.find((x) => x.profile === "projects:manager" && x.art.join() === "grant");
  assert.deepEqual([redGrant.reasons, redGrant.browserRed], [["reserved-art"], undefined]);
  assert.ok(compareRights(red, green).some((d) => d.kind === "color" && d.right.art.join() === "grant"));
  // the server's own reasons and the browser's stand side by side
  const both = mergeRights(preview, [{ profile: "projects:manager", art: ["grant"], types: ["projects:Project"], room: "", color: "red", reasons: ["room"] }]);
  assert.deepEqual(both[0].reasons, ["room", "reserved-art"]);
  // a minus row with a browser reason stays green
  const minus = mergeRights([{ profile: "p:x", sign: "-", art: ["grant"], types: ["p:T"], room: null, seat: true, color: "green", reasons: ["reserved-art"] }],
    [{ profile: "p:x", art: ["grant"], types: ["p:T"], room: "", color: "green" }]);
  assert.deepEqual([minus[0].color, minus[0].reasons], ["green", []]);
  assert.deepEqual(compareRights(preview, green).map((d) => d.right.profile + " " + d.right.art.join()).sort(),
    ["projects:bot write", "projects:clerk write", "projects:manager read", "projects:manager read", "projects:member read"], "against the catalog only the reasons the server judges differ");
});

test("a seat profile's right the server names with room \"\" is the catalog's row at the room of the seat", () => {
  const preview = rightsPreview(catalog, "projects", { rooms: true });
  const seatRows = preview.filter((r) => r.seat);
  assert.ok(seatRows.length, "the catalog has seat rows");
  const answered = preview.map(({ profile, art, types, room, color }) => ({ profile, art, types, room: room === null ? "" : room, color: "red" }));
  const m = mergeRights(preview, answered);
  assert.equal(m.length, preview.length, "no row added: each matches its catalog row");
  // each row keeps the reasons of its catalog row (the server marks all red, the catalog says why)
  m.forEach((r, i) => {
    assert.equal(r.source, "server");
    assert.deepEqual(r.reasons, preview[i].reasons.length ? preview[i].reasons : ["server"], `${r.profile} ${r.art}`);
    if (preview[i].seat) assert.equal(r.room, null);
  });
  // after activation the server answers the same rights with room "": no deviation
  assert.deepEqual(compareRights(m, answered), []);
  assert.deepEqual(compareRights(preview.map((r) => ({ ...r, color: "red" })), answered), []);
  // a row only the server lists with room "" of a profile the catalog has at no seat has no fixed room
  const loose = mergeRights(preview, [{ profile: "projects:viewer", art: ["write"], types: ["projects:Project"], room: "", color: "green" }]).find((r) => r.art.join() === "write" && r.profile === "projects:viewer");
  assert.deepEqual([loose.unfixed, loose.seat, loose.room], [true, undefined, null]);
  // the catalog's room-less row and the server's room "" are the same right: kept unfixed, no deviation
  const viewer = preview.find((r) => r.profile === "projects:viewer");
  const both = mergeRights(preview, [{ profile: "projects:viewer", art: ["read"], types: ["projects:Project"], room: "", color: "green" }]);
  assert.equal(both.find((r) => r.profile === "projects:viewer").unfixed, true);
  assert.deepEqual(compareRights([viewer], [{ profile: "projects:viewer", art: ["read"], types: ["projects:Project"], room: "", color: "green" }]), []);
  // also for a profile whose catalog rows all name a room
  const clerk = mergeRights(preview, [{ profile: "projects:clerk", art: ["read"], types: ["projects:Document"], room: "", color: "green" }]).find((r) => r.types.join() === "projects:Document");
  assert.deepEqual([clerk.unfixed, clerk.seat], [true, undefined]);
  // a row only the server lists with room "" of a profile the catalog does not know is a seat row
  const only = mergeRights([], [{ profile: "projects:y", art: ["read"], types: ["projects:Project"], room: "", color: "green" }]);
  assert.deepEqual([only[0].room, only[0].seat], [null, true]);
});

const kernelReport = { changes: ["profile projects:manager updated", { id: "types.supertype_added", params: { type: "projects:Project" } }],
  withdraws: [{ id: "block_removed", params: { profile: "projects:archived" } }, { id: "seats.removed", params: { seat: "old", holders: 3 } }, { id: "x.taken", params: {} }],
  warnings: [{ id: "seats.single_violated", params: { seat: "manager", holders: 2 } }, "agent y keeps an old profile"] };

test("reports have a fixed form: changes, withdraws, warnings; withdraws grouped in the known order, unknown ids after", () => {
  const r = normalizeReport(kernelReport);
  assert.deepEqual(groupById(r.withdraws).map((g) => [g.id, g.known, g.items.length]), [["seats.removed", true, 1], ["block_removed", true, 1], ["x.taken", false, 1]]);
  assert.deepEqual(groupById(r.warnings).map((g) => g.id), ["seats.single_violated", null], "texts without id last");
  assert.deepEqual(r.changes[0], { text: "profile projects:manager updated" });
  assert.equal(normalizeReport([]), null);
  assert.equal(normalizeReport({ withdrawals: [] }), null, "another form is not read");
  assert.equal(normalizeReport("x"), null);
  assert.equal(reportEmpty(normalizeReport({ changes: [] })), true);
  assert.equal(reportEmpty(r), false);
  assert.deepEqual(paramLines({ seat: "old", holders: 3, list: ["a"] }), ["seat: old", "holders: 3", 'list: ["a"]']);
  assert.deepEqual(paramLines(null), []);
});

test("the operator's dry run is read only in the kernel's form", () => {
  const v = dryRunView({ dry_run: true, module: "projects", version: "2.0.0", tenants: [{ tenant: "u1", name: "acme", report: kernelReport }, { tenant: "u2", name: "beta" }, null] });
  assert.deepEqual(v.tenants.map((t) => [t.name, t.report?.withdraws.length ?? null]), [["acme", 3], ["beta", null]], "a tenant without a readable report has none");
  assert.deepEqual(withdrawalsOf(v.tenants).map((g) => [g.id, g.items.map((x) => x.tenant)]), [["seats.removed", ["acme"]], ["block_removed", ["acme"]], ["x.taken", ["acme"]]]);
  assert.equal(dryRunView({ tenants: [] }), null, "no dry_run: true");
  assert.equal(dryRunView({ dry_run: true }), null, "no tenants");
  assert.equal(dryRunView([{ id: "seats.removed" }]), null);
  assert.equal(dryRunView(null), null);
});

test("the sync result: today's lists per tenant, failed modules as errors, a report per tenant later", () => {
  const v = syncResultView({ status: "done", tenants: [
    { tenant: "a1", changes: ["projects: placement rules applied (3 objects)"], warnings: ["agent x"], failed: [], frozenSkipped: 0, requiresUnmet: [] },
    { tenant: "b1", changes: [], warnings: [], failed: [{ error_id: "module.hook_failed", description: "hook failed", params: { module: "mail" } }] },
    { tenant: "c1", name: "gamma", report: kernelReport }] });
  assert.equal(v.status, "done");
  assert.deepEqual(v.tenants.map((t) => [t.name, t.changes.length, t.warnings.length, t.failed.length, t.withdraws.length]), [["a1", 1, 1, 0, 0], ["b1", 0, 0, 1, 0], ["gamma", 2, 2, 0, 3]]);
  assert.deepEqual(syncResultView({ status: "failed", error: "lock timeout" }), { status: "failed", error: "lock timeout", tenants: [] });
  assert.equal(syncResultView(null), null);
});

test("lastSync: {at, report} in the kernel's form; none without it or in another form", () => {
  assert.equal(lastSyncOf({ name: "x" }), null);
  assert.deepEqual(lastSyncOf({ lastSync: { at: "2026-12-28T10:00:00Z", report: { changes: [], withdraws: [{ id: "seats.removed" }], warnings: [] } } }).report.withdraws, [{ id: "seats.removed", params: null, description: null, hint: null, text: null }]);
  assert.equal(lastSyncOf({ lastSync: [{ id: "seats.removed" }] }), null);
  assert.equal(lastSyncOf({ lastSync: { at: "x" } }), null);
  assert.equal(lastSyncOf({ lastSync: "text" }), null);
});

test("errors of a module are told apart from errors of the server; features are read from the version", () => {
  const mods = ["base", "projects", "mail", "folder"];
  assert.equal(moduleOfError({ error_id: "projects.lead_human_only" }, mods), "projects");
  assert.equal(moduleOfError({ error_id: "lock.held" }, mods), null);
  assert.equal(moduleOfError({ error_id: "seat.single_taken" }, mods), null);
  assert.equal(moduleOfError({ error_id: "base.x" }, mods), null);
  assert.equal(moduleOfError({ error_id: "folder.cycle" }, mods), null, "a module named like a namespace of the server is not guessed");
  assert.equal(moduleOfError({ error_id: "mail.x" }, mods), "mail", "mail is a module, not a namespace of the server");
  assert.equal(moduleOfError({ error_id: "x_y.z", params: { module: "mail" } }, mods), "mail", "params.module names the module");
  assert.equal(moduleOfError({ error_id: "module.development_only", params: { module: "projects" } }, mods), null, "the server's refusal naming a module stays the server's");
  assert.equal(moduleOfError({ error_id: "account.x" }, [...mods, "account"]), null);
  assert.equal(moduleOfError(new Error("plain"), mods), null);
  assert.deepEqual(featuresOf({ features: ["seats", 3, "list-search"] }), ["seats", "list-search"]);
  assert.deepEqual(featuresOf(null), []);
  assert.equal(roomFeatures(["room-kinds"]), true);
  assert.equal(roomFeatures(["seats"]), true);
  assert.equal(roomFeatures(["folders", "list-search"]), false);
  assert.equal(roomFeatures(null), false);
});

test("the server's features are read once; a failed read is asked again", async () => {
  let fail = true;
  const api = fakeApi({ "GET /v1/version": () => (fail ? { status: 503, body: { error_id: "tenant.syncing" } } : { body: { features: ["seats"] } }) });
  await assert.rejects(serverFeatures(api));
  fail = false;
  assert.deepEqual([...await serverFeatures(api)], ["seats"]);
  assert.deepEqual([...await serverFeatures(api)], ["seats"]);
  assert.equal(api.calls.length, 2, "the good answer is kept");
});

// ---- the component ----
installDom();
const { BaseModuleConsole } = await import("../components/module-console.js");
assert.ok(BaseModuleConsole);
const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
const find = (e, pred) => { for (const c of e?.children ?? []) { if (c instanceof HTMLElement) { if (pred(c)) return c; const f = find(c, pred); if (f) return f; } } return null; };
const byClass = (e, cls) => find(e, (x) => x.getAttribute("class") === cls);
const byFocus = (e, f) => find(e, (x) => x.getAttribute("data-focus") === f);
const deferred = () => { let resolve; const p = new Promise((r) => (resolve = r)); return { p, resolve }; };

const modules = [{ name: "base", active: true, requires: [], version: "0.13.0" }, { name: "projects", active: false, requires: ["base"] }];
const dry = (change = (a) => a) => ({ body: change({ module: "projects", txn: 0, dry_run: true,
  rights: rightsPreview(catalog, "projects", { rooms: true }).map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color })) }) });
function tenantConsole(routes = {}, features = ["seats", "room-kinds"]) {
  const c = document.createElement("base-module-console");
  c.api = fakeApi({ "GET /v1/modules": { body: modules }, "GET /v1/catalog": { body: catalog },
    ...(features ? { "GET /v1/version": { body: { version: "0.13.0", features } } } : {}),
    "POST /v1/modules/projects/activate?dry_run=true": dry(), ...routes });
  return c;
}

test("the preview shows room kinds and seats on a server with seats, and none without", async () => {
  const c = tenantConsole({ "POST /v1/modules/projects/activate?dry_run=true": dry((a) => ({ ...a, rights: [...a.rights, { profile: "projects:y", art: ["read"], types: ["x:Y"], room: "projects", color: "red", reasons: ["rights.something_new"] }] })) });
  document.connect(c);
  await settle(); await settle();
  assert.deepEqual(c.features, ["seats", "room-kinds"]);
  await c.prepare("projects").checked;
  const all = text(c);
  assert.ok(all.includes("Room kinds"));
  assert.ok(all.includes("projects-admin (admin)"), "a room with a kind is named with it");
  assert.ok(all.includes("Project room") && all.includes("Lead") && all.includes("Members"), "titles in the page's language (English here)");
  assert.ok(all.includes("at most one holder") && all.includes("several holders") && all.includes("only by an operation of the module") && all.includes("projects:setLead"));
  assert.ok(all.includes("This room kind is no longer used."));
  assert.ok(all.includes("room of the seat"));
  assert.ok(all.includes("where the profile is assigned"), "a right without a room at no seat");
  assert.ok(all.includes("in the whole room, every object"), "typeless delete: every object");
  assert.ok(all.includes("in the whole room, every readable object; in the whole room, every object"), "place reads, remove does not");
  assert.ok(all.includes("a reserved right at a seat") && all.includes("a right in the whole room, without types"));
  assert.ok(all.includes("write on folders reaches every folder in the room"));
  assert.ok(all.includes("rights.something_new"), "a reason the console does not know is shown as named");
  const scroll = find(c, (x) => x.getAttribute("class") === "rs-scroll" && !!byClass(x, "mc-rights"));
  assert.deepEqual([scroll?.getAttribute("role"), scroll?.getAttribute("tabindex"), scroll?.getAttribute("aria-label")], ["region", "0", "Rights of projects: table, scrolls sideways"]);
  assert.equal(scroll.getAttribute("data-focus"), "rights-projects", "focus comes back after a render");
  const head = text(byClass(c, "mc-rights").children[1]);
  assert.ok(!head.includes("Sign") && !head.includes("Condition"), head);

  const old = tenantConsole({}, null);
  document.connect(old);
  await settle(); await settle();
  assert.equal(old.features, null, "a server that does not answer has no features (and is asked again)");
  await old.prepare("projects").checked;
  const o = text(old);
  assert.ok(!o.includes("Room kinds") && !o.includes("room of the seat"));
  await old.load();
  assert.equal(old.api.calls.filter((x) => x.path === "/v1/version").length, 2, "a failed read is not kept");
});

test("features that arrive after the preview was made make it again", async () => {
  const gate = deferred();
  const c = tenantConsole({ "GET /v1/version": () => gate.p.then(() => ({ body: { features: ["seats"] } })) });
  document.connect(c);
  await settle();
  const p = c.prepare("projects");
  await p.checked;
  assert.ok(!text(c).includes("Room kinds"), "not known yet: as on a server without them");
  gate.resolve();
  await settle(); await settle();
  assert.ok(c.prepared !== p, "made again");
  await c.prepared.checked;
  assert.ok(text(c).includes("Room kinds"));
});

test("the columns sign and condition appear when a row has a minus right or a condition", async () => {
  const cat = { modules: [{ name: "base", rooms: [], profiles: [] }, { name: "projects", requires: ["base"], rooms: ["projects"], profiles: [
    { name: "projects:a", rights: [{ sign: "+", art: ["read"], types: ["projects:P"], room: "projects" }, { sign: "-", art: ["delete"], types: ["projects:P"], room: "projects" }] }] }], types: [] };
  const c = tenantConsole({ "GET /v1/catalog": { body: cat }, "POST /v1/modules/projects/activate?dry_run=true": { status: 422, body: { error_id: "x", description: "no" } } }, []);
  document.connect(c);
  await settle(); await settle();
  await c.prepare("projects").checked;
  const head = text(byClass(c, "mc-rights").children[1]);
  assert.ok(head.includes("Sign") && head.includes("Condition"), head);
});

test("the module list shows the last sync of a module, withdrawals first, open across renders; nothing without lastSync", async () => {
  const mods = [{ name: "base", active: true, requires: [], version: "0.13.0", lastSync: { at: null, report: { changes: [], withdraws: [], warnings: [] } } },
    { name: "projects", active: true, requires: ["base"], lastSync: { at: "2026-12-28T10:00:00Z", report: {
      changes: ["profile updated"], warnings: [{ id: "seats.single_violated", params: { seat: "manager" } }],
      withdraws: [{ id: "seats.removed", params: { seat: "old", holders: 2 } }] } } },
    { name: "mail", active: true, requires: ["base"] }];
  const c = tenantConsole({ "GET /v1/modules": { body: mods } });
  document.connect(c);
  await settle(); await settle();
  const row = (n) => find(c, (e) => e.getAttribute("data-module") === n);
  assert.ok(text(row("base")).includes("Last sync: nothing to report"));
  const p = text(row("projects"));
  assert.ok(p.includes("Last sync ") && p.includes(": 1 withdrawal, 2 notices"), p);
  assert.ok(!p.includes("2026-12-28T10:00:00Z"), "the time is formatted");
  assert.ok(p.indexOf("seats.removed") < p.indexOf("profile updated") && p.indexOf("profile updated") < p.indexOf("seats.single_violated"), "withdrawals, changes, warnings");
  assert.ok(p.includes("holders: 2"));
  assert.ok(!text(row("mail")).includes("Last sync"));
  const details = byClass(row("projects"), "mc-last-sync");
  assert.equal(details.hasAttribute("open"), false);
  details.dispatchEvent({ type: "toggle", target: { open: true } });
  c.render();
  assert.equal(byClass(row("projects"), "mc-last-sync").hasAttribute("open"), true, "stays open");
});

test("a dry run that answers the browser's own reasons green keeps them red: acceptance needed and kept, no difference after", async () => {
  const green = (a) => ({ ...a, rights: a.rights.map((r) => ({ ...r, color: "green" })) });
  const granted = rightsPreview(catalog, "projects", { rooms: true }).map(({ profile, art, types, room }) => ({ profile, art, types, room: room ?? "", color: "green" }));
  const gate = deferred();
  const c = tenantConsole({ "POST /v1/modules/projects/activate?dry_run=true": () => gate.p.then(() => dry(green)),
    "POST /v1/modules/projects/activate": { body: { module: "projects", txn: 8, rights: granted } } });
  document.connect(c);
  await settle(); await settle();
  const p = c.prepare("projects");
  await settle();
  assert.equal(await c.activate(), null, "red rights must be accepted first");
  // accepted while the dry run is still out: its green answer brings no red the person had not seen
  c.accept();
  gate.resolve();
  await p.checked;
  const grant = p.steps[0].rights.find((r) => r.profile === "projects:manager" && r.art.join() === "grant");
  assert.deepEqual([grant.color, grant.browserRed], ["red", true]);
  assert.deepEqual([p.accepted, p.reaccept ?? false], [true, false], "the acceptance stays");
  await c.activate();
  const res = byClass(c, "panel mc-result");
  assert.ok(text(res).includes("projects is active"));
  assert.equal(byClass(res, "error mc-diff"), null, "no difference for rows only the browser kept red");
});

test("a refusal of the activation is shown at the action, a module's refusal named as such", async () => {
  const c = tenantConsole({ "POST /v1/modules/projects/activate": { status: 400, body: { error_id: "projects.lead_human_only", description: "only people lead", hint: "seat a person" } } });
  document.connect(c);
  await settle(); await settle();
  await c.prepare("projects").checked; c.accept();
  const r = await c.activate();
  assert.equal(r.failed, "projects");
  const res = byClass(c, "panel mc-result");
  assert.ok(text(res).includes("Refused by module projects: only people lead") && text(res).includes("seat a person"));
  const d = tenantConsole({ "POST /v1/modules/projects/activate": { status: 409, body: { error_id: "lock.held", description: "locked by someone else", hint: "try again later" } } });
  document.connect(d);
  await settle(); await settle();
  await d.prepare("projects").checked; d.accept();
  await d.activate();
  const t2 = text(byClass(d, "panel mc-result"));
  assert.ok(t2.includes("locked by someone else") && t2.includes("try again later") && !t2.includes("Refused by module"));
});

test("after activation the granted rights keep the room marks of the catalog: room of the seat, where the profile is assigned", async () => {
  const granted = rightsPreview(catalog, "projects", { rooms: true }).map(({ profile, art, types, room, color }) => ({ profile, art, types, room: room ?? "", color }));
  const c = tenantConsole({ "POST /v1/modules/projects/activate": { body: { module: "projects", txn: 7, rights: granted } } });
  document.connect(c);
  await settle(); await settle();
  await c.prepare("projects").checked; c.accept();
  await c.activate();
  const res = text(byClass(c, "panel mc-result"));
  assert.ok(res.includes("projects is active"), res);
  assert.ok(res.includes("room of the seat") && res.includes("where the profile is assigned"), "the server's room \"\" is named");
});

function fakeOperator(routes) {
  const f = async (path, init = {}) => {
    f.calls.push({ path, init });
    let r = routes[`${(init.method ?? "GET").toUpperCase()} ${path}`] ?? { status: 404, body: { error_id: "route.unknown" } };
    if (typeof r === "function") r = await r(init);
    const ok = (r.status ?? 200) < 400;
    return { ok, status: r.status ?? 200, json: async () => r.body };
  };
  f.calls = [];
  return f;
}
function operatorConsole(routes, features) {
  const c = document.createElement("base-module-console");
  c.setAttribute("mode", "operator");
  c.api = fakeApi({});
  c.operatorApi = fakeOperator({ "GET /v1/operator/registry": { body: [{ name: "projects", version: "2.0.0" }] }, ...routes });
  if (features !== undefined) c.features = features;
  return c;
}
const DRY = "POST /v1/operator/modules/install?dry_run=true";
const dryAnswer = { dry_run: true, module: "projects", version: "2.0.0", tenants: [
  { tenant: "u1", name: "acme", report: { changes: ["profile projects:manager updated"],
    withdraws: [{ id: "seats.removed", params: { seat: "old", holders: 3 } }], warnings: [{ id: "seats.single_violated", params: { seat: "manager", holders: 2 } }] } },
  { tenant: "u2", name: "beta", report: { changes: [], withdraws: [], warnings: [] } }] };
const installed = { body: { installed: { module: "projects" }, note: "in force after the next start" } };
const secret = "s".repeat(40);
const installs = (c) => c.operatorApi.calls.filter((x) => x.path === "/v1/operator/modules/install");

test("operator: withdrawals listed and a tenant whose report could not be read: the checkbox names both", async () => {
  const body = { ...dryAnswer, tenants: [...dryAnswer.tenants, { tenant: "u3", name: "gamma", report: "garbled" }] };
  const c = operatorConsole({ [DRY]: { body }, "POST /v1/operator/modules/install": installed }, ["seats", "install-dry-run"]);
  document.connect(c);
  await c.loadRegistry(secret);
  assert.equal((await c.reviewInstall("projects", "2.0.0")).state, "ready");
  assert.ok(text(c).includes("I accept the withdrawals listed, each as its entry says, and that the update may withdraw more where a tenant's report could not be read."));
});

test("operator: the dry run per tenant shows withdrawals above the confirmation, which must accept them", async () => {
  const c = operatorConsole({ [DRY]: { body: dryAnswer }, "POST /v1/operator/modules/install": installed }, ["seats", "install-dry-run"]);
  document.connect(c);
  await c.loadRegistry(secret);
  const r = await c.reviewInstall("projects", "2.0.0");
  assert.equal(r.state, "ready");
  const call = c.operatorApi.calls.find((x) => x.path === "/v1/operator/modules/install?dry_run=true");
  assert.equal(call.init.headers.Authorization, `Bearer ${secret}`);
  assert.deepEqual(JSON.parse(call.init.body), { name: "projects", version: "2.0.0" });
  assert.ok(!c.operatorApi.calls.some((x) => x.path.startsWith("/v1/installs")), "never the tenant's route");
  const panel = byClass(c, "panel mc-review");
  const all = text(panel);
  assert.ok(all.includes("Withdrawals") && all.includes("seats.removed") && all.includes("Tenant acme") && all.includes("holders: 3"));
  assert.ok(all.indexOf("seats.removed") < all.indexOf("profile projects:manager updated"), "withdrawals first");
  assert.ok(all.indexOf("Withdrawals") < all.indexOf("I accept the withdrawals listed: each acts as its entry says."), "before the confirmation");
  assert.ok(all.includes("Tenant beta") && all.includes("nothing to report"));
  assert.ok(byFocus(panel, "install-confirm").hasAttribute("disabled"), "not before accepting the withdrawals");
  assert.equal(await c.confirmReview(), null);
  assert.equal(installs(c).length, 0);
  c.acceptWithdrawals();
  assert.ok(!byFocus(byClass(c, "panel mc-review"), "install-confirm").hasAttribute("disabled"));
  await c.confirmReview();
  assert.equal(installs(c).length, 1);
  assert.equal(c.review, null);
  assert.equal(c.api.calls.length, 0, "the operator page reads nothing of a tenant");
});

test("operator: a dry run the server does not offer, refuses for this route or answers otherwise leaves the note; other errors are shown", async () => {
  const cases = [
    [{ status: 404, body: { error_id: "route.unknown" } }, false],
    [{ status: 405, body: {} }, false],
    [{ status: 401, body: { error_id: "auth.invalid_token", description: "token refused" } }, false],
    [{ status: 403, body: { error_id: "x" } }, false],
    [{ body: { tenants: [] } }, false],
    [{ status: 500, body: { error_id: "server.error", description: "it broke", hint: "look at the log" } }, true],
  ];
  for (const [answer, shown] of cases) {
    const c = operatorConsole({ [DRY]: answer, "POST /v1/operator/modules/install": installed }, ["room-kinds", "install-dry-run"]);
    document.connect(c);
    await c.loadRegistry(secret);
    const r = await c.reviewInstall("projects", "2.0.0");
    assert.equal(r.state, "unavailable", JSON.stringify(answer));
    const all = text(c);
    assert.ok(all.includes("Withdrawals only in the report after the start"));
    assert.equal(all.includes("it broke") && all.includes("look at the log"), shown);
    assert.ok(!all.includes("Show registry"), "the secret is kept");
    await c.confirmReview();
    assert.equal(installs(c).length, 1, "installing stays possible");
    assert.equal(installs(c)[0].init.headers.Authorization, `Bearer ${secret}`);
  }
});

test("operator: without the feature install-dry-run no dry run is sent: the plain confirmation with the note", async () => {
  for (const features of [["seats"], ["room-kinds"]]) {
    const c = operatorConsole({ [DRY]: { body: { installed: { module: "projects" } } }, "POST /v1/operator/modules/install": installed }, features);
    document.connect(c);
    await c.loadRegistry(secret);
    const r = await c.reviewInstall("projects", "2.0.0");
    assert.equal(r.state, "unavailable");
    assert.equal(c.operatorApi.calls.filter((x) => x.path.includes("dry_run")).length, 0, "no dry run asked");
    assert.ok(text(c).includes("This server cannot preview the withdrawals of an installation yet"));
    assert.equal(installs(c).length, 0, "nothing installed before Install");
    await c.confirmReview();
    assert.equal(installs(c).length, 1);
  }
});

test("operator: a dry run refused as not offered yet (install.dry_run_unsupported) says so, without an error; installing stays possible", async () => {
  const c = operatorConsole({ [DRY]: { status: 400, body: { error_id: "install.dry_run_unsupported", description: "this kernel offers no dry run of an install", hint: "install without dry_run" } },
    "POST /v1/operator/modules/install": installed }, ["room-kinds", "seats", "install-dry-run"]);
  document.connect(c);
  await c.loadRegistry(secret);
  const r = await c.reviewInstall("projects", "2.0.0");
  assert.equal(r.state, "unavailable");
  assert.equal(r.error ?? null, null);
  const all = text(c);
  assert.ok(all.includes("This server cannot preview the withdrawals of an installation yet"));
  assert.ok(!all.includes("this kernel offers no dry run"), "no error line");
  await c.confirmReview();
  assert.equal(installs(c).length, 1, "installing stays possible");
});

test("operator: a dry run answered as an installation is reported as installed; a tenant's unreadable report is said", async () => {
  const c = operatorConsole({ [DRY]: { body: { installed: { module: "projects" }, note: "in force after the next start" } } }, ["seats", "install-dry-run"]);
  document.connect(c);
  await c.loadRegistry(secret);
  let event = null;
  c.addEventListener("installed", (ev) => (event = ev.detail));
  assert.equal(await c.reviewInstall("projects", "2.0.0"), false);
  assert.equal(c.review, null, "no review pretends nothing happened");
  const all = text(c);
  assert.ok(all.includes("The server did not answer with a dry run: the module was installed."));
  assert.ok(all.includes("projects installed") && all.includes("after the next start"));
  assert.equal(event.installed.module, "projects");
  assert.equal(installs(c).length, 0, "not installed a second time");
  const d = operatorConsole({ [DRY]: { body: { dry_run: true, tenants: [{ tenant: "u1", name: "acme", report: "garbled" }] } }, "POST /v1/operator/modules/install": installed }, ["seats", "install-dry-run"]);
  document.connect(d);
  await d.loadRegistry(secret);
  assert.equal((await d.reviewInstall("projects")).state, "ready");
  assert.ok(text(d).includes("Tenant acme") && text(d).includes("The report of this tenant could not be read."));
  // an unreadable report may hide withdrawals: it must be accepted like them
  assert.ok(byFocus(byClass(d, "panel mc-review"), "install-confirm").hasAttribute("disabled"));
  assert.ok(!byClass(d, "mc-withdrawals"), "no empty group of withdrawals");
  assert.ok(text(d).includes("I accept that the update may withdraw something where a tenant's report could not be read."), "not \"the withdrawals listed\" with none listed");
  assert.equal(await d.confirmReview(), null);
  assert.equal(installs(d).length, 0);
  d.acceptWithdrawals();
  await d.confirmReview();
  assert.equal(installs(d).length, 1);
  // cancelled while the "dry run" installed: the installation is still reported
  const gate = deferred();
  const e = operatorConsole({ [DRY]: () => gate.p.then(() => ({ body: { installed: { module: "projects" } } })) }, ["seats", "install-dry-run"]);
  document.connect(e);
  await e.loadRegistry(secret);
  const pending = e.reviewInstall("projects");
  await settle();
  e.cancelReview();
  gate.resolve();
  assert.equal(await pending, false);
  assert.equal(e.review, null);
  assert.ok(text(e).includes("The server did not answer with a dry run: the module was installed.") && text(e).includes("projects installed"));
});

test("operator: a second click while the first is asked asks nothing more", async () => {
  const gate = deferred();
  const c = operatorConsole({ "GET /v1/version": () => gate.p.then(() => ({ status: 503, body: {} })), "POST /v1/operator/modules/install": installed });
  document.connect(c);
  await c.loadRegistry(secret);
  let asked = 0;
  globalThis.confirm = () => { asked++; return true; };
  byFocus(c, "install-projects").dispatchEvent({ type: "click" });
  byFocus(c, "install-projects").dispatchEvent({ type: "click" });
  gate.resolve();
  await settle(); await settle(); await settle();
  delete globalThis.confirm;
  assert.equal(asked, 1);
  assert.equal(installs(c).length, 1);
});

test("operator: a refused secret is forgotten and nothing else happens; a server without the features is asked as before", async () => {
  const e = operatorConsole({ [DRY]: { status: 401, body: { error_id: "operator.denied", description: "secret refused" } } }, ["seats", "install-dry-run"]);
  document.connect(e);
  await e.loadRegistry(secret);
  assert.equal(await e.reviewInstall("projects"), false, "neither a review nor the old question");
  assert.ok(text(e).includes("secret refused") && text(e).includes("Show registry"));
  const c = operatorConsole({}, []);
  document.connect(c);
  await c.loadRegistry(secret);
  assert.equal(await c.reviewInstall("projects", "2.0.0"), null);
  assert.deepEqual(c.operatorApi.calls.map((x) => x.path), ["/v1/operator/registry"]);
  assert.ok(!text(c).includes("Module sync of tenants"), "no sync view on such a server");
  const d = operatorConsole({ "GET /v1/version": { body: { features: ["seats", "install-dry-run"] } }, [DRY]: { body: { dry_run: true, tenants: [] } } });
  document.connect(d);
  await d.loadRegistry(secret);
  const r = await d.reviewInstall("projects");
  assert.equal(r.state, "ready");
  assert.equal(d.operatorApi.calls.find((x) => x.path === "/v1/version").init.headers?.Authorization, undefined, "no secret for the version");
  assert.ok(text(d).includes("No tenants."));
  const f = operatorConsole({ "GET /v1/version": { status: 503, body: {} } });
  document.connect(f);
  await f.loadRegistry(secret);
  assert.equal(await f.reviewInstall("projects"), null);
  assert.equal(f.features, null, "an unread version is asked again next time");
});

test("operator: after a failed read of the features the console asks exactly once more before installing", async () => {
  let n = 0;
  const c = operatorConsole({ "GET /v1/version": () => (n++ ? { body: { features: ["seats", "install-dry-run"] } } : { status: 503, body: {} }), [DRY]: { body: { dry_run: true, tenants: [] } } });
  document.connect(c);
  await c.loadRegistry(secret);
  const r = await c.reviewInstall("projects");
  assert.equal(r.state, "ready", "the second read decided");
  assert.equal(c.operatorApi.calls.filter((x) => x.path === "/v1/version").length, 2);
  const d = operatorConsole({ "GET /v1/version": { status: 503, body: {} } });
  document.connect(d);
  await d.loadRegistry(secret);
  assert.equal(await d.reviewInstall("projects"), null);
  assert.equal(d.operatorApi.calls.filter((x) => x.path === "/v1/version").length, 2, "once more, not more");
  assert.equal(d.features, null);
});

test("without an api function the console asks no features: they stay unknown", async () => {
  const c = tenantConsole();
  c.api = undefined;
  document.connect(c);
  await settle(); await settle();
  assert.equal(c.features, null);
});

test("operator: cancel, a newer review, a forgotten secret or a running installation win over a pending dry run", async () => {
  let gate = deferred();
  const c = operatorConsole({ [DRY]: () => gate.p.then(() => ({ body: dryAnswer })), "POST /v1/operator/modules/install": installed }, ["seats", "install-dry-run"]);
  document.connect(c);
  await c.loadRegistry(secret);
  const first = c.reviewInstall("projects", "2.0.0");
  await settle();
  assert.equal(c.review.state, "checking");
  assert.equal(await c.confirmReview(), null, "not while checking");
  c.cancelReview();
  gate.resolve();
  assert.equal(await first, false);
  assert.equal(c.review, null, "a cancelled review does not come back");
  gate = deferred();
  const a = c.reviewInstall("projects", "1.0.0");
  await settle();
  const b = c.reviewInstall("projects", "2.0.0");
  gate.resolve();
  assert.equal(await a, false);
  assert.equal((await b).version, "2.0.0");
  gate = deferred();
  const g = c.reviewInstall("projects");
  await settle();
  c.forgetSecret();
  gate.resolve();
  assert.equal(await g, false);
  assert.equal(c.review, null);
  // while an installation runs, a second click does nothing (and asks nothing)
  const slow = deferred();
  const h = operatorConsole({ "POST /v1/operator/modules/install": () => slow.p.then(() => installed) }, ["seats"]);
  document.connect(h);
  await h.loadRegistry(secret);
  const running = h.install("projects", "2.0.0");
  assert.equal(await h.reviewInstall("projects", "2.0.0"), false);
  slow.resolve();
  await running;
  assert.equal(installs(h).length, 1);
});

const syncState = { backgroundDone: true, running: 0, queuedRequested: 1, queuedBackground: 2, stale: false, failing: [{ tenant: "beta", failures: 3, error: "connection lost" }] };
test("operator: the module sync shows the state, syncs one tenant or all, and shows today's result", async () => {
  const c = operatorConsole({
    "GET /v1/operator/modules/sync": { body: syncState },
    "POST /v1/operator/modules/sync": { status: 202, body: { job: "j1", status: "running" } },
    "GET /v1/operator/modules/sync/j1": { body: { status: "done", tenants: [
      { tenant: "a1", changes: ["projects: placement rules applied (3 objects)"], warnings: ["agent x keeps an old profile"], failed: [], frozenSkipped: 2, requiresUnmet: [] },
      { tenant: "b1", changes: [], warnings: [], failed: [{ error_id: "module.hook_failed", description: "hook failed", hint: "check the module", params: { module: "mail" } }] },
      { tenant: "c1", changes: [], warnings: [], failed: [] }] } },
  }, ["seats"]);
  document.connect(c);
  await c.loadRegistry(secret);
  assert.ok(text(c).includes("Module sync of tenants"));
  await c.loadSyncState();
  assert.ok(text(c).includes("Background pass done: yes") && text(c).includes("Queued: 3") && text(c).includes("Sync fails: beta"));
  // the tenant typed stays across renders and is the one synced
  const input = byFocus(c, "sync-tenant");
  input.dispatchEvent({ type: "input", target: { value: "acme" } });
  await c.loadSyncState();
  assert.equal(byFocus(c, "sync-tenant").getAttribute("value"), "acme");
  byFocus(c, "sync-tenant").parentNode.dispatchEvent({ type: "submit", preventDefault() {} });
  await settle(); await settle();
  const posts = () => c.operatorApi.calls.filter((x) => x.path === "/v1/operator/modules/sync" && x.init.method === "POST");
  assert.deepEqual(JSON.parse(posts()[0].init.body), { tenant: "acme" });
  await c.loadSyncResult();
  const res = text(byClass(c, "mc-sync-result"));
  assert.ok(res.includes("Sync j1: done"));
  assert.ok(res.includes("placement rules applied") && res.includes("agent x keeps an old profile") && res.includes("frozenSkipped: 2"));
  assert.ok(res.includes("failed modules:") && res.includes("mail: hook failed") && res.includes("check the module"));
  assert.ok(res.includes("Tenant c1nothing to report"), res);
  assert.ok(!res.includes("Withdrawals"));
  // all tenants: only after the question, then without a body
  globalThis.confirm = () => false;
  byFocus(c, "sync-all").dispatchEvent({ type: "click" });
  await settle();
  assert.equal(posts().length, 1);
  globalThis.confirm = () => true;
  byFocus(c, "sync-all").dispatchEvent({ type: "click" });
  await settle(); await settle();
  assert.equal(posts().length, 2);
  assert.equal(posts()[1].init.body, undefined, "all tenants: no body");
  delete globalThis.confirm;
});

test("operator: a later report per tenant shows its withdrawals as a group of their own; a failed job its error", async () => {
  const c = operatorConsole({
    "POST /v1/operator/modules/sync": { status: 202, body: { job: "j2", status: "running" } },
    "GET /v1/operator/modules/sync/j2": { body: { status: "done", tenants: [{ tenant: "u1", name: "acme", report: dryAnswer.tenants[0].report }] } },
  }, ["seats"]);
  document.connect(c);
  await c.loadRegistry(secret);
  await c.forceSync("acme");
  await c.loadSyncResult();
  const res = text(byClass(c, "mc-sync-result"));
  assert.ok(res.indexOf("Withdrawals") < res.indexOf("Tenant acme"), "withdrawals first");
  assert.ok(res.includes("seats.removed") && res.includes("holders: 3"));
  for (const error of [{ error_id: "module_sync.lock_timeout", description: "lock not taken", hint: "try again" }, "lock not taken"]) {
    const d = operatorConsole({ "POST /v1/operator/modules/sync": { status: 202, body: { job: "j3" } }, "GET /v1/operator/modules/sync/j3": { body: { status: "failed", error } } }, ["seats"]);
    document.connect(d);
    await d.loadRegistry(secret);
    await d.forceSync();
    await d.loadSyncResult();
    const t = text(byClass(d, "mc-sync-result"));
    assert.ok(t.includes("Sync j3: failed") && t.includes("lock not taken"), t);
  }
});

test("operator: one sync action at a time, stale results are dropped, a refused secret is said", async () => {
  const gate = deferred();
  const c = operatorConsole({
    "POST /v1/operator/modules/sync": () => gate.p.then(() => ({ status: 202, body: { job: "j1" } })),
    "GET /v1/operator/modules/sync/j1": () => gate.p.then(() => ({ body: { status: "done", tenants: [] } })),
  }, ["seats"]);
  document.connect(c);
  await c.loadRegistry(secret);
  const first = c.forceSync("acme");
  await c.forceSync("acme");
  gate.resolve();
  await first;
  assert.equal(c.operatorApi.calls.filter((x) => x.path === "/v1/operator/modules/sync").length, 1, "a second submit while one runs is not sent");
  const slow = deferred();
  c.operatorApi = fakeOperator({ "GET /v1/operator/registry": { body: [] }, "GET /v1/operator/modules/sync/j1": () => slow.p.then(() => ({ body: { status: "done", tenants: [] } })) });
  const pending = c.loadSyncResult();
  await settle();
  c.forgetSecret();
  slow.resolve();
  await pending;
  assert.ok(!byClass(c, "mc-sync-result"), "a result for a sync view that was reset is dropped");
  const d = operatorConsole({ "GET /v1/operator/modules/sync": { status: 401, body: { error_id: "operator.denied", description: "secret refused" } } }, ["seats"]);
  document.connect(d);
  await d.loadRegistry(secret);
  await d.loadSyncState();
  assert.ok(text(d).includes("secret refused") && text(d).includes("Show registry"));
});

const textKeys = (src) => { const keys = new Set(); for (const [, k] of src.matchAll(/\bt\("((?:[^"\\]|\\.)+)"\)/g)) keys.add(k); return keys; };
test("every text of the console has a German entry; the operator page's texts are in CONSOLE_DE", () => {
  const src = readFileSync(new URL("../components/module-console.js", import.meta.url), "utf8");
  const keys = textKeys(src);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.ok(keys.size >= 80, `found ${keys.size} texts`);
  assert.deepEqual([...keys].filter((k) => !de.includes(`"${k}": "`)), []);
  // operator.js loads CONSOLE_DE only: the texts of what operator mode renders must be there
  const consoleDe = readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8").split("export const SEARCH_DE")[0];
  const cut = (from, to) => src.slice(src.indexOf(from), to ? src.indexOf(to) : undefined);
  const operator = cut("// ---- operator: registry and installation", "// ---- rendering ----") + cut("  #reportItem(x) {", "  #renderResult() {") + cut("// ---- rendering in operator mode");
  const opKeys = textKeys(operator);
  assert.ok(opKeys.size >= 40, `found ${opKeys.size} operator texts`);
  assert.deepEqual([...opKeys].filter((k) => !consoleDe.includes(`"${k}": "`)), []);
  assert.ok(!/\b(Sie|Ihnen|Ihr)\b/.test(consoleDe.replace(/: Sie reichen/g, "")), "no formal address");
});

// The module console with room kinds and seats: the columns sign and condition, seats and the new
// reasons in the activation preview, reports of withdrawals (operator dry run, sync, lastSync) and
// refusals shown at the action.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { rightsPreview, activationPlan, mergeRights, showsConditions, titleOf, seatProfiles, reportView, reportEntries,
  isWithdrawal, lastSyncOf, moduleOfError, featuresOf, roomFeatures, paramLines } from "../lib/modules.js";
import { fakeApi, installDom, settle } from "../lib/testing.js";

const projects = {
  name: "projects", requires: ["base"], rooms: ["projects"],
  roomKinds: [{ name: "project", title: { de: "Projektraum", en: "Project room" }, serves: { type: "projects:Project", via: "room" },
    seats: [
      { name: "manager", title: { de: "Leitung", en: "Lead" }, profiles: ["manager"], single: true, fill: "operation", operation: "projects:setLead" },
      { name: "members", title: { de: "Mitglieder", en: "Members" }, profiles: ["projects:member"], fill: "grant" },
    ] },
    { name: "old", title: "Old kind", retired: true, seats: [] }],
  profiles: [
    { name: "projects:manager", rights: [
      { art: ["read", "write"], types: ["projects:Project"] },
      { art: ["read"], types: ["*"] },
      { art: ["grant"], types: ["projects:Project"] },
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
  const row = (profile, art) => r.find((x) => x.profile === profile && x.art.join() === art);
  assert.deepEqual([...seatProfiles(projects)].sort(), ["projects:manager", "projects:member"]);
  const own = row("projects:manager", "read,write");
  assert.deepEqual([own.room, own.seat, own.color, own.reasons], [null, true, "green", []], "a seat right on own types, no sign: green");
  assert.deepEqual([row("projects:manager", "read").color, row("projects:manager", "read").reasons], ["red", ["any-type"]]);
  assert.deepEqual(row("projects:manager", "grant").reasons, ["reserved-art"]);
  assert.equal(row("projects:manager", "grant").color, "red");
  assert.deepEqual(row("projects:member", "read").reasons, ["foreign-type"]);
  const broad = row("projects:member", "delete");
  assert.deepEqual([broad.color, broad.reasons, broad.typeless, broad.seat], ["red", ["rights.room_art_broad"], true, true]);
  // a person profile with a room of its own
  assert.deepEqual(row("projects:clerk", "write").reasons, ["foreign-type", "rights.folder_broad"]);
  assert.equal(row("projects:clerk", "write").room, "projects");
  assert.deepEqual([row("projects:clerk", "place,remove").reasons, row("projects:clerk", "place,remove").color], [["rights.room_art_broad"], "red"]);
  assert.equal(row("projects:clerk", "read").color, "green");
  assert.ok(!r.some((x) => x.profile === "projects:clerk" && x.seat), "a profile at no seat keeps its room");
});

test("without room kinds the preview stays as before: no seats, no new reasons, a missing sign is not a plus", () => {
  const r = rightsPreview(catalog, "projects");
  const own = r.find((x) => x.profile === "projects:manager" && x.art.join() === "read,write");
  assert.equal(own.room, undefined);
  assert.ok(!("seat" in own));
  assert.equal(own.color, "green", "no sign: not counted as plus (as before)");
  assert.deepEqual(own.reasons, ["room"]);
  assert.ok(!r.some((x) => x.reasons.some((y) => y.startsWith("rights.") || y === "reserved-art")));
});

test("the plan names room kinds with their seats; a module without them has none", () => {
  const p = activationPlan(catalog, "projects");
  assert.deepEqual(p.roomKinds.map((k) => [k.name, k.retired, k.seats.map((s) => [s.name, s.fill, s.single])]),
    [["project", false, [["manager", "operation", true], ["members", "grant", false]]], ["old", true, []]]);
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
  // an answer without reasons keeps the catalog's
  const plain = mergeRights(preview, preview.map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color })));
  assert.deepEqual(plain.find((x) => x.art.join() === "grant").reasons, ["reserved-art"]);
});

test("reports: withdrawals first, known ids in their order, unknown ids as named after them", () => {
  const entries = [
    { tenant: "a", module: "projects", id: "types.supertype_added", params: { type: "projects:Project" }, description: "supertype added" },
    { tenant: "a", module: "projects", id: "x.unknown", description: "something new" },
    { tenant: "a", module: "projects", id: "block_removed", description: "block removed" },
    { tenant: "b", module: "projects", id: "seats.single_violated", params: { seat: "manager", holders: 2 } },
    { tenant: "a", module: "projects", id: "seats.removed", params: { seat: "old", holders: 3 } },
    { tenant: "a", module: "projects", id: "x.taken", withdraws: true, description: "taken away" },
    { tenant: "a", module: "projects", id: "block_held", withdraws: false },
    { tenant: "a", module: "projects", id: "folders.compartment_added" },
    { tenant: "b", module: "projects", id: "seats.removed", params: { seat: "old", holders: 1 } },
    { module: "projects", description: "no id: dropped" },
  ];
  const v = reportView(entries);
  assert.deepEqual(v.withdrawals.map((g) => [g.id, g.known, g.entries.length]), [["seats.removed", true, 2], ["block_removed", true, 1], ["x.taken", false, 1]]);
  assert.deepEqual(v.notices.map((g) => g.id), ["seats.single_violated", "block_held", "folders.compartment_added", "types.supertype_added", "x.unknown"]);
  for (const id of ["seats.profile_removed", "profiles.retired", "rooms.retired", "rooms.retire_not_empty", "carriers.retired", "block_held"])
    assert.equal(isWithdrawal({ id }), true, id);
  assert.equal(isWithdrawal({ id: "seats.single_violated" }), false);
  assert.equal(reportEntries({ report: entries }).length, 9);
  assert.equal(reportEntries({ withdrawals: [entries[0]] }).length, 1);
  assert.deepEqual(reportEntries("nonsense"), []);
  assert.deepEqual(paramLines({ seat: "old", holders: 3, list: ["a"] }), ["seat: old", "holders: 3", 'list: ["a"]']);
  assert.deepEqual(paramLines(null), []);
});

test("lastSync: a list or an object with entries and a time; none without the field", () => {
  assert.equal(lastSyncOf({ name: "x" }), null);
  assert.deepEqual(lastSyncOf({ lastSync: [{ id: "seats.removed" }] }), { at: null, entries: [{ id: "seats.removed" }] });
  assert.deepEqual(lastSyncOf({ lastSync: { at: "2026-12-28T10:00:00Z", report: [{ id: "a.b" }] } }), { at: "2026-12-28T10:00:00Z", entries: [{ id: "a.b" }] });
  assert.deepEqual(lastSyncOf({ lastSync: {} }), { at: null, entries: [] });
  assert.equal(lastSyncOf({ lastSync: "text" }), null);
});

test("errors of a module are told apart from errors of the server; features are read from the version", () => {
  const mods = ["base", "projects", "mail"];
  assert.equal(moduleOfError({ error_id: "projects.lead_human_only" }, mods), "projects");
  assert.equal(moduleOfError({ error_id: "lock.held" }, mods), null);
  assert.equal(moduleOfError({ error_id: "seat.single_taken" }, mods), null);
  assert.equal(moduleOfError({ error_id: "base.x" }, mods), null);
  assert.equal(moduleOfError(new Error("plain"), mods), null);
  assert.deepEqual(featuresOf({ features: ["seats", 3, "list-search"] }), ["seats", "list-search"]);
  assert.deepEqual(featuresOf(null), []);
  assert.equal(roomFeatures(["room-kinds"]), true);
  assert.equal(roomFeatures(["seats"]), true);
  assert.equal(roomFeatures(["folders", "list-search"]), false);
  assert.equal(roomFeatures(null), false);
});

// ---- the component ----
installDom();
const { BaseModuleConsole } = await import("../components/module-console.js");
assert.ok(BaseModuleConsole);
const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
const find = (e, pred) => { for (const c of e?.children ?? []) { if (c instanceof HTMLElement) { if (pred(c)) return c; const f = find(c, pred); if (f) return f; } } return null; };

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
  const c = tenantConsole();
  document.connect(c);
  await settle(); await settle();
  assert.deepEqual(c.features, ["seats", "room-kinds"]);
  await c.prepare("projects").checked;
  const all = text(c);
  assert.ok(all.includes("Room kinds"));
  assert.ok(all.includes("Project room") && all.includes("Lead") && all.includes("Members"), "titles in the page's language (English here)");
  assert.ok(all.includes("at most one holder") && all.includes("only by an operation of the module") && all.includes("projects:setLead"));
  assert.ok(all.includes("This room kind is no longer used."));
  assert.ok(all.includes("room of the seat"));
  assert.ok(all.includes("in the whole room, every readable object"));
  assert.ok(all.includes("a reserved right at a seat"));
  assert.ok(all.includes("write on folders reaches every folder in the room"));
  // no minus, block or condition: no columns sign and condition
  const head = text(find(c, (e) => e.getAttribute("class") === "mc-rights").children[1]);
  assert.ok(!head.includes("Sign") && !head.includes("Condition"), head);

  const old = tenantConsole({}, null);
  document.connect(old);
  await settle(); await settle();
  assert.deepEqual(old.features, [], "a server that names no features has none");
  await old.prepare("projects").checked;
  const o = text(old);
  assert.ok(!o.includes("Room kinds") && !o.includes("room of the seat"));
});

test("the columns sign and condition appear when a row has a minus right or a condition", async () => {
  const cat = { modules: [{ name: "base", rooms: [], profiles: [] }, { name: "projects", requires: ["base"], rooms: ["projects"], profiles: [
    { name: "projects:a", rights: [{ sign: "+", art: ["read"], types: ["projects:P"], room: "projects" }, { sign: "-", art: ["delete"], types: ["projects:P"], room: "projects" }] }] }], types: [] };
  const c = tenantConsole({ "GET /v1/catalog": { body: cat }, "POST /v1/modules/projects/activate?dry_run=true": { status: 422, body: { error_id: "x", description: "no" } } }, []);
  document.connect(c);
  await settle(); await settle();
  await c.prepare("projects").checked;
  const head = text(find(c, (e) => e.getAttribute("class") === "mc-rights").children[1]);
  assert.ok(head.includes("Sign") && head.includes("Condition"), head);
});

test("the module list shows the last sync of a module, withdrawals first; nothing without lastSync", async () => {
  const mods = [{ name: "base", active: true, requires: [], version: "0.13.0", lastSync: [] },
    { name: "projects", active: true, requires: ["base"], lastSync: { at: "2026-12-28", report: [
      { tenant: "t", module: "projects", id: "seats.single_violated", params: { seat: "manager" }, description: "several holders" },
      { tenant: "t", module: "projects", id: "seats.removed", params: { seat: "old", holders: 2 }, description: "seat removed", hint: "fill the new seat" }] } },
    { name: "mail", active: true, requires: ["base"] }];
  const c = tenantConsole({ "GET /v1/modules": { body: mods } });
  document.connect(c);
  await settle(); await settle();
  const row = (n) => find(c, (e) => e.getAttribute("data-module") === n);
  assert.ok(text(row("base")).includes("Last sync: nothing to report"));
  const p = text(row("projects"));
  assert.ok(p.includes("Last sync 2026-12-28: 1 withdrawal, 1 notice"), p);
  assert.ok(p.indexOf("seat removed") < p.indexOf("several holders"), "withdrawals before notices");
  assert.ok(p.includes("fill the new seat") && p.includes("holders: 2"));
  assert.ok(!text(row("mail")).includes("Last sync"));
});

test("a refusal of the activation is shown at the action, a module's refusal named as such", async () => {
  const c = tenantConsole({ "POST /v1/modules/projects/activate": { status: 400, body: { error_id: "projects.lead_human_only", description: "only people lead", hint: "seat a person" } } });
  document.connect(c);
  await settle(); await settle();
  await c.prepare("projects").checked; c.accept();
  const r = await c.activate();
  assert.equal(r.failed, "projects");
  const res = find(c, (e) => e.getAttribute("class") === "panel mc-result");
  assert.ok(text(res).includes("Refused by module projects: only people lead") && text(res).includes("seat a person"));
  const d = tenantConsole({ "POST /v1/modules/projects/activate": { status: 409, body: { error_id: "lock.held", description: "locked by someone else", hint: "try again later" } } });
  document.connect(d);
  await settle(); await settle();
  await d.prepare("projects").checked; d.accept();
  await d.activate();
  const t2 = text(find(d, (e) => e.getAttribute("class") === "panel mc-result"));
  assert.ok(t2.includes("locked by someone else") && t2.includes("try again later") && !t2.includes("Refused by module"));
});

function fakeOperator(routes) {
  const f = async (path, init = {}) => {
    f.calls.push({ path, init });
    let r = routes[`${(init.method ?? "GET").toUpperCase()} ${path}`] ?? { status: 404, body: { error_id: "route.unknown" } };
    if (typeof r === "function") r = r(init);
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
const report = [
  { tenant: "acme", module: "projects", id: "seats.single_violated", params: { seat: "manager", holders: 2 }, description: "several holders" },
  { tenant: "acme", module: "projects", id: "seats.removed", params: { seat: "old", holders: 3 }, description: "the seat old ends", hint: "move its holders first" },
];

test("operator: before installing, the dry run per tenant shows withdrawals above the confirmation", async () => {
  const c = operatorConsole({ "POST /v1/installs?dry_run=true": { body: { report } },
    "POST /v1/operator/modules/install": { body: { installed: { module: "projects" }, note: "in force after the next start" } } }, ["seats"]);
  document.connect(c);
  await c.loadRegistry("s".repeat(40));
  const r = await c.reviewInstall("projects", "2.0.0");
  assert.equal(r.state, "ready");
  const call = c.operatorApi.calls.find((x) => x.path === "/v1/installs?dry_run=true");
  assert.equal(call.init.headers.Authorization, `Bearer ${"s".repeat(40)}`);
  assert.deepEqual(JSON.parse(call.init.body), { name: "projects", version: "2.0.0" });
  const all = text(find(c, (e) => e.getAttribute("class") === "panel mc-review"));
  assert.ok(all.includes("Withdrawals") && all.includes("the seat old ends") && all.includes("move its holders first") && all.includes("Tenant acme"));
  assert.ok(all.indexOf("the seat old ends") < all.indexOf("several holders"), "withdrawals first");
  assert.ok(all.indexOf("Withdrawals") < all.indexOf("It takes effect after the next start of the server."), "before the confirmation");
  assert.ok(!c.operatorApi.calls.some((x) => x.path === "/v1/operator/modules/install"), "nothing installed yet");
  await c.confirmReview();
  assert.ok(c.operatorApi.calls.some((x) => x.path === "/v1/operator/modules/install"));
  assert.equal(c.review, null);
  assert.equal(c.api.calls.length, 0, "the operator page reads nothing of a tenant");
});

test("operator: without the dry run route the review says withdrawals come with the report; cancel installs nothing", async () => {
  const c = operatorConsole({}, ["room-kinds"]);
  document.connect(c);
  await c.loadRegistry("s".repeat(40));
  const r = await c.reviewInstall("projects", "2.0.0");
  assert.equal(r.state, "unavailable");
  assert.ok(text(c).includes("Withdrawals only in the report after the start"));
  c.cancelReview();
  assert.equal(c.review, null);
  assert.ok(!c.operatorApi.calls.some((x) => x.path === "/v1/operator/modules/install"));
});

test("operator: a server without room kinds and seats is asked nothing new; unknown features are read first", async () => {
  const c = operatorConsole({}, []);
  document.connect(c);
  await c.loadRegistry("s".repeat(40));
  assert.equal(await c.reviewInstall("projects", "2.0.0"), null);
  assert.deepEqual(c.operatorApi.calls.map((x) => x.path), ["/v1/operator/registry"]);
  assert.ok(!text(c).includes("Module sync of tenants"), "no sync view on such a server");
  const d = operatorConsole({ "GET /v1/version": { body: { features: ["seats"] } }, "POST /v1/installs?dry_run=true": { body: [] } });
  document.connect(d);
  await d.loadRegistry("s".repeat(40));
  const r = await d.reviewInstall("projects");
  assert.equal(r.state, "ready");
  assert.equal(d.operatorApi.calls.find((x) => x.path === "/v1/version").init.headers?.Authorization, undefined, "no secret for the version");
  assert.ok(text(d).includes("nothing to report"));
  const e = operatorConsole({ "POST /v1/installs?dry_run=true": { status: 401, body: { error_id: "operator.denied", description: "secret refused" } } }, ["seats"]);
  document.connect(e);
  await e.loadRegistry("s".repeat(40));
  assert.equal(await e.reviewInstall("projects"), null);
  assert.ok(text(e).includes("secret refused") && text(e).includes("Show registry"), "a refused secret is forgotten");
});

test("operator: the module sync of tenants shows the state, forces a sync and shows its report with withdrawals", async () => {
  const c = operatorConsole({
    "GET /v1/operator/modules/sync": { body: { backgroundDone: true, running: 0, queuedRequested: 1, queuedBackground: 2, stale: false, failing: [{ tenant: "beta", failures: 3, error: "connection lost" }] } },
    "POST /v1/operator/modules/sync": { status: 202, body: { job: "j1", status: "running" } },
    "GET /v1/operator/modules/sync/j1": { body: { status: "done", tenants: [
      { tenant: "acme", report: [report[0], { module: "projects", id: "seats.removed", params: { seat: "old" }, description: "the seat old ended" }] },
      { tenant: "beta", failed: [{ module: "mail", error_id: "module.x" }] }] } },
  }, ["seats"]);
  document.connect(c);
  await c.loadRegistry("s".repeat(40));
  assert.ok(text(c).includes("Module sync of tenants"));
  await c.loadSyncState();
  assert.ok(text(c).includes("Background pass done: yes") && text(c).includes("Queued: 3") && text(c).includes("Sync fails: beta"));
  await c.forceSync("acme");
  const post = c.operatorApi.calls.find((x) => x.path === "/v1/operator/modules/sync" && x.init.method === "POST");
  assert.deepEqual(JSON.parse(post.init.body), { tenant: "acme" });
  await c.loadSyncResult();
  const res = text(find(c, (e) => e.getAttribute("class") === "mc-sync-result"));
  assert.ok(res.includes("Sync j1: done"));
  assert.ok(res.includes("failed modules: mail"));
  assert.ok(res.includes("Withdrawals") && res.includes("the seat old ended") && res.includes("Tenant acme"), res);
  assert.ok(res.indexOf("the seat old ended") < res.indexOf("several holders"));
  await c.forceSync();
  const all = c.operatorApi.calls.filter((x) => x.path === "/v1/operator/modules/sync" && x.init.method === "POST");
  assert.equal(all[1].init.body, undefined, "all tenants: no body");
});

test("every text of the console has a German entry", () => {
  const src = readFileSync(new URL("../components/module-console.js", import.meta.url), "utf8");
  const keys = new Set();
  for (const [, k] of src.matchAll(/\bt\("((?:[^"\\]|\\.)+)"\)/g)) keys.add(k);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.ok(keys.size >= 80, `found ${keys.size} texts`);
  const missing = [...keys].filter((k) => !de.includes(`"${k}": "`));
  assert.deepEqual(missing, []);
  // the console speaks informally
  const console_ = readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8").split("export const SEARCH_DE")[0];
  assert.ok(!/\b(Sie|Ihnen|Ihr)\b(?! reichen)/.test(console_.replace(/: Sie reichen/g, "")), "no formal address");
});

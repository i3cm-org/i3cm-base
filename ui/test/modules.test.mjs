import { test } from "node:test";
import assert from "node:assert/strict";
import { rightsPreview, activationPlan, activationOrder, registryView, compareVersions, compareRights, moduleOf, mergeRights, versionOf } from "../lib/modules.js";
import { fakeApi, installDom, settle } from "../lib/testing.js";

const catalog = {
  modules: [
    { name: "base", requires: [], rooms: [], profiles: [] },
    { name: "crm", requires: ["base"], rooms: ["crm"], carriers: [{ name: "crm-sync", profiles: ["crm:agent"] }], profiles: [
      { name: "crm:clerk", includes: ["crm:reader"], rights: [
        { sign: "+", art: ["read", "write"], types: ["crm:Contact"], room: "crm" },
        { sign: "+", art: ["read"], types: ["base:Person"], room: "crm" },
        { sign: "-", art: ["delete"], types: ["crm:Contact"], room: "root" },
      ] },
      { name: "crm:reader", rights: [{ sign: "+", art: ["read"], types: ["crm:Contact"], room: "root", when: "owner = %me" }] },
      { name: "crm:agent", rights: [{ sign: "+", art: ["read"], types: ["*"], room: "crm" }] },
    ] },
    { name: "sales", requires: ["crm"], rooms: ["sales"], profiles: [] },
  ],
  types: [{ name: "crm:Tagged", imprintsOn: ["base:Person"] }, { name: "crm:Contact" }],
};

test("rights inside the module are green; root, other modules' types and * are red", () => {
  const r = rightsPreview(catalog, "crm");
  assert.deepEqual(r.map((x) => [x.profile, x.color, x.reasons]), [
    ["crm:clerk", "green", []],
    ["crm:clerk", "red", ["foreign-type"]],
    ["crm:clerk", "green", ["root"]],            // a minus right outside stays green, as the kernel colours it
    ["crm:reader", "red", ["root"]],
    ["crm:agent", "red", ["any-type"]],
  ]);
  assert.equal(r[3].when, "owner = %me");
  assert.equal(rightsPreview(catalog, "nope"), null);
  assert.equal(moduleOf("crm:Contact"), "crm");
});

test("the plan names rooms, profiles with includes, carriers and imprinting types", () => {
  const p = activationPlan(catalog, "crm");
  assert.deepEqual(p.rooms, ["crm"]);
  assert.deepEqual(p.profiles[0], { name: "crm:clerk", includes: ["crm:reader"], guardian: false });
  assert.deepEqual(p.carriers, [{ name: "crm-sync", profiles: ["crm:agent"] }]);
  assert.deepEqual(p.imprints, [{ type: "crm:Tagged", on: ["base:Person"] }]);
});

test("inactive requirements are activated first, active ones are skipped", () => {
  const mods = [{ name: "base", active: true, requires: [] }, { name: "crm", active: false, requires: ["base"] }, { name: "sales", active: false, requires: ["crm"] }];
  assert.deepEqual(activationOrder(mods, "sales"), { order: ["crm", "sales"], missing: [], cycle: null });
  assert.deepEqual(activationOrder([{ name: "x", requires: ["y"] }], "x").missing, ["y"]);
  assert.deepEqual(activationOrder([{ name: "x", requires: ["a"] }, { name: "a", requires: ["b"] }, { name: "b", requires: ["a"] }], "x").cycle, ["a", "b", "a"], "the cycle names only its members");
});

test("registry: newest version first by number, installed by name", () => {
  assert.equal(compareVersions("0.10.0", "0.9.2"), 1);
  assert.equal(compareVersions("1.0.0", "1.0.0"), 0);
  assert.equal(compareVersions("1.0.0", "1.0.0-rc1"), 1, "a release is newer than its prerelease");
  assert.equal(compareVersions("1.0.0.1", "1.0.0"), 1);
  assert.equal(compareVersions("1.0.0+build.5", "1.0.0+build.9"), 0, "build metadata does not count");
  assert.equal(compareVersions("1.0.0-rc.10", "1.0.0-rc.9"), 1, "numeric prerelease identifiers compare as numbers");
  assert.equal(compareVersions("1.0.0-alpha", "1.0.0-alpha.1"), -1);
  const v = registryView([
    { name: "crm", version: "0.9.0", requires: [] }, { name: "crm", version: "0.10.1", requires: ["base"], key: "k1" }, { name: "abc", version: "1.0.0" },
  ], [{ name: "crm" }]);
  assert.deepEqual(v.map((x) => [x.name, x.latest, x.versions, x.installed]), [["abc", "1.0.0", ["1.0.0"], false], ["crm", "0.10.1", ["0.10.1", "0.9.0"], true]]);
  assert.deepEqual(v[1].requires, ["base"]);
});

test("the server's rights are compared with the preview", () => {
  const preview = rightsPreview(catalog, "crm");
  const same = preview.map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color }));
  assert.deepEqual(compareRights(preview, same), []);
  const other = same.slice(1).map((r, i) => (i === 0 ? { ...r, color: "green" } : r));
  other.push({ profile: "crm:x", art: ["read"], types: ["crm:Contact"], room: "crm", color: "green" });
  const d = compareRights(preview, other);
  assert.deepEqual(d.map((x) => x.kind).sort(), ["color", "preview-only", "server-only"]);
});

// ---- the component ----
installDom();
const { BaseModuleConsole } = await import("../components/module-console.js");

const modules = [{ name: "base", active: true, mandatory: true, requires: [], version: "0.11.1" }, { name: "crm", active: false, requires: ["base"] }, { name: "sales", active: false, requires: ["crm"] }];
const activation = (name) => ({ body: { module: name, txn: 42, rooms: [name], profiles: [], carriers: [], imprinted: 0,
  rights: (rightsPreview(catalog, name) ?? []).map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color })) } });
const dry = (name, change = (x) => x) => { const a = activation(name).body; return { body: change({ ...a, txn: 0, dry_run: true }) }; };

function consoleWith(routes, operator = null) {
  const c = document.createElement("base-module-console");
  if (operator) c.setAttribute("mode", "operator");
  c.api = fakeApi({ "GET /v1/modules": { body: modules }, "GET /v1/catalog": { body: catalog }, "POST /v1/modules/crm/activate?dry_run=true": dry("crm"), "POST /v1/modules/sales/activate?dry_run=true": dry("sales"), ...routes });
  c.operatorApi = fakeOperator(operator ?? {});
  return c;
}
function fakeOperator(routes) {
  const f = async (path, init = {}) => {
    f.calls.push({ path, init });
    const r = routes[`${(init.method ?? "GET").toUpperCase()} ${path}`] ?? { status: 404, body: { error_id: "operator.no_registry" } };
    const ok = (r.status ?? 200) < 400;
    return { ok, status: r.status ?? 200, json: async () => r.body };
  };
  f.calls = [];
  return f;
}

test("rights beyond the module are notes: the activation is sent without ticking anything; requirements go first", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate": activation("crm"), "POST /v1/modules/sales/activate": activation("sales") });
  document.connect(c);
  await settle();
  const p = c.prepare("sales");
  await p.checked;
  assert.deepEqual(p.steps.map((s) => s.name), ["crm", "sales"]);
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(p.steps.some((s) => s.rights.some((r) => r.color === "red")), "the fixture has rights beyond the module");
  assert.ok(text(c).includes("Rights marked \"beyond\" reach further than the module's own rooms or types"));
  assert.ok(!text(c).includes("I accept"), "nothing to tick");
  const find = (e, pred) => { for (const x of e?.children ?? []) { if (x instanceof HTMLElement) { if (pred(x)) return x; const f = find(x, pred); if (f) return f; } } return null; };
  const button = find(c, (x) => x.getAttribute("data-focus") === "activate");
  assert.equal(button.hasAttribute("disabled"), false, "Activate is enabled with notes");
  assert.equal(button.getAttribute("aria-describedby"), "mc-notes-sales", "the notes line describes it");
  assert.ok(find(c, (x) => x.getAttribute("id") === "mc-notes-sales"));
  assert.ok(find(c, (x) => x.getAttribute("class") === "mc-note"), "a row marked as a note");
  assert.ok(!find(c, (x) => x.getAttribute("class") === "mc-red"), "no red rows");
  const real = () => c.api.calls.filter((x) => x.method === "POST" && !x.path.includes("dry_run")).map((x) => x.path);
  const r = await c.activate();
  assert.deepEqual(real(), ["/v1/modules/crm/activate", "/v1/modules/sales/activate"]);
  assert.deepEqual(r.done.map((a) => [a.module, a.differences.length]), [["crm", 0], ["sales", 0]]);
  assert.equal(r.failed, null);
});
test("a refusal stops the chain and is shown with its hint", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate": { status: 422, body: { error_id: "profile.foreign_room", description: "a profile names a room that does not exist", hint: "activate the module the room belongs to first" } } });
  document.connect(c);
  await settle();
  await c.prepare("sales").checked;
  const r = await c.activate();
  assert.deepEqual(r, { done: [], failed: "crm" });
  assert.ok(c.textContent.includes("activate the module the room belongs to first"));
  assert.ok(!c.api.calls.some((x) => x.path === "/v1/modules/sales/activate"));
});

test("the operator secret goes only to the operator surface and installs from the registry", async () => {
  const c = consoleWith({}, {
    "GET /v1/operator/registry": { body: [{ name: "crm", version: "0.2.0" }, { name: "crm", version: "0.10.0" }] },
    "POST /v1/operator/modules/install": { body: { installed: { module: "crm", sha256: "ab", tables: 2, files: [] }, note: "in force after the next start" } },
  });
  document.connect(c);
  await settle();
  const reg = await c.loadRegistry("s".repeat(40));
  assert.equal(reg[0].latest, "0.10.0");
  assert.equal(c.api.calls.length, 0, "the operator page reads nothing of a tenant");
  assert.equal(c.operatorApi.calls[0].init.headers.Authorization, `Bearer ${"s".repeat(40)}`);
  assert.ok(!c.api.calls.some((x) => x.path.startsWith("/v1/operator")), "the tenant api never sees the operator secret");
  const a = await c.install("crm", "0.10.0");
  assert.deepEqual(JSON.parse(c.operatorApi.calls[1].init.body), { name: "crm", version: "0.10.0" });
  assert.equal(a.installed.module, "crm");
  assert.ok(c.textContent.includes("in force after the next start"));
  c.forgetSecret();
  await assert.doesNotReject(c.loadRegistry());
  assert.equal(c.operatorApi.calls.length, 2, "without a secret nothing is sent");
});

test("a refused operator secret is forgotten and does not touch the tenant session", async () => {
  const c = consoleWith({}, { "GET /v1/operator/registry": { status: 401, body: { error_id: "operator.denied", description: "operator secret required" } } });
  document.connect(c);
  await settle();
  assert.equal(await c.loadRegistry("wrong".repeat(8)), null);
  assert.ok(c.textContent.includes("operator secret required"));
  assert.ok(c.textContent.includes("Show registry"), "the form asks again");
  assert.ok(!c.api.calls.some((x) => x.path.startsWith("/v1/operator")));
});

test("a failed installation frees the console again", async () => {
  const c = consoleWith({}, { "GET /v1/operator/registry": { body: [{ name: "crm", version: "1.0.0" }] }, "POST /v1/operator/modules/install": { status: 400, body: { error_id: "operator.install_failed", description: "package checksum differs" } } });
  document.connect(c);
  await settle();
  await c.loadRegistry("s".repeat(40));
  assert.equal(await c.install("crm"), null);
  assert.ok(c.textContent.includes("package checksum differs"));
  const again = await c.install("crm");
  assert.equal(again, null, "a second attempt is sent, not blocked");
  assert.equal(c.operatorApi.calls.filter((x) => x.path.endsWith("/install")).length, 2);
});

test("guardian profiles, includes and carrier profiles of other modules are red, but not compared with the answer", () => {
  const cat = { modules: [{ name: "ops", rooms: ["ops"], carriers: [{ name: "ops-bot", profiles: ["dms:clerk", "ops:own"] }], profiles: [
    { name: "ops:admin", guardian: true, rights: [] }, { name: "ops:own", includes: ["dms:reader", "ops:admin"], rights: [] }] }], types: [] };
  const r = rightsPreview(cat, "ops");
  assert.deepEqual(r.map((x) => [x.profile, x.reasons[0], x.color]), [["ops:admin", "guardian", "red"], ["ops:own", "foreign-include", "red"], ["ops-bot (carrier)", "foreign-carrier-profile", "red"]]);
  assert.deepEqual(compareRights(r, []), [], "extra rows are not expected in the server's answer");
});

test("an activation already done counts, an unreadable answer counts as done, a missing plan blocks", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate": { status: 409, body: { error_id: "module.active", description: "module is already active" } }, "POST /v1/modules/sales/activate": { body: "not json" } });
  document.connect(c);
  await settle();
  await c.prepare("sales").checked;
  const r = await c.activate();
  assert.deepEqual(r.done.map((a) => [a.module, !!a.already, !!a.unreadable]), [["crm", true, false], ["sales", false, true]]);
  assert.equal(r.failed, null);
  // a module the catalog does not describe cannot be prepared into an activation
  const d = consoleWith({ "GET /v1/catalog": { body: { modules: [], types: [] } } });
  document.connect(d);
  await settle();
  await d.prepare("crm").checked;
  assert.equal(await d.activate(), null);
  assert.ok(!d.api.calls.some((x) => x.method === "POST"));
});

test("the dry run's colours win over the catalog's; rows only the server lists are added", () => {
  const preview = rightsPreview(catalog, "crm");
  const answered = preview.filter((r) => !r.extra).map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color }));
  answered[0] = { ...answered[0], color: "red" };
  answered.pop();
  answered.push({ profile: "crm:x", art: ["read"], types: ["crm:Contact"], room: "crm", color: "green" });
  const m = mergeRights(preview, answered);
  assert.equal(m.find((r) => r.profile === "crm:clerk" && r.art.includes("write")).color, "red");
  assert.ok(!m.some((r) => r.profile === "crm:agent"), "a row the server does not list is left out");
  assert.ok(m.some((r) => r.profile === "crm:x" && r.source === "server" && r.sign === null));
  assert.ok(m.filter((r) => r.extra).every((r) => r.source === "catalog"), "extra rows stay");
  assert.deepEqual(compareRights(m, answered), [], "what the dry run showed is what the activation is compared with");
});

test("versions: the loaded one, and a later installed one in force after the next start", () => {
  assert.deepEqual(versionOf({ version: "0.4.0", sha256: "ab", latest: { version: "0.5.0", sha256: "cd" } }), { version: "0.4.0", sha256: "ab", bundled: false, pending: "0.5.0" });
  assert.equal(versionOf({ version: "0.4.0", latest: null }).pending, null);
  assert.equal(versionOf({}).version, null);
});

test("the dry run checks the first step; a later step of the chain keeps the catalog's preview", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate?dry_run=true": dry("crm", (a) => ({ ...a, imprinted: 3, rights: a.rights.map((r) => ({ ...r, color: "green" })) })) });
  document.connect(c);
  await settle();
  const p = c.prepare("sales");
  assert.equal(p.steps[0].check, "pending");
  await p.checked;
  assert.deepEqual(p.steps.map((s) => s.check), ["server", "catalog"]);
  assert.ok(p.steps[0].rights.filter((r) => !r.extra).every((r) => r.color === "green"), "the server's colours");
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(c).includes("3 existing objects would receive imprinted types"));
  assert.ok(text(c).includes("Checked by the server in a dry run") && text(c).includes("Preview from the catalog"));
  assert.ok(!c.api.calls.some((x) => x.path === "/v1/modules/sales/activate?dry_run=true"), "sales needs crm active first");
  assert.ok(!c.api.calls.some((x) => x.path === "/v1/modules/crm/activate"), "a dry run only");
});

test("a dry run the server refuses blocks the activation; an answer that is no dry run is not trusted", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate?dry_run=true": { status: 422, body: { error_id: "profile.guardian_not_allowed", description: "only base brings guardian profiles", hint: "remove the guardian profile" } } });
  document.connect(c);
  await settle();
  const p = c.prepare("crm");
  assert.equal(await c.activate(), null, "not while the server checks");
  await p.checked;

  assert.equal(p.steps[0].check, "failed");
  assert.equal(await c.activate(), null);
  assert.ok(!c.api.calls.some((x) => x.path === "/v1/modules/crm/activate"));
  const d = consoleWith({ "POST /v1/modules/crm/activate?dry_run=true": activation("crm") });
  document.connect(d);
  await settle();
  await d.prepare("crm").checked;
  // a server that took the dry run for an activation: the module may be active now, and it says so
  assert.equal(d.prepared, null);
  assert.deepEqual(d.result.done.map((a) => [a.module, !!a.notDry]), [["crm", true]]);
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(d).includes("crm may be active"));
  assert.ok(!d.api.calls.some((x) => x.path === "/v1/modules/crm/activate"));
  // a server before 0.11.1 is not asked for a dry run at all
  const old = consoleWith({ "GET /v1/modules": { body: modules.map((m) => (m.name === "base" ? { ...m, version: "0.11.0" } : m)) } });
  document.connect(old);
  await settle();
  const o = await old.prepare("crm").checked;
  assert.equal(o.steps[0].check, "catalog");
  assert.ok(!old.api.calls.some((x) => x.path.includes("dry_run")));
});

test("notes the dry run adds are shown; nothing has to be accepted", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate?dry_run=true": dry("crm", (a) => ({ ...a, rights: [...a.rights, { profile: "crm:x", art: ["write"], types: ["*"], room: "root", color: "red" }] })) });
  document.connect(c);
  await settle();
  const p = c.prepare("crm");
  await p.checked;
  assert.ok(p.steps[0].rights.some((r) => r.profile === "crm:x" && r.color === "red"));
  assert.ok(!("accepted" in p) && !("reaccept" in p));
});
test("the list shows the version, a pending one, modules not loaded and a stale state", async () => {
  const mods = [{ name: "base", active: true, requires: [], version: "0.11.1" },
    { name: "crm", active: false, requires: ["base"], version: "0.4.0", sha256: "ab", latest: { version: "0.5.0", sha256: "cd" }, stale: { error_id: "module.stale", description: "older module state" } },
    { name: "sales", active: false, requires: ["crm"], loaded: false, loadError: { error_id: "module.untrusted", description: "not signed by a trusted key" } }];
  const c = consoleWith({ "GET /v1/modules": { body: mods } });
  document.connect(c);
  await settle();
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  const all = text(c);
  assert.ok(all.includes("0.4.0") && all.includes("0.5.0 installed, in force after the next start"));
  assert.ok(all.includes("not loaded") && all.includes("not signed by a trusted key"));
  assert.ok(all.includes("older module state"));
  const buttons = (e) => (e?.children ?? []).flatMap((x) => (x instanceof HTMLElement ? [...(x.getAttribute("data-focus")?.startsWith("activate-") ? [x.getAttribute("data-focus")] : []), ...buttons(x)] : []));
  assert.deepEqual(buttons(c), ["activate-crm"], "a module not loaded cannot be activated");
});

test("right before each step the server checks again: new notes do not stop the chain, the result names them as differences", async () => {
  const find = (e, pred) => { for (const x of e?.children ?? []) { if (x instanceof HTMLElement) { if (pred(x)) return x; const f = find(x, pred); if (f) return f; } } return null; };
  const extra = { profile: "sales:x", art: ["write"], types: ["*"], room: "root", color: "red" };
  const c = consoleWith({
    "POST /v1/modules/crm/activate": activation("crm"),
    "POST /v1/modules/sales/activate?dry_run=true": dry("sales", (a) => ({ ...a, rights: [...a.rights, extra] })),
    "POST /v1/modules/sales/activate": { body: { ...activation("sales").body, rights: [...activation("sales").body.rights, extra] } },
  });
  document.connect(c);
  await settle();
  await c.prepare("sales").checked;
  const r = await c.activate();
  assert.deepEqual(r.done.map((a) => a.module), ["crm", "sales"]);
  assert.equal(c.prepared, null);
  assert.equal(c.api.calls.filter((x) => x.path === "/v1/modules/sales/activate?dry_run=true").length, 1, "the recheck right before sales");
  const sales = r.done.find((a) => a.module === "sales");
  assert.deepEqual(sales.differences.map((d) => [d.kind, d.right.profile]), [["server-only", "sales:x"]], "compared with what was shown at the click");
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  const diff = find(c, (x) => x.getAttribute("class") === "mc-diff");
  assert.ok(diff && text(diff).includes("only on the server: sales:x"), "no alert: the block is part of the result's live region");
  assert.equal(diff.getAttribute("role"), null);
});

test("a step that became active meanwhile counts as done; cancel does nothing while the activation runs", async () => {
  let release;
  const c = consoleWith({
    "POST /v1/modules/crm/activate?dry_run=true": ({ body }) => (release ? { status: 409, body: { error_id: "module.active", description: "active" } } : dry("crm")),
    "POST /v1/modules/sales/activate": () => new Promise((r) => { release = () => r(activation("sales")); }),
  });
  document.connect(c);
  await settle();
  await c.prepare("sales").checked;
  release = null;

  // the recheck before crm answers module.active once the activation has begun
  release = () => {};
  const running = c.activate();
  await settle(); await settle();
  c.cancel();
  assert.ok(c.prepared, "cancel is ignored while the activation runs");
  release();
  const r = await running;
  assert.deepEqual(r.done.map((a) => [a.module, !!a.already]), [["crm", true], ["sales", false]]);
});

test("a recheck answered as an activation is reported as possibly active and stops; a refused recheck stops the chain", async () => {
  const c = consoleWith({ "POST /v1/modules/sales/activate?dry_run=true": activation("sales"), "POST /v1/modules/crm/activate": activation("crm") });
  document.connect(c);
  await settle();
  await c.prepare("sales").checked;

  const r = await c.activate();
  assert.deepEqual(r.done.map((a) => [a.module, !!a.notDry]), [["crm", false], ["sales", true]]);
  assert.equal(r.failed, null, "not reported as not activated");
  assert.ok(!c.api.calls.some((x) => x.path === "/v1/modules/sales/activate"));
  const d = consoleWith({ "POST /v1/modules/sales/activate?dry_run=true": { status: 422, body: { error_id: "type.structural_subtype", description: "refused" } }, "POST /v1/modules/crm/activate": activation("crm") });
  document.connect(d);
  await settle();
  await d.prepare("sales").checked;

  const q = await d.activate();
  assert.deepEqual(q, { done: q.done, failed: "sales" });
  assert.deepEqual(q.done.map((a) => a.module), ["crm"]);
});

test("a red row the server judges without a catalog reason says so; a loadError given as text is shown", async () => {
  const preview = rightsPreview(catalog, "crm");
  const green = preview.find((r) => r.color === "green" && !r.extra);
  const m = mergeRights([green], [{ profile: green.profile, art: green.art, types: green.types, room: green.room, color: "red" }]);
  assert.deepEqual(m[0].reasons, ["server"]);
  const c = consoleWith({ "GET /v1/modules": { body: [{ name: "base", active: true, requires: [] }, { name: "crm", active: false, requires: ["base"], loaded: false, loadError: "package missing" }] } });
  document.connect(c);
  await settle();
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(c).includes("package missing"));
});


test("dry runs from 0.11.1-c1 on: earlier pre-releases get the catalog preview only, with a note", async () => {
  for (const [version, dry] of [["0.11.1-b2", false], ["0.11.1-c1", true], ["0.11.1", true], [undefined, false]]) {
    const c = consoleWith({ "GET /v1/modules": { body: modules.map((m) => (m.name === "base" ? { ...m, version } : m)) } });
    document.connect(c);
    await settle();
    const p = await c.prepare("crm").checked;
    assert.equal(p.steps[0].check, dry ? "server" : "catalog", String(version));
    assert.equal(c.api.calls.some((x) => x.path.includes("dry_run")), dry, String(version));
    const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
    assert.equal(text(c).includes("this server cannot check an activation in advance"), !dry, String(version));
  }
});

test("a pending version needs another version, or another sha256 on both sides", async () => {
  const { versionOf } = await import("../lib/modules.js");
  assert.equal(versionOf({ version: "1.0.0", sha256: "a", latest: { version: "1.0.0", sha256: "b" } }).pending, "1.0.0");
  assert.equal(versionOf({ version: "1.0.0", latest: { version: "1.0.0", sha256: "b" } }).pending, null);
  assert.equal(versionOf({ version: "1.0.0", sha256: "a", latest: { version: "1.0.0", sha256: "a" } }).pending, null);
});

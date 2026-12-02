import { test } from "node:test";
import assert from "node:assert/strict";
import { rightsPreview, activationPlan, activationOrder, registryView, compareVersions, compareRights, moduleOf } from "../lib/modules.js";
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

const modules = [{ name: "base", active: true, mandatory: true, requires: [] }, { name: "crm", active: false, requires: ["base"] }, { name: "sales", active: false, requires: ["crm"] }];
const activation = (name) => ({ body: { module: name, txn: 42, rooms: [name], profiles: [], carriers: [], imprinted: 0,
  rights: (rightsPreview(catalog, name) ?? []).map(({ profile, art, types, room, color }) => ({ profile, art, types, room, color })) } });

function consoleWith(routes, operator = null) {
  const c = document.createElement("base-module-console");
  if (operator) c.setAttribute("mode", "operator");
  c.api = fakeApi({ "GET /v1/modules": { body: modules }, "GET /v1/catalog": { body: catalog }, ...routes });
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

test("red rights must be accepted before the activation is sent; requirements go first", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate": activation("crm"), "POST /v1/modules/sales/activate": activation("sales") });
  document.connect(c);
  await settle();
  const p = c.prepare("sales");
  assert.deepEqual(p.steps.map((s) => s.name), ["crm", "sales"]);
  assert.equal(await c.activate(), null, "not without accepting the red rights");
  assert.ok(!c.api.calls.some((x) => x.method === "POST"));
  c.accept();
  const r = await c.activate();
  assert.deepEqual(c.api.calls.filter((x) => x.method === "POST").map((x) => x.path), ["/v1/modules/crm/activate", "/v1/modules/sales/activate"]);
  assert.deepEqual(r.done.map((a) => [a.module, a.differences.length]), [["crm", 0], ["sales", 0]]);
  assert.equal(r.failed, null);
});

test("a refusal stops the chain and is shown with its hint", async () => {
  const c = consoleWith({ "POST /v1/modules/crm/activate": { status: 422, body: { error_id: "profile.foreign_room", description: "a profile names a room that does not exist", hint: "activate the module the room belongs to first" } } });
  document.connect(c);
  await settle();
  c.prepare("sales"); c.accept();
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
  c.prepare("sales"); c.accept();
  const r = await c.activate();
  assert.deepEqual(r.done.map((a) => [a.module, !!a.already, !!a.unreadable]), [["crm", true, false], ["sales", false, true]]);
  assert.equal(r.failed, null);
  // a module the catalog does not describe cannot be prepared into an activation
  const d = consoleWith({ "GET /v1/catalog": { body: { modules: [], types: [] } } });
  document.connect(d);
  await settle();
  d.prepare("crm");
  assert.equal(await d.activate(), null);
  assert.ok(!d.api.calls.some((x) => x.method === "POST"));
});

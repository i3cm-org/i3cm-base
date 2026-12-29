// The page logic of the frame (lib/pagenav.js) with a fake fetch, clock, history and location:
// the start, what an address shows, re-checks, another person, the account switch by an
// invitation link, the module a container belongs to.
import { test } from "node:test";
import assert from "node:assert/strict";
import { pageNav, SETTINGS_PAGE, pageAddress, readAddress, scopeOf, setScope, startError, moduleLoads, nodeContext, aspectModule, HIDDEN_RECHECK_MS } from "../lib/pagenav.js";
import { apiCaller } from "../lib/api-call.js";
import { describeFailure, NetworkError } from "../lib/failure.js";
import { ApiError } from "../lib/api-error.js";
import { placePages, readPages } from "../lib/pages.js";
import { FRESH_MS } from "../lib/pagelist.js";
import { installDom } from "../lib/testing.js";

const LIST = [
  { module: "tasks", moduleTitle: "Tasks", name: "main", level: "work", title: "Tasks" },
  { module: "tasks", moduleTitle: "Tasks", name: "board", level: "work", title: "Board" },
  { frame: true, name: "devices", level: "self", title: "Devices" },
  { frame: true, module: "tasks", moduleTitle: "Tasks", name: "profiles", level: "useradmin", title: "Profiles" },
  { module: "tasks", moduleTitle: "Tasks", name: "config", level: "moduleadmin", title: "Configuration" },
  { frame: true, name: "modules", level: "tenantadmin", title: "Modules" },
  { frame: true, module: "tasks", moduleTitle: "Tasks", name: "module", level: "tenantadmin", title: "Tasks in this tenant" },
];
const TEMPLATES = [{ page: "tasks" }, { page: "tasks", name: "board" }, { page: "tasks", name: "config" }];
const ME = { displayName: "A" };
const deferred = () => { let resolve; const promise = new Promise((r) => (resolve = r)); return { promise, resolve }; };

/**
 * A fake network: routes "METHOD /path" (query ignored, or with the query for an exact match) answer
 * {status, body, headers, wait} or "network"; an array is a queue (its last entry stays). Every
 * request is recorded with its headers; `log` receives "METHOD /path" in order.
 */
function fakeFetch(routes, log = []) {
  const fetch = async (url, init = {}) => {
    const method = (init.method ?? "GET").toUpperCase();
    const path = String(url);
    fetch.calls.push({ method, path, headers: init.headers ?? {}, body: init.body, cache: init.cache });
    log.push(`${method} ${path.split("?")[0]}`);
    let r = routes[`${method} ${path}`] ?? routes[`${method} ${path.split("?")[0]}`];
    if (Array.isArray(r)) r = r.length > 1 ? r.shift() : r[0];
    if (typeof r === "function") r = await r();
    if (r?.wait) await r.wait;
    if (r === "network") throw new TypeError("Failed to fetch");
    r ??= { status: 404 };
    const status = r.status ?? 200;
    const text = r.body === undefined ? "" : typeof r.body === "string" ? r.body : JSON.stringify(r.body);
    return { status, ok: status >= 200 && status < 300, headers: new Map(Object.entries(r.headers ?? {})), json: async () => JSON.parse(text), text: async () => text };
  };
  fetch.calls = [];
  return fetch;
}
const listRequests = (fetch) => fetch.calls.filter((c) => c.path.startsWith("/v1/ui/pages"));
const startRoutes = (list = LIST, extra = {}) => ({
  "GET /v1/me": { body: ME }, "GET /v1/aspects": { body: [{ name: "tasks:mine" }] }, "GET /v1/modules": { body: [{ name: "tasks", active: true }] },
  "GET /v1/ui/pages": [{ body: list, headers: { ETag: '"1"' } }], ...extra,
});

/** A navigation over the fake network, with a clock, history and location. */
function setup({ routes = startRoutes(), hash = "", templates = TEMPLATES, loadModule, headers, settings, readSettings } = {}) {
  let t = 1000;
  const log = [];
  const fetch = fakeFetch(routes, log);
  const location = { hash, pathname: "/", search: "" };
  const history = {
    entries: [],
    pushState(_, __, h) { this.entries.push(["push", h]); location.hash = h; },
    replaceState(_, __, h) { this.entries.push(["replace", h]); location.hash = h.includes("#") ? h.slice(h.indexOf("#")) : ""; },
  };
  const events = [], loaded = [];
  let nav;
  const unauthorized = () => { events.push("401"); nav.clear(); };
  const api = apiCaller({ fetch, now: () => t, sleep: async () => {}, unauthorized, session: () => nav.session });
  nav = pageNav({
    api, fetch, ...(headers ? { headers } : {}), now: () => t, history, location, templates: () => templates, framePages: ["devices", "drones", "modules"],
    loadModule: loadModule ?? (async (m) => { loaded.push(m); return true; }),
    changed: () => events.push("changed"), failed: (e) => events.push(e ? `failed: ${describeFailure(e)}` : "ok"),
    warn: (d) => events.push(`warn ${d.length}`), unauthorized, ...(settings ? { settings } : {}), ...(readSettings ? { readSettings } : {}),
  });
  return { nav, fetch, log, events, loaded, location, history, routes, tick: (ms) => (t += ms) };
}

// ---- start ----------------------------------------------------------------------------------

test("start: me, aspects, modules, then one request for the list; an unlisted address then needs no second one", async () => {
  const s = setup({ hash: "#p=tasks/gone" });
  const modulesSeen = [];
  const r = await s.nav.start({ modules: async (mods, aspects) => { modulesSeen.push(mods.length, aspects.length); } });
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/aspects", "GET /v1/modules", "GET /v1/ui/pages"]);
  assert.deepEqual(modulesSeen, [1, 1], "the module files are loaded between the modules and the list");
  assert.equal(r.me.displayName, "A");
  assert.deepEqual(r.pages.map((p) => p.key), ["tasks/main", "tasks/board", "_/devices", "_/profiles/tasks", "tasks/config", "_/modules", "_/module/tasks"]);
  const [list] = listRequests(s.fetch);
  assert.equal(list.cache, "no-store");
  assert.equal(list.headers["If-None-Match"], undefined);
  assert.deepEqual(s.loaded, ["tasks"], "the modules of listed pages are loaded");
  const v = await s.nav.resolve(readAddress(s.location.hash));
  assert.equal(v.show, "not-available");
  assert.equal(listRequests(s.fetch).length, 1, "the list is fresh: no re-check");
});

test("start stops on a failing list, with four distinguishable texts; nothing is listed", async () => {
  const cases = [
    [{ status: 404 }, "GET /v1/ui/pages: HTTP 404, no error body"],
    [{ status: 500, body: { error_id: "server.internal", description: "boom" } }, "GET /v1/ui/pages: server.internal: boom"],
    ["network", "GET /v1/ui/pages: network failure"],
    [{ body: {} }, "GET /v1/ui/pages: the answer is not a list of pages"],
  ];
  const texts = new Set();
  for (const [answer, text] of cases) {
    const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [answer] }) });
    const e = await s.nav.start().then(() => null, (x) => x);
    assert.ok(e, `${text}: thrown`);
    assert.equal(startError(e), text);
    assert.deepEqual(s.nav.pages, []);
    texts.add(startError(e));
  }
  assert.equal(texts.size, 4);
});

test("start stops when GET /v1/modules fails; the list is not asked for", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/modules": { status: 500 } }) });
  const e = await s.nav.start().then(() => null, (x) => x);
  assert.ok(e instanceof ApiError);
  assert.equal(startError(e), "GET /v1/modules: HTTP 500, no error body");
  assert.equal(listRequests(s.fetch).length, 0);
});

test("start: malformed entries are left out with exactly one warning", async () => {
  const bad = [...LIST, { module: "tasks", name: "x", level: "boss" }, { module: "tasks", name: "y", level: "operator" }, { module: "tasks", level: "work" }, LIST[0]];
  const s = setup({ routes: startRoutes(bad) });
  const r = await s.nav.start();
  assert.equal(r.pages.length, LIST.length);
  assert.deepEqual(s.events.filter((e) => e.startsWith("warn")), ["warn 4"]);
});

test("a start is bound to its session: a clearing or a newer start makes it render nothing", async () => {
  const gate = deferred();
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/aspects": { body: [], wait: gate.promise } }) });
  const first = s.nav.start();
  s.nav.clear();
  gate.resolve();
  assert.equal(await first, null);
  const gate2 = deferred();
  s.routes["GET /v1/aspects"] = [{ body: [], wait: gate2.promise }, { body: [] }];
  const older = s.nav.start(), newer = s.nav.start();
  gate2.resolve();
  assert.equal(await older, null);
  assert.ok(await newer);
});

test("a start overtaken whose request then fails shows nothing: no error reaches the caller", async () => {
  for (const failing of ["GET /v1/me", "GET /v1/aspects", "GET /v1/modules", "GET /v1/ui/pages"]) {
    for (const answer of [{ status: 500 }, "network"]) {
      const gate = deferred();
      const s = setup({ routes: startRoutes(LIST, { [failing]: [{ wait: gate.promise, ...(answer === "network" ? {} : answer) }] }) });
      if (answer === "network") s.routes[failing] = [async () => { await gate.promise; return "network"; }];
      const old = s.nav.start();
      s.nav.clear();
      gate.resolve();
      assert.equal(await old, null, `${failing}, ${answer.status ?? answer}`);
    }
  }
  // overtaken by a newer start in the same session
  const gate = deferred();
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/aspects": [{ status: 503, wait: gate.promise }, { body: [] }] }) });
  const older = s.nav.start();
  // the older start waits for its (failing) GET /v1/aspects before the newer one begins
  while (!s.log.includes("GET /v1/aspects")) await new Promise((r) => setTimeout(r, 0));
  const newer = s.nav.start();
  gate.resolve();
  assert.equal(await older, null);
  assert.ok(await newer);
  // a start still current reports its failure
  const own = setup({ routes: startRoutes(LIST, { "GET /v1/aspects": { status: 500 } }) });
  await assert.rejects(() => own.nav.start(), ApiError);
});

test("a 401 to a request of an earlier session leaves the new session alone; a 401 of the current one ends it and is reported", async () => {
  const gate = deferred();
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/me": [{ status: 401, wait: gate.promise }, { body: ME }] }) });
  const old = s.nav.start();
  s.nav.clear();
  const fresh = s.nav.start();
  const session = s.nav.session;
  gate.resolve();
  assert.equal(await old, null);
  assert.ok(await fresh, "the new session starts");
  assert.equal(s.nav.session, session, "nothing cleared the new session");
  assert.ok(!s.events.includes("401"));
  const own = setup({ routes: startRoutes(LIST, { "GET /v1/me": { status: 401 } }) });
  const e = await own.nav.start().then(() => null, (x) => x);
  assert.equal(e?.status, 401, "the sign-in that failed learns why");
  assert.equal(e.ended, true);
  assert.deepEqual(own.events, ["401"]);
});

test("a 401 to the list of pages at the start ends the session as any other request does, and is reported", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": { status: 401 } }) });
  const session = s.nav.session;
  const e = await s.nav.start().then(() => null, (x) => x);
  assert.equal(e?.status, 401);
  assert.equal(e.error_id, "auth.not_signed_in", "a pasted token that is not accepted is still told as such");
  assert.equal(e.ended, true);
  assert.equal(e.request, "GET /v1/ui/pages");
  assert.deepEqual(s.events, ["401"]);
  assert.ok(s.nav.session > session, "cleared");
});

// ---- what an address shows ------------------------------------------------------------------

test("addresses: the 0.11 form, a missing template, frame pages, malformed and unknown ones", async () => {
  const s = setup({ templates: [{ page: "tasks" }] });
  await s.nav.start();
  const main = await s.nav.resolve({ p: "tasks" });
  assert.equal(main.show, "module", "#p=<ns> is the page main, a template without data-name");
  assert.equal(main.page.key, "tasks/main");
  assert.equal((await s.nav.resolve({ p: "tasks/board" })).show, "missing");
  assert.equal((await s.nav.resolve({ p: "_/modules" })).show, "frame");
  const before = s.fetch.calls.length;
  for (const p of ["a/b/c", "_/", "", "Tasks/main"]) assert.equal((await s.nav.resolve({ p })).show, "not-available", p);
  s.tick(FRESH_MS);
  for (const p of ["a/b/c", "_/"]) assert.equal((await s.nav.resolve({ p })).show, "not-available", p);
  assert.equal(s.fetch.calls.length, before, "a malformed address is not re-checked");
});

test("generic pages about a module: listed but not built here, named with the module's title; nothing else is asked", async () => {
  const s = setup({ routes: startRoutes([...LIST, { frame: true, name: "future", level: "tenantadmin", title: "Future" }]) });
  await s.nav.start();
  const before = s.fetch.calls.length;
  const profiles = await s.nav.resolve({ p: "_/profiles/tasks" });
  assert.equal(profiles.show, "frame-missing");
  assert.equal(profiles.about, "Tasks");
  assert.deepEqual(profiles.bar, { group: "Tasks", title: "Profiles" });
  const module = await s.nav.resolve({ p: "_/module/tasks" });
  assert.equal(module.show, "frame-missing");
  assert.equal(module.page.key, "_/module/tasks");
  const future = await s.nav.resolve({ p: "_/future" });
  assert.equal(future.show, "frame-missing");
  assert.equal(future.about, null);
  assert.deepEqual(future.bar, { group: null, title: "Future" });
  assert.equal(s.fetch.calls.length, before, "no request to /v1/assignments or elsewhere");
});

test("the line back to Administration names the module's group; pages of other levels have none", async () => {
  const s = setup();
  await s.nav.start();
  assert.deepEqual((await s.nav.resolve({ p: "tasks/config" })).bar, { group: "Tasks", title: "Configuration" });
  assert.deepEqual((await s.nav.resolve({ p: "_/modules" })).bar, { group: null, title: "Modules" });
  assert.equal((await s.nav.resolve({ p: "tasks/main" })).bar, null);
  assert.equal((await s.nav.resolve({ p: "_/devices" })).bar, null);
  const admin = await s.nav.resolve({ p: "_/admin" });
  assert.equal(admin.show, "admin");
  assert.equal(s.nav.shown, "_/admin");
});

test("My settings (_/settings) is not in the list: there only while the frame has a tab for it", async () => {
  let tabs = 0;
  const s = setup({ settings: () => tabs > 0 });
  await s.nav.start();
  assert.equal((await s.nav.resolve({ p: "_/settings" })).show, "not-available", "no tab: not available");
  tabs = 1;
  const v = await s.nav.resolve({ p: "_/settings" }, { push: true });
  assert.equal(v.show, "settings");
  assert.equal(v.page, SETTINGS_PAGE);
  assert.equal(v.bar, null, "no line back to Administration");
  assert.equal(s.nav.shown, "_/settings");
  assert.deepEqual(s.history.entries.at(-1), ["push", "#p=_/settings"]);
  assert.equal(s.nav.gone(), false);
  tabs = 0;
  assert.equal(s.nav.gone(), true, "without a tab the page shown is gone");
  // a frame without the option has no My settings
  const plain = setup();
  await plain.nav.start();
  assert.equal((await plain.nav.resolve({ p: "_/settings" })).show, "not-available");
});

test("My settings waits for its tabs; an open overtaken meanwhile is stale", async () => {
  let tabs = 0, reads = 0, release;
  const s = setup({ settings: () => tabs > 0, readSettings: () => { reads++; return new Promise((r) => (release = () => { tabs = 1; r(); })); } });
  await s.nav.start();
  const waiting = s.nav.resolve({ p: "_/settings" });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(reads, 1);
  release();
  assert.equal((await waiting).show, "settings", "the tabs came: shown");
  // read while no tab: a node selected meanwhile wins
  tabs = 0;
  const overtaken = s.nav.resolve({ p: "_/settings" });
  await new Promise((r) => setTimeout(r, 0));
  s.nav.hide();
  release();
  assert.deepEqual(await overtaken, { stale: true });
  // a failed read refuses the address
  let failed = 0;
  const failing = setup({ settings: () => false, readSettings: async () => { failed++; throw new Error("no version"); } });
  await failing.nav.start();
  assert.equal((await failing.nav.resolve({ p: "_/settings" })).show, "not-available");
  assert.equal(failed, 2, "a failed read is asked exactly once more");
  // the second read brings the tabs (the first was a read joined with only its remaining time)
  let late = 0, had = 0;
  const second = setup({ settings: () => had > 0, readSettings: async () => { if (late++ === 0) throw new Error("timed out"); had = 1; } });
  await second.nav.start();
  assert.equal((await second.nav.resolve({ p: "_/settings" })).show, "settings");
  assert.equal(late, 2);
});

test("_/settings listed by the server: My settings with a tab of the frame, else a frame page it does not have", async () => {
  const listed = [...LIST, { frame: true, name: "settings", level: "self", title: "Settings of the server" }];
  let tabs = 1;
  const s = setup({ routes: startRoutes(listed), settings: () => tabs > 0 });
  await s.nav.start();
  const v = await s.nav.resolve({ p: "_/settings" });
  assert.equal(v.show, "settings");
  assert.equal(v.page.title, "Settings of the server", "the server's entry");
  tabs = 0;
  assert.equal((await s.nav.resolve({ p: "_/settings" })).show, "frame-missing");
});

test("the overview needs a page of an administration level", async () => {
  const s = setup({ routes: startRoutes(LIST.filter((p) => p.level === "work" || p.level === "self")) });
  await s.nav.start();
  assert.equal((await s.nav.resolve({ p: "_/admin" })).show, "not-available");
});

test("an unlisted address: one re-check with If-None-Match when the list is old, none when fresh", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { status: 304 }] }) });
  await s.nav.start();
  assert.equal((await s.nav.resolve({ p: "tasks/other" })).show, "not-available");
  assert.equal(listRequests(s.fetch).length, 1);
  s.tick(FRESH_MS + 1);
  assert.equal((await s.nav.resolve({ p: "tasks/other" })).show, "not-available");
  const lists = listRequests(s.fetch);
  assert.equal(lists.length, 2);
  assert.equal(lists[1].headers["If-None-Match"], '"1"');
  assert.equal((await s.nav.resolve({ p: "tasks/other" })).show, "not-available");
  assert.equal(listRequests(s.fetch).length, 2, "confirmed by the 304: fresh again");
});

test("an unlisted address that the re-check lists opens", async () => {
  const more = [...LIST, { module: "tasks", moduleTitle: "Tasks", name: "late", level: "work", title: "Late" }];
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: more, headers: { ETag: '"2"' } }] }), templates: [...TEMPLATES, { page: "tasks", name: "late" }] });
  await s.nav.start();
  s.tick(FRESH_MS);
  const v = await s.nav.resolve({ p: "tasks/late" });
  assert.equal(v.show, "module");
  assert.ok(s.events.includes("changed"));
});

test("node context: any aspect the caller can read, also of another module; unreadable gives a notice; another failure is named", async () => {
  const node = { attributes: [{ key: "subject", values: ["x"] }, { key: "tags", values: ["a", "b"] }], node: { id: "o1", type: "mail:Message" } };
  const s = setup({ routes: startRoutes(LIST, {
    "GET /v1/aspects/mail%3Ainbox/node?node=o%3A1": { body: node },
    "GET /v1/aspects/mail%3Ainbox/node?node=o%3A2": { status: 403, body: { error_id: "rights.denied" } },
    "GET /v1/aspects/mail%3Ainbox/node?node=o%3A3": { status: 404 },
    "GET /v1/aspects/mail%3Ainbox/node?node=o%3A4": { body: { attributes: [] } },
    "GET /v1/aspects/mail%3Ainbox/node?node=o%3A5": { status: 500 },
    "GET /v1/aspects/mail%3Ainbox/node?node=f%3A1%3Aconcerns": { status: 400, body: { error_id: "aspect.bad_node", description: "details exist for objects and types" } },
    "GET /v1/aspects/mail%3Ainbox/node?node=g%3Ax": { status: 400, body: { error_id: "aspect.unknown" } },
  }) });
  await s.nav.start();
  const ok = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: "o:1" }, { push: true });
  assert.equal(ok.show, "module");
  assert.deepEqual(ok.context, { id: "o1", aspect: "mail:inbox", type: "mail:Message", node: node.node, attrs: { subject: "x", tags: ["a", "b"] } });
  assert.equal(ok.notice, null);
  assert.deepEqual(s.history.entries.at(-1), ["push", "#p=tasks/main&a=mail:inbox&n=o:1"], "written with / and : as documented");
  for (const n of ["o:2", "o:3", "o:4"]) {
    const v = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n });
    assert.equal(v.context, null, n);
    assert.equal(v.notice, "unreadable", n);
    assert.equal(v.failure, null, n);
  }
  const failed = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: "o:5" });
  assert.equal(failed.notice, null);
  assert.equal(describeFailure(failed.failure), "HTTP 500, no error body");
  assert.equal(failed.show, "module", "the page is shown in every case");
  const folder = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: "f:1:concerns" });
  assert.equal(folder.context, null, "a folder has no details");
  assert.equal(folder.notice, null, "and is not reported as unreadable");
  assert.equal(folder.failure, null, "nor as a failure");
  const other = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: "g:x" });
  assert.equal(other.failure?.error_id, "aspect.unknown", "another 400 is still named");
});

test("addresses are written with / and : and read in both forms; an address given stays while it names the page", async () => {
  assert.equal(pageAddress({ p: "example/connect", a: "tasks:mine", n: "o:1" }), "#p=example/connect&a=tasks:mine&n=o:1");
  assert.equal(pageAddress({ a: "x", n: "a b&c=d#e%" }), "#a=x&n=a%20b%26c%3Dd%23e%25");
  assert.equal(pageAddress({ a: "x", n: "", f: undefined, v: null }), "#a=x&n=");
  assert.deepEqual(readAddress("#p=_%2Fadmin&a=tasks%3Amine"), { p: "_/admin", a: "tasks:mine" });
  assert.deepEqual(readAddress("#p=_/admin&a=tasks:mine"), { p: "_/admin", a: "tasks:mine" });
  const s = setup({ hash: "#p=tasks&v=7" });
  await s.nav.start();
  await s.nav.resolve(readAddress(s.location.hash));
  assert.equal(s.location.hash, "#p=tasks&v=7", "kept: it names the page shown");
  s.location.hash = "#p=tasks%2Fboard";
  await s.nav.resolve(readAddress(s.location.hash));
  assert.equal(s.location.hash, "#p=tasks%2Fboard");
  await s.nav.resolve({ p: "tasks/main" }, { push: true });
  assert.deepEqual(s.history.entries.at(-1), ["push", "#p=tasks/main"]);
  await s.nav.resolve({ p: "_/admin" }, { push: true });
  assert.deepEqual(s.history.entries.at(-1), ["push", "#p=_/admin"]);
});

test("a newer open, a node shown or the end of the session overtakes an open waiting for the network", async () => {
  const gate = deferred();
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/aspects/tasks%3Amine/node": { body: { node: { id: "1" } }, wait: gate.promise } }) });
  await s.nav.start();
  const slow = s.nav.resolve({ p: "tasks/main", a: "tasks:mine", n: "o:1" });
  s.nav.hide();
  gate.resolve();
  assert.deepEqual(await slow, { stale: true });
  assert.equal(s.nav.shown, null);
});

// ---- the list during the session ------------------------------------------------------------

test("tab hidden for more than a minute: one re-check with If-None-Match; 304 renders nothing, a new list does", async () => {
  const more = [...LIST, { module: "tasks", moduleTitle: "Tasks", name: "audit", level: "moduleadmin", title: "Audit" }];
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { status: 304 }, { body: more, headers: { ETag: '"2"' } }] }) });
  await s.nav.start();
  assert.equal(s.nav.visibility("hidden"), false);
  s.tick(HIDDEN_RECHECK_MS - 1000);
  assert.equal(s.nav.visibility("visible"), false, "59 seconds: no re-check");
  s.nav.visibility("hidden");
  s.tick(HIDDEN_RECHECK_MS + 1000);
  assert.equal(s.nav.visibility("visible"), true);
  assert.deepEqual(await s.nav.recheck(), { changed: false });
  assert.equal(listRequests(s.fetch)[1].headers["If-None-Match"], '"1"');
  assert.ok(!s.events.includes("changed"), "304: nothing anew");
  assert.deepEqual(await s.nav.recheck(), { changed: true });
  assert.ok(s.events.includes("changed"));
  assert.ok(s.nav.listed("tasks/audit"));
  assert.ok(placePages(s.nav.pages).admin.find((g) => g.module === "tasks").pages.some((p) => p.name === "audit"));
});

test("a failing re-check keeps the list and says so; the next trigger asks again; a 401 ends the session", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { status: 500 }, "network", { status: 401 }] }) });
  await s.nav.start();
  const before = s.nav.pages;
  const a = await s.nav.recheck();
  assert.equal(describeFailure(a.failure), "HTTP 500, no error body");
  assert.equal(s.nav.pages, before);
  const b = await s.nav.recheck();
  assert.ok(b.failure instanceof NetworkError);
  assert.deepEqual(s.events.filter((e) => e.startsWith("failed")), ["failed: HTTP 500, no error body", "failed: network failure"]);
  assert.equal(listRequests(s.fetch).length, 3, "no repetition of its own: one request per trigger");
  assert.deepEqual(await s.nav.recheck(), { stale: true });
  assert.ok(s.events.includes("401"));
  assert.deepEqual(s.nav.pages, []);
});

test("another person: after the session is cleared the first list request carries no If-None-Match", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: LIST.slice(0, 1), headers: { ETag: '"9"' } }] }) });
  await s.nav.start();
  await s.nav.resolve({ p: "tasks/main" });
  s.nav.clear();
  assert.deepEqual(s.nav.pages, []);
  assert.equal(s.nav.shown, null);
  const r = await s.nav.start();
  assert.equal(listRequests(s.fetch)[1].headers["If-None-Match"], undefined);
  assert.deepEqual(r.pages.map((p) => p.key), ["tasks/main"]);
});

test("a shown page that drops out of the list stays, marked; opened again it is not available", async () => {
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: LIST.filter((p) => p.name !== "config"), headers: { ETag: '"2"' } }] }) });
  await s.nav.start();
  await s.nav.resolve({ p: "tasks/config" });
  assert.equal(s.nav.gone(), false);
  await s.nav.recheck();
  assert.equal(s.nav.shown, "tasks/config");
  assert.equal(s.nav.gone(), true);
  await s.nav.resolve({ p: "tasks/main" });
  assert.equal((await s.nav.resolve({ p: "tasks/config" })).show, "not-available");
});

test("a page of a module whose files are still loading waits for them and is not missing", async () => {
  const templates = [];
  let pending = null;
  const s = setup({ templates, loadModule: async () => { if (pending) await pending; return true; } });
  await s.nav.start();
  const gate = deferred();
  pending = gate.promise;
  const opening = s.nav.resolve({ p: "tasks/main" });
  await new Promise((r) => setTimeout(r, 0));
  templates.push({ page: "tasks" });
  gate.resolve();
  assert.equal((await opening).show, "module");
});

test("a re-check joining one that applies a new list returns after its modules are loaded", async () => {
  const gate = deferred();
  let loaded = false;
  const s = setup({
    routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: [...LIST, { module: "late", name: "main", level: "work" }], headers: { ETag: '"2"' } }] }),
    loadModule: async (m) => { if (m === "late") { await gate.promise; loaded = true; } return true; },
  });
  await s.nav.start();
  const a = s.nav.recheck(), b = s.nav.recheck();
  let bDone = false;
  b.then(() => (bDone = true));
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(bDone, false, "not before the module is loaded");
  gate.resolve();
  assert.deepEqual(await a, { changed: true });
  assert.deepEqual(await b, { changed: false });
  assert.equal(loaded, true);
});

test("module loads: one per module and session; a failed one is asked for again; cleared with the session", async () => {
  let calls = 0, fail = true;
  const loads = moduleLoads(async () => { calls++; if (fail) throw new TypeError("offline"); });
  const [a, b] = [loads.load("m"), loads.load("m")];
  assert.equal(a, b);
  assert.equal(await a, false);
  fail = false;
  assert.equal(await loads.load("m"), true, "asked for again");
  assert.equal(await loads.load("m"), true);
  assert.equal(calls, 2);
  loads.clear();
  await loads.load("m");
  assert.equal(calls, 3);
});

// ---- account switch by an invitation link ---------------------------------------------------

/** An app with a page open, then `#invite=…` in the same tab. */
async function switching({ redeem = { status: 200, body: {} }, confirmed = true, running = true, probe = { body: ME }, headers } = {}) {
  const routes = startRoutes(LIST, {
    "GET /v1/me": [{ body: ME }, probe, { body: ME }],
    "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: LIST.slice(0, 2), headers: { ETag: '"2"' } }],
    "POST /v1/invitations/redeem": [redeem],
  });
  const s = setup({ routes, headers });
  await s.nav.start();
  await s.nav.resolve({ p: "tasks/config" });
  s.log.length = 0;
  const order = s.log;
  const r = await s.nav.invite("secret-0123456789", {
    confirm: () => { order.push("confirm"); return confirmed; },
    running: () => running,
    clear: () => { order.push("clear"); s.nav.clear(); },
    loading: () => order.push("loading"),
    start: async () => { order.push("start"); return s.nav.start(); },
    refused: (e) => order.push(`refused: ${describeFailure(e)}`),
    deviceName: "test",
  });
  return { ...s, order, r };
}

test("account switch confirmed: cleared and loading before the redeem request; the start after it, without the previous ETag", async () => {
  const s = await switching();
  assert.deepEqual(s.order, ["GET /v1/me", "confirm", "clear", "loading", "POST /v1/invitations/redeem", "start", "GET /v1/me", "GET /v1/aspects", "GET /v1/modules", "GET /v1/ui/pages"]);
  const redeem = s.fetch.calls.find((c) => c.method === "POST");
  assert.deepEqual(JSON.parse(redeem.body), { secret: "secret-0123456789", deviceName: "test", replace: true });
  assert.equal(listRequests(s.fetch).at(-1).headers["If-None-Match"], undefined);
  assert.equal(s.nav.shown, null, "the previous person's page is gone");
  assert.deepEqual(s.nav.pages.map((p) => p.key), ["tasks/main", "tasks/board"]);
  assert.equal(s.location.hash, "", "the secret leaves the address at once");
});

test("the check whether the browser is signed in sends the headers of every call (a pasted token counts)", async () => {
  const s = await switching({ headers: () => ({ Authorization: "Bearer t-1", "Accept-Language": "en" }) });
  const probe = s.fetch.calls.filter((c) => c.path === "/v1/me")[1];
  assert.equal(probe.headers.Authorization, "Bearer t-1");
  assert.ok(s.order.includes("confirm"), "a token session is asked as well");
});

test("running app, the check answers 401: not signed in; no question, cleared, redeemed without replace", async () => {
  const s = await switching({ probe: { status: 401 } });
  assert.deepEqual(s.order.slice(0, 4), ["GET /v1/me", "clear", "loading", "POST /v1/invitations/redeem"]);
  assert.equal(JSON.parse(s.fetch.calls.find((c) => c.method === "POST").body).replace, false);
});

for (const [what, probe] of [["gets no answer", "network"], ["answers 503", { status: 503 }]]) {
  test(`running app, the check ${what}: asked, not cleared before; declined keeps the app; confirmed replaces`, async () => {
    const declined = await switching({ probe, confirmed: false });
    assert.deepEqual(declined.order, ["GET /v1/me", "confirm"]);
    assert.equal(declined.nav.shown, "tasks/config", "the running app keeps its page");
    assert.equal(declined.nav.pages.length, LIST.length);
    const confirmed = await switching({ probe });
    assert.deepEqual(confirmed.order.slice(0, 5), ["GET /v1/me", "confirm", "clear", "loading", "POST /v1/invitations/redeem"]);
    assert.equal(JSON.parse(confirmed.fetch.calls.find((c) => c.method === "POST").body).replace, true);
  });
}

test("account switch: an answer of the previous session arriving afterwards changes nothing", async () => {
  const gate = deferred();
  const s = setup({ routes: startRoutes(LIST, { "GET /v1/ui/pages": [{ body: LIST, headers: { ETag: '"1"' } }, { body: [], wait: gate.promise }, { body: LIST.slice(0, 1), headers: { ETag: '"3"' } }], "POST /v1/invitations/redeem": { body: {} } }) });
  await s.nav.start();
  const old = s.nav.recheck();
  await s.nav.invite("secret-0123456789", { confirm: () => true, running: () => true, clear: () => s.nav.clear(), start: () => s.nav.start(), refused: () => {} });
  gate.resolve();
  assert.deepEqual(await old, { stale: true });
  assert.deepEqual(s.nav.pages.map((p) => p.key), ["tasks/main"]);
});

test("account switch declined: nothing redeemed, no second start, the running app keeps its page", async () => {
  const s = await switching({ confirmed: false });
  assert.deepEqual(s.order, ["GET /v1/me", "confirm"]);
  assert.equal(s.nav.shown, "tasks/config");
  assert.equal(s.nav.pages.length, LIST.length);
});

test("invitation declined in a tab whose app does not run yet: the ordinary start follows", async () => {
  const s = await switching({ confirmed: false, running: false });
  assert.deepEqual(s.order.slice(0, 3), ["GET /v1/me", "confirm", "start"]);
  assert.ok(!s.order.includes("POST /v1/invitations/redeem"));
});

test("account switch refused by the server: the error, nothing of the previous person, no start", async () => {
  const s = await switching({ redeem: { status: 410, body: { error_id: "invitation.expired", description: "expired" } } });
  assert.deepEqual(s.order, ["GET /v1/me", "confirm", "clear", "loading", "POST /v1/invitations/redeem", "refused: invitation.expired: expired"]);
  assert.equal(s.nav.shown, null);
  assert.deepEqual(s.nav.pages, []);
});

// ---- places and containers ------------------------------------------------------------------

test("person menu: Devices, then Invite an agent, then the modules' pages; groups by module title", () => {
  const pages = readPages([
    { module: "zeta", moduleTitle: "Alpha", name: "own", level: "self", title: "Own" },
    { frame: true, name: "invite-agent", level: "self", title: "Invite an agent" },
    { frame: true, name: "devices", level: "self", title: "Devices" },
    { module: "beta", moduleTitle: "Beta", name: "cfg", level: "moduleadmin", title: "Settings" },
    { module: "zeta", moduleTitle: "Alpha", name: "tenant", level: "tenantadmin", title: "In this tenant" },
    { frame: true, name: "modules", level: "tenantadmin", title: "Modules" },
  ]);
  const { self, admin } = placePages(pages);
  assert.deepEqual(self.map((p) => p.key), ["_/devices", "_/invite-agent", "zeta/own"]);
  assert.deepEqual(admin.map((g) => g.title), [null, "Alpha", "Beta"], "This tenant first, then by title, not by first appearance");
});

test("data-module on containers: pages of a module and about a module, aspects of a module; not the frame's own", () => {
  installDom();
  const el = (t) => document.createElement(t);
  const [modulePage, aboutModule, own] = readPages([LIST[0], LIST[3], LIST[2]]);
  assert.equal(setScope(el("div"), scopeOf({ page: modulePage })).getAttribute("data-module"), "tasks");
  assert.equal(setScope(el("div"), scopeOf({ page: aboutModule })).getAttribute("data-module"), "tasks");
  assert.equal(setScope(el("div"), scopeOf({ page: own })).getAttribute("data-module"), null);
  assert.equal(setScope(el("fluent-tree-item"), scopeOf({ aspect: "tasks:mine" })).getAttribute("data-module"), "tasks");
  const detail = setScope(el("section"), scopeOf({ aspect: "mail:inbox" }));
  assert.equal(setScope(detail, scopeOf({ aspect: "_id" })).getAttribute("data-module"), null, "removed for an aspect without module");
  assert.equal(scopeOf({ aspect: "Bad Name:x" }), null);
  assert.equal(scopeOf({ aspect: "my_mod:x" }), "my_mod");
  assert.equal(scopeOf({ page: { module: "MyMod" } }), "MyMod");
  assert.equal(aspectModule("tasks:mine"), "tasks");
});

test("nodeContext: null without a node; single values unwrapped", () => {
  assert.equal(nodeContext("a", {}), null);
  assert.deepEqual(nodeContext("a", { node: { id: "1" }, attributes: [{ key: "k", values: [] }] }).attrs, { k: undefined });
});

test("node context of the root (n=) of a readable aspect and of a folder: made without a request; other places are read", async () => {
  const FOLDER = "f:0b1e2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d:files";
  const s = setup({ routes: startRoutes(LIST, {
    "GET /v1/aspects/tasks%3Amine/node?node=f%3Agarbage": { status: 400, body: { error_id: "aspect.bad_node" } },
  }) });
  await s.nav.start();
  const before = s.fetch.calls.length;
  const root = await s.nav.resolve({ p: "tasks/main", a: "tasks:mine", n: "" }, { push: true });
  assert.deepEqual(root.context, { id: null, aspect: "tasks:mine", type: null, node: { node: "" }, attrs: {} });
  assert.deepEqual(s.history.entries.at(-1), ["push", "#p=tasks/main&a=tasks:mine&n="], "the root keeps n=");
  const folder = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: FOLDER });
  assert.deepEqual(folder.context, { id: null, aspect: "mail:inbox", type: null, node: { node: FOLDER }, attrs: {} });
  assert.equal(folder.notice, null);
  assert.equal(folder.failure, null);
  assert.equal(s.fetch.calls.length, before, "the kernel has no details for them");
  // the root of an aspect not in GET /v1/aspects: read, and not readable
  const other = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox", n: "" });
  assert.deepEqual([other.context, other.notice], [null, "unreadable"]);
  // a malformed folder: read; aspect.bad_node is no context, no notice, no failure
  const bad = await s.nav.resolve({ p: "tasks/main", a: "tasks:mine", n: "f:garbage" });
  assert.deepEqual([bad.context, bad.notice, bad.failure], [null, null, null]);
  assert.equal(s.fetch.calls.length, before + 2);
  const none = await s.nav.resolve({ p: "tasks/main", a: "mail:inbox" });
  assert.equal(none.context, null, "without n there is no node");
});

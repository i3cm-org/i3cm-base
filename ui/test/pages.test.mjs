import { test } from "node:test";
import assert from "node:assert/strict";
import { readPages, placePages, labelled, readOperatorPages, pageKey, parsePageKey, templateOf } from "../lib/pages.js";
import { ShapeError } from "../lib/failure.js";

// A mock of GET /v1/ui/pages for a tenant administrator who also connects mailboxes.
const ANSWER = [
  { module: "postzugang", name: "connect", level: "work", title: "Postfach verbinden", titleKey: "postzugang-page-connect" },
  { module: "tasks", name: "calendar", level: "work", title: "Kalender" },
  { module: "postzugang", name: "settings", level: "self", title: "Postzugang" },
  { frame: true, name: "devices", level: "self", title: "Geräte" },
  { module: "postzugang", name: "drone", level: "moduleadmin", title: "Drohne" },
  { module: "mail", name: "mailboxes", level: "moduleadmin", title: "Postfächer" },
  { frame: true, module: "mail", name: "profiles", level: "useradmin", title: "Profile von mail" },
  { frame: true, name: "modules", level: "tenantadmin", title: "Module" },
  { frame: true, name: "drones", level: "tenantadmin", title: "Drohnen" },
  { module: "postzugang", name: "tenant", level: "tenantadmin", title: "Postzugang im Mandanten" },
  { module: "postzugang", name: "fleet", level: "operator", title: "Betrieb" },
];

test("the answer: keys, titles; malformed, unknown levels, operator pages and repeats are dropped", () => {
  const pages = readPages([...ANSWER, { module: "x", name: "Bad Name", level: "work" }, { module: "x", name: "p", level: "boss" },
    { name: "orphan", level: "work" }, { frame: true, module: "Bad", name: "profiles", level: "useradmin" }, { module: "tasks", name: "calendar", level: "work", title: "again" }, null, "x"]);
  assert.deepEqual(pages.map((p) => p.key), ["postzugang/connect", "tasks/calendar", "postzugang/settings", "_/devices",
    "postzugang/drone", "mail/mailboxes", "_/profiles/mail", "_/modules", "_/drones", "postzugang/tenant"]);
  assert.equal(pages[0].titleKey, "postzugang-page-connect");
  assert.equal(pages[1].title, "Kalender");
  assert.equal(readPages([{ module: "m", name: "n", level: "work" }])[0].title, "n", "without a title: the name");
  assert.equal(pages.dropped.length, 8, "every dropped entry is named (the operator page of ANSWER included)");
  assert.ok(pages.dropped.some((d) => d.includes("Bad Name")));
  assert.deepEqual(readPages([]).dropped, []);
});

test("an answer that is not a list is an error, not an empty list", () => {
  for (const bad of [{ pages: [] }, {}, null, "x", 3]) assert.throws(() => readPages(bad), (e) => e instanceof ShapeError && e.message === "the answer is not a list of pages", JSON.stringify(bad));
});

test("moduleTitle falls back to the module name; frame pages without module have none; icon only as text", () => {
  const [a, b, c] = readPages([
    { module: "postzugang", moduleTitle: "MS365.Mail", name: "connect", level: "work", icon: "mail.svg" },
    { module: "tasks", name: "calendar", level: "work", moduleTitle: "" },
    { frame: true, name: "devices", level: "self", moduleTitle: "x", icon: 3 },
  ]);
  assert.equal(a.moduleTitle, "MS365.Mail");
  assert.equal(a.icon, "mail.svg");
  assert.equal(b.moduleTitle, "tasks");
  assert.equal(c.moduleTitle, null);
  assert.equal(c.icon, null);
});

test("places: work in the header, self in the person menu, administration grouped by module", () => {
  const { work, self, admin } = placePages(readPages(ANSWER));
  assert.deepEqual(work.map((p) => p.key), ["postzugang/connect", "tasks/calendar"]);
  assert.deepEqual(self.map((p) => p.key), ["_/devices", "postzugang/settings"], "the frame's own settings first");
  assert.deepEqual(admin.map((g) => [g.module, g.pages.map((p) => p.name)]), [
    [null, ["modules", "drones"]],
    ["mail", ["profiles", "mailboxes"]],
    ["postzugang", ["drone", "tenant"]],
  ], "the frame's own pages first; modules by title; per module in level order (useradmin before moduleadmin)");
  assert.equal(admin[0].title, null);
  assert.deepEqual(placePages([]), { work: [], self: [], admin: [] });
});

test("groups under Administration are sorted by moduleTitle, not by first appearance; ties by module name", () => {
  const { admin } = placePages(readPages([
    { frame: true, module: "zeta", moduleTitle: "Zeta", name: "profiles", level: "useradmin" },
    { frame: true, module: "beta", moduleTitle: "Beta", name: "profiles", level: "useradmin" },
    { frame: true, module: "alpha", moduleTitle: "Ärger", name: "module", level: "tenantadmin" },
    { frame: true, module: "aaa", moduleTitle: "Beta", name: "module", level: "tenantadmin" },
    { frame: true, name: "modules", level: "tenantadmin" },
  ]), "de");
  assert.deepEqual(admin.map((g) => g.module), [null, "alpha", "aaa", "beta", "zeta"]);
  assert.deepEqual(admin.map((g) => g.title), [null, "Ärger", "Beta", "Beta", "Zeta"]);
});

test("equal titles in one place get the module's title; other places are not affected", () => {
  const { self, work } = placePages(readPages([
    { module: "a", moduleTitle: "Alpha", name: "main", level: "work", title: "Settings" },
    { frame: true, name: "devices", level: "self", title: "Devices" },
    { module: "a", moduleTitle: "Alpha", name: "prefs", level: "self", title: "Settings" },
    { module: "b", moduleTitle: "Beta", name: "prefs", level: "self", title: "Settings" },
  ]));
  assert.deepEqual(self.map((p) => p.label), ["Devices", "Settings · Alpha", "Settings · Beta"]);
  assert.deepEqual(work.map((p) => p.label), ["Settings"]);
  assert.deepEqual(labelled([{ title: "X", moduleTitle: null }, { title: "X", moduleTitle: null }]).map((p) => p.label), ["X", "X"]);
});

test("operator pages: module pages and the frame's own; malformed left out; not a list is an error", () => {
  assert.deepEqual(readOperatorPages([{ module: "post", name: "fleet", title: "Fleet" }, { frame: true, name: "registry" }, { name: "x" }, { module: "Bad", name: "y" }, null]),
    [{ frame: false, module: "post", name: "fleet", title: "Fleet" }, { frame: true, module: null, name: "registry", title: "registry" }]);
  assert.throws(() => readOperatorPages({}), ShapeError);
});

test("addresses of pages", () => {
  assert.equal(pageKey({ frame: false, module: "mail", name: "mailboxes" }), "mail/mailboxes");
  assert.equal(pageKey({ frame: true, module: null, name: "drones" }), "_/drones");
  assert.equal(pageKey({ frame: true, module: "mail", name: "profiles" }), "_/profiles/mail");
  assert.deepEqual(parsePageKey("mail/mailboxes"), { frame: false, module: "mail", name: "mailboxes" });
  assert.deepEqual(parsePageKey("studio"), { frame: false, module: "studio", name: "main" }, "the address of 0.11");
  assert.deepEqual(parsePageKey("_/admin"), { frame: true, module: null, name: "admin" });
  assert.deepEqual(parsePageKey("_/profiles/mail"), { frame: true, module: "mail", name: "profiles" });
  for (const bad of ["", "a/b/c", "_/", "_/Bad", "A/b", "../x", "_/a/b/c", null]) assert.equal(parsePageKey(bad), null, String(bad));
});

test("the template of a page", () => {
  const ts = [{ page: "studio" }, { page: "postzugang", name: "connect" }, { page: "postzugang", name: "drone" }];
  assert.equal(templateOf(ts, "studio", "main"), ts[0], "a template without data-name is main");
  assert.equal(templateOf(ts, "postzugang", "drone"), ts[2]);
  assert.equal(templateOf(ts, "postzugang", "main"), null);
  assert.equal(templateOf(ts, "mail", "main"), null);
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { readPages, placePages, pageKey, parsePageKey, legacyPages, templateOf } from "../lib/pages.js";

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
  assert.deepEqual(readPages({ pages: [] }), [], "not a list: nothing");
});

test("places: work in the header, self in the person menu, administration grouped by module", () => {
  const { work, self, admin } = placePages(readPages(ANSWER));
  assert.deepEqual(work.map((p) => p.key), ["postzugang/connect", "tasks/calendar"]);
  assert.deepEqual(self.map((p) => p.key), ["_/devices", "postzugang/settings"], "the frame's own settings first");
  assert.deepEqual(admin.map((g) => [g.module, g.pages.map((p) => p.name)]), [
    [null, ["modules", "drones"]],
    ["postzugang", ["drone", "tenant"]],
    ["mail", ["profiles", "mailboxes"]],
  ], "the frame's own pages first; per module in level order (useradmin before moduleadmin)");
  assert.deepEqual(placePages([]), { work: [], self: [], admin: [] });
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

test("a server without the list (0.11): tool page templates, devices, admin pages by the probe", () => {
  const t = [{ page: "studio", title: "Studio" }, { page: "tasks", name: "main", title: "Calendar" }, { page: "x y" }, { page: "postzugang", name: "drone" }];
  assert.deepEqual(legacyPages(t, false).map((p) => [p.key, p.level, p.title]), [
    ["studio/main", "work", "Studio"], ["tasks/main", "work", "Calendar"], ["_/devices", "self", "Devices"]]);
  assert.deepEqual(legacyPages([], true).map((p) => p.key), ["_/devices", "_/modules", "_/drones"]);
});

test("the template of a page", () => {
  const ts = [{ page: "studio" }, { page: "postzugang", name: "connect" }, { page: "postzugang", name: "drone" }];
  assert.equal(templateOf(ts, "studio", "main"), ts[0], "a template without data-name is main");
  assert.equal(templateOf(ts, "postzugang", "drone"), ts[2]);
  assert.equal(templateOf(ts, "postzugang", "main"), null);
  assert.equal(templateOf(ts, "mail", "main"), null);
});

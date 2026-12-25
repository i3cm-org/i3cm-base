// Icons of modules: the check of an address and the CSS value of the mask.
import { test } from "node:test";
import assert from "node:assert/strict";
import { iconPath, iconCss } from "../lib/icons.js";

const BAD = ["/v1/ui/modules/../objects/x", "/v1/ui/modules/wiki/../../objects", "/v1/ui/modules/%2e%2e/objects",
  "/v1/ui/modules/.%2E/x", "/v1/ui/modules//x", "/v1/ui/modules/a\"),url(\"x", "/v1/ui/modules/a%2Fb.svg",
  "/v1/ui/modules/a%5cb.svg", "/v1/ui/modules/", "/v1/ui/modules/wiki/", "https://evil/x.svg", "mail.svg",
  "/v1/ui/modules/a b.svg", "/v1/ui/modules/a'b.svg", "/v1/ui/modules/a(b).svg", "/v1/ui/modules/a\\b.svg", ""];
const GOOD = ["/v1/ui/modules/demo/icons/mail.svg", "/v1/ui/modules/wiki/icons/page.v2.svg", "/v1/ui/modules/wiki/icons/..page.svg",
  "/v1/ui/modules/wiki/icons/a%2eb.svg", "/v1/ui/modules/wiki/icons/a%20b.svg", "/v1/ui/modules/wiki/.../x.svg"];

test("iconPath takes only icons of modules, without dot segments or encoded slashes", () => {
  for (const p of BAD) assert.equal(iconPath(p), false, p);
  for (const p of GOOD) assert.equal(iconPath(p), true, p);
  for (const p of [null, undefined, 3, {}, ["/v1/ui/modules/a/b.svg"]]) assert.equal(iconPath(p), false, String(p));
  for (const p of ["/v1/ui/modules/a/b.svg\n", "/v1/ui/modules/a/b.svg ", "/v1/ui/modules/a/b.svg\")"]) assert.equal(iconPath(p), false, JSON.stringify(p));
});

test("iconCss is a quoted url with the base, null for an address that fails the check", () => {
  assert.equal(iconCss("", "/v1/ui/modules/demo/icons/mail.svg"), 'url("/v1/ui/modules/demo/icons/mail.svg")');
  assert.equal(iconCss("https://api.example", "/v1/ui/modules/demo/icons/mail.svg"), 'url("https://api.example/v1/ui/modules/demo/icons/mail.svg")');
  assert.equal(iconCss(undefined, "/v1/ui/modules/demo/icons/mail.svg"), 'url("/v1/ui/modules/demo/icons/mail.svg")');
  for (const p of BAD) assert.equal(iconCss("", p), null, p);
  assert.equal(iconCss("", null), null);
});

test("iconCss percent-encodes what could leave the url in the base", () => {
  const css = iconCss('/x") ,url("y\'(\\ z', "/v1/ui/modules/a/b.svg");
  assert.equal(css, 'url("/x%22%29%20,url%28%22y%27%28%5C%20z/v1/ui/modules/a/b.svg")');
  assert.equal(css.slice(5, -2).match(/["'()\\\s]/), null);
});

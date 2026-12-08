// The operator page runs under the same policy as the frame (script-src 'self' plus the import map's
// hash): no inline script at all, and it loads no module code, so only its own code sees the secret.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const html = fs.readFileSync(new URL("../operator.html", import.meta.url), "utf8");
const js = fs.readFileSync(new URL("../operator.js", import.meta.url), "utf8");

test("operator.html has no inline script and loads only operator.js", () => {
  const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)];
  assert.equal(scripts.length, 1);
  assert.match(scripts[0][1], /type="module" src="\.\/operator\.js"/);
  assert.equal(scripts[0][2].trim(), "");
  assert.ok(!/\son\w+=/i.test(html), "no event attributes");
});

test("operator.js imports no module code and no templates", () => {
  const imports = [...js.matchAll(/^import\s.*?["']([^"']+)["']/gm)].map((m) => m[1]);
  for (const i of imports) assert.match(i, /^\.\/(vendor|components|lib)\//, i);
  assert.ok(!/modules\//.test(js), "nothing under modules/");
  assert.ok(!/import\(/.test(js), "no dynamic import");
  assert.ok(!imports.includes("./lib/i3cm-ui.js"), "not the module library (it brings the Markdown renderer)");
});

test("the operator page refuses frames and openers, and the server forbids framing it", () => {
  assert.match(js, /window\.top !== window \|\| window\.opener/);
  const conf = fs.readFileSync(new URL("../../deploy/ui/nginx.conf", import.meta.url), "utf8");
  const loc = /location = \/operator\.html \{[^}]*Content-Security-Policy "([^"]+)"/.exec(conf);
  assert.ok(loc, "a location for operator.html with its own policy");
  assert.match(loc[1], /frame-ancestors 'none'/);
  assert.match(loc[1], /script-src 'self'/);
  assert.ok(!html.includes("<base-module-console"), "mounted by operator.js after its configuration is read");
});

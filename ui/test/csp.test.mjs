// The page runs under script-src 'self' plus the hash of its one inline script, the import map.
// Hash, nginx.conf and index.html must agree, and the page must have no other inline script.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import crypto from "node:crypto";

const html = fs.readFileSync(new URL("../index.html", import.meta.url), "utf8");
const conf = fs.readFileSync(new URL("../../deploy/ui/nginx.conf", import.meta.url), "utf8");

test("the import map is the only inline script and nginx allows exactly its hash", () => {
  const inline = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)].filter(([, attrs]) => !/\bsrc=/.test(attrs));
  assert.equal(inline.length, 1, "one inline script");
  assert.match(inline[0][1], /type="importmap"/);
  const hash = crypto.createHash("sha256").update(inline[0][2]).digest("base64");
  const policies = [...conf.matchAll(/Content-Security-Policy "([^"]+)"/g)].map((m) => m[1]);
  assert.ok(policies.length >= 2, "server and page location");
  for (const p of policies) {
    assert.match(p, /script-src 'self' 'sha256-[^']+'/);
    assert.ok(p.includes(`'sha256-${hash}'`), `policy names the hash of the import map (${hash})`);
    // where code in the page may send data: only back to the same origin
    // the PDF preview shows a blob: URL in an iframe, which default-src 'self' alone would block
    for (const d of ["default-src 'self'", "connect-src 'self'", "frame-src 'self' blob:", "form-action 'self'"]) assert.ok(p.includes(d), `policy has ${d}`);
    // the online office: its origin may be framed and receive the session form (both, or the
    // office page stays empty: a frame without form-action blocks the POST)
    for (const d of ["frame-src 'self' blob: ${I3CM_OFFICE_ORIGIN}", "form-action 'self' ${I3CM_OFFICE_ORIGIN}"]) assert.ok(p.includes(d), `policy has ${d}`);
  }
  assert.equal(JSON.parse(inline[0][2]).imports["@i3cm/ui"], "./lib/i3cm-ui.js");
});

test("the template becomes a valid policy with and without an office", () => {
  const fill = (o) => conf.replaceAll("${I3CM_OFFICE_ORIGIN}", o);
  for (const o of ["", "https://office.example.com"]) {
    const p = [...fill(o).matchAll(/Content-Security-Policy "([^"]+)"/g)].map((m) => m[1]);
    for (const x of p) {
      assert.ok(!x.includes("${"), "no placeholder left");
      if (o) for (const d of ["frame-src", "form-action"]) assert.match(x, new RegExp(`${d} [^;]*${o.replaceAll(".", "\\.")}`));
    }
  }
  // nginx's own variables are not touched by the template (only I3CM_ names are replaced)
  assert.ok(conf.includes("$remote_addr") && conf.includes("$host"));
});

test("no inline event handlers in the frame", () => {
  assert.doesNotMatch(html, /\son[a-z]+\s*=\s*["']/i);
});

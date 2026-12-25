// The page runs under script-src 'self' plus the hash of its one inline script, the import map.
// Hash, nginx.conf and index.html must agree, and the page must have no other inline script.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import crypto from "node:crypto";
import { spawnSync } from "node:child_process";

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
    // office page stays empty: a frame without form-action blocks the POST); frame-src takes the
    // joined list of 04-i3cm-frame.envsh, which holds the office origin
    for (const d of ["frame-src 'self' blob: ${I3CM_FRAME_SOURCES};", "form-action 'self' ${I3CM_OFFICE_ORIGIN};"]) assert.ok(p.includes(d), `policy has ${d}`);
  }
  assert.equal(JSON.parse(inline[0][2]).imports["@i3cm/ui"], "./lib/i3cm-ui.js");
});

test("the template becomes a valid policy with and without an office", () => {
  const fill = (o, f) => conf.replaceAll("${I3CM_OFFICE_ORIGIN}", o).replaceAll("${I3CM_FRAME_SOURCES}", f);
  const esc = (o) => o.replaceAll(".", "\\.");
  for (const [o, f] of [["", ""], ["https://office.example.com", "https://office.example.com https://apps.example.org"]]) {
    const p = [...fill(o, f).matchAll(/Content-Security-Policy "([^"]+)"/g)].map((m) => m[1]);
    for (const x of p) {
      assert.ok(!x.includes("${"), "no placeholder left");
      if (o) for (const d of ["frame-src", "form-action"]) assert.match(x, new RegExp(`${d} [^;]*${esc(o)}`));
      if (f) assert.match(x, /frame-src [^;]*https:\/\/apps\.example\.org/);
      assert.doesNotMatch(x, /form-action [^;]*apps\.example\.org/, "frame origins do not receive forms");
    }
  }
  // nginx's own variables are not touched by the template (only I3CM_ names are replaced)
  assert.ok(conf.includes("$remote_addr") && conf.includes("$host"));
});

// 04-i3cm-frame.envsh as the entrypoint sources it (in a shell with set -e): it exports the joined
// list or stops with a message naming the variable
const envsh = new URL("../../deploy/ui/04-i3cm-frame.envsh", import.meta.url).pathname;
const source = (env) =>
  spawnSync("sh", ["-ec", '. "$0"; printf "%s|%s%s%s%s" "$I3CM_FRAME_SOURCES" "$(command -v i3cm_frame_check || true)" "${i3cm_frame_sources-}" "${i3cm_frame_origin-}" "${i3cm_frame_noglob-}${i3cm_frame_name-}${i3cm_frame_host-}${i3cm_frame_hint-}"', envsh], {
    env: { PATH: process.env.PATH, ...env },
    encoding: "utf8",
  });

test("the frame list joins the office origin and the frame origins", () => {
  for (const [env, want] of [
    [{}, ""],
    [{ I3CM_OFFICE_ORIGIN: "", I3CM_FRAME_ORIGINS: "" }, ""],
    [{ I3CM_OFFICE_ORIGIN: "https://office.example.com/" }, "https://office.example.com/"],
    [{ I3CM_FRAME_ORIGINS: "http://[2001:db8::1]:9980 https://a.example.org:* http://localhost:8080" }, "http://[2001:db8::1]:9980 https://a.example.org:* http://localhost:8080"],
    [{ I3CM_OFFICE_ORIGIN: "https://office.example.com" }, "https://office.example.com"],
    [{ I3CM_FRAME_ORIGINS: " https://a.example.org\thttp://b.example.org:8080\n" }, "https://a.example.org http://b.example.org:8080"],
    [{ I3CM_FRAME_ORIGINS: "https://*.example.org" }, "https://*.example.org"],
    [
      { I3CM_OFFICE_ORIGIN: "https://office.example.com", I3CM_FRAME_ORIGINS: "https://a.example.org https://office.example.com https://a.example.org" },
      "https://office.example.com https://a.example.org",
    ],
  ]) {
    const r = source(env);
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stdout, `${want}|`, JSON.stringify(env));
  }
});

test("a wrong origin stops the start with a message naming its variable", () => {
  for (const [env, name] of [
    [{ I3CM_OFFICE_ORIGIN: "office.example.com" }, "I3CM_OFFICE_ORIGIN"],
    [{ I3CM_OFFICE_ORIGIN: "https://a.example.org https://b.example.org" }, "I3CM_OFFICE_ORIGIN"],
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org ftp://b.example.org" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org;script-src" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "'self'" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: 'https://a.example.org"' }, "I3CM_FRAME_ORIGINS"],
    // nginx expands $name and unescapes \n in the header value: neither may pass
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org$http_x_foo" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://$host" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org\\r\\nX-Evil:1" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_OFFICE_ORIGIN: "https://office.example.com\\" }, "I3CM_OFFICE_ORIGIN"],
    // more than an origin: every host, a path, a query
    [{ I3CM_FRAME_ORIGINS: "https://*" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://a.*.example.org" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org/path" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_OFFICE_ORIGIN: "https://office.example.com/?x" }, "I3CM_OFFICE_ORIGIN"],
    [{ I3CM_FRAME_ORIGINS: "https://a.example.org:123456" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://*.[::1]" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "https://user@a.example.org" }, "I3CM_FRAME_ORIGINS"],
    [{ I3CM_FRAME_ORIGINS: "http://my_office:9980" }, "I3CM_FRAME_ORIGINS"],
    // the office origin receives the session form: no wildcard
    [{ I3CM_OFFICE_ORIGIN: "https://*.example.com" }, "I3CM_OFFICE_ORIGIN"],
    [{ I3CM_OFFICE_ORIGIN: "https://office.example.com:*" }, "I3CM_OFFICE_ORIGIN"],
  ]) {
    const r = source(env);
    assert.notEqual(r.status, 0, JSON.stringify(env));
    assert.match(r.stderr, new RegExp(`^i3cm-ui: ${name}`), r.stderr);
  }
});

test("no inline event handlers in the frame", () => {
  assert.doesNotMatch(html, /\son[a-z]+\s*=\s*["']/i);
});

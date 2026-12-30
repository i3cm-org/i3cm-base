// The address a tool sends a person to for a personal tool token goes on to the frame's fragment,
// with its query unchanged (nginx passes $args as received, still percent-encoded).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const conf = fs.readFileSync(new URL("../../deploy/ui/nginx.conf", import.meta.url), "utf8");

test("/_/tokens/new redirects to the frame's #tokens/new with its query", () => {
  const loc = /^\s*location = \/_\/tokens\/new \{([^}]*)\}/m.exec(conf);
  assert.ok(loc, "an exact location for /_/tokens/new");
  assert.match(loc[1], /^\s*return 302 \/#tokens\/new\?\$args;\s*$/);
});

test("redirects stay relative, so they work behind a published port or a TLS proxy", () => {
  const server = /server \{([\s\S]*?)\n    location /.exec(conf);
  assert.ok(server, "the server block");
  assert.match(server[1], /^\s*absolute_redirect off;\s*$/m);
});

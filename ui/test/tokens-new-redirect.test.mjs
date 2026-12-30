// The address a tool sends a person to for a personal tool token goes on to the frame's fragment as
// #token=new&<query>, like #invite=…, with its query unchanged (nginx passes $args as received, still percent-encoded).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const conf = fs.readFileSync(new URL("../../deploy/ui/nginx.conf", import.meta.url), "utf8");

test("/_/tokens/new redirects to the frame's #token=new with its query", () => {
  const loc = /location = \/_\/tokens\/new \{([^}]*)\}/.exec(conf);
  assert.ok(loc, "an exact location for /_/tokens/new");
  assert.match(loc[1], /^\s*return 302 \/#token=new&\$args;\s*$/);
});

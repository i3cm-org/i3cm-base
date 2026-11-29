// The frame script parses as a module (a duplicate declaration stops the whole page).
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("frame.js is a valid module", () => {
  const f = join(mkdtempSync(join(tmpdir(), "frame-")), "frame.mjs");
  copyFileSync(new URL("../frame.js", import.meta.url), f);
  assert.doesNotThrow(() => execFileSync(process.execPath, ["--check", f], { stdio: "pipe" }));
});

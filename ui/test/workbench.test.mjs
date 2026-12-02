import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom } from "../lib/testing.js";

installDom();
const { BaseSourceWorkbench } = await import("../components/source-workbench.js");

const ids = (from, n) => Array.from({ length: n }, (_, i) => ({ id: `o${String(from + i).padStart(4, "0")}`, displayName: `n${from + i}` }));

test("lists are read page by page: by key for objects, by offset for reference ends", async () => {
  const objects = ids(0, 1100);
  const wb = new BaseSourceWorkbench();
  wb._api = fakeApi({
    "GET /v1/types/studio%3AModuleSource/objects?limit=500": { body: objects.slice(0, 500) },
    "GET /v1/types/studio%3AModuleSource/objects?limit=500&after=o0499": { body: objects.slice(500, 1000) },
    "GET /v1/types/studio%3AModuleSource/objects?limit=500&after=o0999": { body: objects.slice(1000) },
    // the server leaves out ends the caller cannot read: a short page is not the last one
    "GET /v1/objects/m/ends/files?limit=500": { body: objects.slice(0, 499) },
    "GET /v1/objects/m/ends/files?limit=500&offset=500": { body: objects.slice(500, 520) },
    "GET /v1/objects/m/ends/files?limit=500&offset=1000": { body: [] },
  });
  const all = await wb.all("/v1/types/studio%3AModuleSource/objects", (page) => `after=${page[page.length - 1].id}`);
  assert.equal(all.length, 1100);
  assert.equal(all[1099].id, "o1099");
  const ends = await wb.all("/v1/objects/m/ends/files", (_, pages) => `offset=${pages * 500}`, { byOffset: true });
  assert.equal(ends.length, 519);
  assert.equal(wb._api.calls.length, 6);
});

test("paging stops when a server ignores the cursor, and keeps each id once", async () => {
  const wb = new BaseSourceWorkbench();
  const same = ids(0, 500);
  wb._api = fakeApi({ "GET /v1/x?limit=500": { body: same }, "GET /v1/x?limit=500&offset=500": { body: same } });
  const got = await wb.all("/v1/x", (_, pages) => `offset=${pages * 500}`, { byOffset: true });
  assert.equal(got.length, 500);
  assert.equal(wb._api.calls.length, 2);
  let n = 0;
  wb._api = async () => ({ json: async () => [{ id: `n${n++}` }] });
  await assert.rejects(wb.all("/v1/y", (_, pages) => `offset=${pages}`, { size: 1, byOffset: true }), /more than 500 pages/);
});

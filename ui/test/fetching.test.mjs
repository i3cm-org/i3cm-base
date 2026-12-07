// Shared building blocks of @i3cm/ui for module code: page addresses, paged lists, batch reads.
import { test } from "node:test";
import assert from "node:assert/strict";
import { installDom, fakeApi } from "../lib/testing.js";

installDom();
const ui = await import("../lib/i3cm-ui.js");
const { pageHref, fetchAll, loadBatches, renderMarkdown, splitFrontMatter } = ui;

test("@i3cm/ui exports the Markdown helpers and the loading helpers", () => {
  for (const f of [renderMarkdown, splitFrontMatter, fetchAll, loadBatches, pageHref]) assert.equal(typeof f, "function");
  assert.deepEqual(splitFrontMatter("---\na: 1\n---\n# H"), { front: "a: 1", body: "# H" });
});

test("pageHref: the main page by default, parameters encoded and only where given", () => {
  assert.equal(pageHref("wiki"), "#p=wiki/main");
  assert.equal(pageHref("mail", "mailboxes"), "#p=mail/mailboxes");
  const id = "0e5a3c1b-2d4f-4a6b-8c9d-1e2f3a4b5c6d";
  assert.equal(pageHref("wiki", "main", { a: "_id", n: "o:" + id }), `#p=wiki/main&a=_id&n=o%3A${id}`);
  assert.equal(pageHref("x", "y", { v: 7 }), "#p=x/y&v=7");
  assert.equal(pageHref("x", "y", { n: "a b&c=d/é#" }), "#p=x/y&n=a%20b%26c%3Dd%2F%C3%A9%23");
  assert.equal(pageHref("x", "y", { a: undefined, n: null }), "#p=x/y");
  assert.equal(pageHref("x", undefined, { a: "q" }), "#p=x/main&a=q");
});

test("pageHref: module and page names are lowercase letters, digits and -; the rest is refused", () => {
  for (const [m, n] of [["wiki", "a-b"], ["1x", "page2"], ["my-mod", "0"]]) assert.equal(pageHref(m, n), `#p=${m}/${n}`);
  for (const [m, n] of [["Wiki", "main"], ["wiki", "Main"], ["my_mod", "main"], ["wiki", "a_b"], ["-x", "main"], ["wiki", "-a"], ["", "main"], ["wiki", ""], ["wi/ki", "main"], ["wiki", "a/b"], ["wi ki", "main"], ["wiki", "a&b"], ["wiki", "a=b"], ["wiki", "é"], ["wiki", "a#b"], [null, "main"], ["wiki", 3], ["_", "drones"]])
    assert.throws(() => pageHref(m, n), TypeError, `${m}/${n}`);
});

const rows = (from, n) => Array.from({ length: n }, (_, i) => ({ id: `r${from + i}` }));

test("fetchAll pages with offset and limit until a short page", async () => {
  const api = fakeApi({
    "GET /v1/list?offset=0&limit=3": { body: rows(0, 3) },
    "GET /v1/list?offset=3&limit=3": { body: rows(3, 2) },
  });
  const { items, truncated } = await fetchAll(api, "/v1/list", { pageSize: 3 });
  assert.deepEqual(items.map((r) => r.id), ["r0", "r1", "r2", "r3", "r4"]);
  assert.equal(truncated, false);
  assert.equal(api.calls.length, 2);
});

test("fetchAll appends to a query the path already has; an empty first page is the end", async () => {
  const api = fakeApi({ "GET /v1/types/t%3AT/objects?attr=due&from=x&offset=0&limit=1000": { body: [] } });
  const r = await fetchAll(api, "/v1/types/t%3AT/objects?attr=due&from=x");
  assert.deepEqual(r, { items: [], truncated: false });
  assert.deepEqual(api.calls.map((c) => c.path), ["/v1/types/t%3AT/objects?attr=due&from=x&offset=0&limit=1000"]);
});

test("fetchAll stops after maxPages full pages and says the list is truncated", async () => {
  const full = fakeApi(Object.fromEntries([0, 2, 4].map((o) => [`GET /v1/l?offset=${o}&limit=2`, { body: rows(o, 2) }])));
  const r = await fetchAll(full, "/v1/l", { pageSize: 2, maxPages: 2 });
  assert.equal(r.items.length, 4);
  assert.equal(r.truncated, true);
  assert.equal(full.calls.length, 2);
  // exactly maxPages pages, the last one short: complete
  const short = fakeApi({ "GET /v1/l?offset=0&limit=2": { body: rows(0, 2) }, "GET /v1/l?offset=2&limit=2": { body: rows(2, 1) } });
  assert.equal((await fetchAll(short, "/v1/l", { pageSize: 2, maxPages: 2 })).truncated, false);
});

test("fetchAll follows I3cm-Next past short pages; its absence is the end", async () => {
  const api = fakeApi({
    "GET /v1/e?offset=0&limit=3": { body: rows(0, 1), headers: { "I3cm-Next": "3" } },
    "GET /v1/e?offset=3&limit=3": { body: rows(3, 3), headers: { "I3cm-Next": "6" } },
    "GET /v1/e?offset=6&limit=3": { body: rows(6, 3) },
  });
  const r = await fetchAll(api, "/v1/e", { pageSize: 3 });
  assert.deepEqual(r.items.map((x) => x.id), ["r0", "r3", "r4", "r5", "r6", "r7", "r8"]);
  assert.equal(r.truncated, false, "a full last page without I3cm-Next ends a list the server pages");
  // stopped by maxPages while the server names a next page
  const cut = await fetchAll(api, "/v1/e", { pageSize: 3, maxPages: 1 });
  assert.deepEqual(cut, { items: rows(0, 1), truncated: true });
});

test("fetchAll passes errors on and refuses what is not a list", async () => {
  const api = fakeApi({ "GET /v1/l?offset=0&limit=2": { body: rows(0, 2) }, "GET /v1/l?offset=2&limit=2": { status: 403, body: { error_id: "rights.denied", description: "no" } } });
  await assert.rejects(fetchAll(api, "/v1/l", { pageSize: 2 }), (e) => e.status === 403 && e.error_id === "rights.denied");
  await assert.rejects(fetchAll(fakeApi({ "GET /v1/o?offset=0&limit=2": { body: { not: "a list" } } }), "/v1/o", { pageSize: 2 }), TypeError);
  await assert.rejects(fetchAll(api, "/v1/l", { pageSize: 0 }), TypeError);
});

test("fetchAll: pageSize from 1 to 1000 only; no lists paged by key", async () => {
  const api = fakeApi({});
  for (const pageSize of [0, 1001, 1.5, "10"]) await assert.rejects(fetchAll(api, "/v1/l", { pageSize }), TypeError, String(pageSize));
  for (const path of ["/v1/types/t%3AT/objects?after=abc", "/v1/types/t%3AT/objects?attr=due&after=x", "/v1/types/t%3AT/objects?where=active%20%3D%20true", "/v1/objects/o1/versions?newest=true&after=21"])
    await assert.rejects(fetchAll(api, path), TypeError, path);
  assert.equal(api.calls.length, 0, "refused before any request");
  const max = fakeApi({ "GET /v1/l?offset=0&limit=1000": { body: rows(0, 3) } });
  assert.equal((await fetchAll(max, "/v1/l", { pageSize: 1000 })).items.length, 3);
});

test("loadBatches reads ids in batches of size, in order, and leaves out the missing", async () => {
  const api = fakeApi({ "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.filter((i) => i !== "b").map((id) => ({ id })), missing: body.ids.filter((i) => i === "b") } }) });
  const out = await loadBatches(api, ["a", "b", "c", "d", "e"], { size: 2 });
  assert.deepEqual(out.map((o) => o.id), ["a", "c", "d", "e"]);
  assert.deepEqual(api.calls.map((c) => c.body.ids), [["a", "b"], ["c", "d"], ["e"]]);
  assert.ok(api.calls.every((c) => c.method === "POST" && c.headers["Content-Type"] === "application/json"));
});

test("loadBatches: no ids, no request; 200 per batch by default; errors pass on", async () => {
  const api = fakeApi({ "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.map((id) => ({ id })), missing: [] } }) });
  assert.deepEqual(await loadBatches(api, []), []);
  assert.equal(api.calls.length, 0);
  const ids = Array.from({ length: 401 }, (_, i) => `i${i}`);
  const out = await loadBatches(api, ids);
  assert.deepEqual(out.map((o) => o.id), ids);
  assert.deepEqual(api.calls.map((c) => c.body.ids.length), [200, 200, 1]);
  await assert.rejects(loadBatches(fakeApi({}), ["x"]), (e) => e.status === 404);
});

test("loadBatches: size from 1 to 200 only; an id given twice is read once, at its first place", async () => {
  const api = fakeApi({ "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.map((id) => ({ id })), missing: [] } }) });
  for (const size of [0, 201, 2.5]) await assert.rejects(loadBatches(api, ["a"], { size }), TypeError, String(size));
  assert.equal(api.calls.length, 0);
  const out = await loadBatches(api, ["a", "b", "a", "c", "b", "d"], { size: 2 });
  assert.deepEqual(out.map((o) => o.id), ["a", "b", "c", "d"]);
  assert.deepEqual(api.calls.map((c) => c.body.ids), [["a", "b"], ["c", "d"]]);
});

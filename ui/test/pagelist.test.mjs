import { test } from "node:test";
import assert from "node:assert/strict";
import { pageListLoader, FRESH_MS } from "../lib/pagelist.js";
import { describeFailure, NetworkError, ShapeError } from "../lib/failure.js";
import { ApiError } from "../lib/api-error.js";
import { updatedModules } from "../lib/modules.js";

const LIST = [{ module: "m", name: "main", level: "work", title: "Main" }];
/** A fetch answering from a queue of {status, body, etag} (or "network"); calls are recorded. */
function fakeFetch(queue) {
  const f = async (url, init) => {
    f.calls.push({ url, init });
    const r = queue.shift();
    if (r === "network") throw new TypeError("Failed to fetch");
    if (r.wait) await r.wait;
    return { status: r.status ?? 200, ok: (r.status ?? 200) < 300, headers: new Map(r.etag ? [["ETag", r.etag]] : []),
      json: async () => (typeof r.body === "string" ? JSON.parse(r.body) : r.body) };
  };
  f.calls = [];
  return f;
}

test("200 stores list and ETag; the next check sends If-None-Match, without browser cache; 304 is unchanged", async () => {
  let t = 0;
  const fetch = fakeFetch([{ body: LIST, etag: '"v1"' }, { status: 304 }]);
  const l = pageListLoader({ fetch, url: "/v1/ui/pages", headers: () => ({ "Accept-Language": "de" }), now: () => t });
  const a = await l.check();
  assert.equal(a.changed, true);
  assert.deepEqual(a.pages.map((p) => p.key), ["m/main"]);
  assert.equal(fetch.calls[0].init.cache, "no-store");
  assert.equal(fetch.calls[0].init.headers["If-None-Match"], undefined, "the first request carries no ETag");
  assert.equal(fetch.calls[0].init.headers["Accept-Language"], "de");
  t = 5000;
  const b = await l.check();
  assert.equal(b.changed, false);
  assert.equal(b.pages, a.pages);
  assert.equal(fetch.calls[1].init.headers["If-None-Match"], '"v1"');
});

test("fresh for 10 seconds after a 200 or 304; never before the first answer", async () => {
  let t = 0;
  const l = pageListLoader({ fetch: fakeFetch([{ body: LIST, etag: "e" }, { status: 304 }]), url: "u", now: () => t });
  assert.equal(l.fresh(), false);
  await l.check();
  t = FRESH_MS - 1; assert.equal(l.fresh(), true);
  t = FRESH_MS; assert.equal(l.fresh(), false);
  await l.check();
  assert.equal(l.fresh(), true, "a 304 confirms the list");
});

test("one re-check at a time: a check while one runs joins it", async () => {
  let release;
  const fetch = fakeFetch([{ body: LIST, wait: new Promise((r) => (release = r)) }, { body: LIST }]);
  const l = pageListLoader({ fetch, url: "u" });
  const a = l.check(), b = l.check();
  assert.equal(a, b);
  release();
  await a;
  assert.equal(fetch.calls.length, 1);
  await l.check();
  assert.equal(fetch.calls.length, 2, "after it ended, a new check asks again");
});

test("failures keep list and ETag and are told apart; 401 is auth.not_signed_in", async () => {
  const fetch = fakeFetch([{ body: LIST, etag: "e1" }, { status: 500, body: { error_id: "server.error", description: "boom" } }, "network", { body: {} }, { body: "{" }, { status: 404, body: undefined }, { status: 401 }]);
  const l = pageListLoader({ fetch, url: "u" });
  const first = await l.check();
  const fails = [];
  for (let i = 0; i < 6; i++) await l.check().catch((e) => fails.push(e));
  assert.equal(fails.length, 6);
  assert.equal(l.pages, first.pages, "the list stays");
  assert.equal(l.etag, "e1");
  assert.deepEqual(fails.map((e) => describeFailure(e)), ["server.error: boom", "network failure", "the answer is not a list of pages", "the answer is not a list of pages", "HTTP 404, no error body", "auth.not_signed_in: not signed in"]);
  assert.ok(fails[1] instanceof NetworkError && fails[2] instanceof ShapeError);
  assert.equal(fails[5].status, 401);
  assert.equal(fetch.calls.at(-1).init.headers["If-None-Match"], "e1", "the next trigger asks again with the ETag");
});

test("reset forgets list, ETag and age; a request of the old session is discarded", async () => {
  let release;
  const fetch = fakeFetch([{ body: LIST, etag: "e1" }, { body: LIST, etag: "e2", wait: new Promise((r) => (release = r)) }, { body: [], etag: "e3" }]);
  const l = pageListLoader({ fetch, url: "u" });
  await l.check();
  const old = l.check();
  l.reset();
  assert.equal(l.pages, null); assert.equal(l.etag, null); assert.equal(l.fresh(), false);
  const fresh = l.check();
  assert.notEqual(fresh, old);
  assert.equal(fetch.calls[2].init.headers["If-None-Match"], undefined, "the next person's first request carries no ETag");
  release();
  assert.deepEqual(await old, { discarded: true });
  assert.deepEqual((await fresh).pages, []);
  assert.equal(l.etag, "e3");
});

test("failure texts: error body, no body, network, shape, not JSON, hint", () => {
  const t = (s) => ({ "HTTP {status}, no error body": "HTTP {status}, ohne Fehlerbeschreibung" })[s] ?? s;
  assert.equal(describeFailure(new ApiError(404, {}), t), "HTTP 404, ohne Fehlerbeschreibung");
  assert.equal(describeFailure(new ApiError(403, { error_id: "rights.denied", description: "no", hint: "ask" })), "rights.denied: no — ask");
  assert.equal(describeFailure(new NetworkError(new TypeError("x"))), "network failure");
  assert.ok(new NetworkError() instanceof TypeError, "code that expects fetch's TypeError still sees one");
  assert.equal(describeFailure(new ShapeError("the answer is not a list of pages")), "the answer is not a list of pages");
  assert.equal(describeFailure(new SyntaxError("Unexpected token")), "the answer is not JSON");
});

test("a changed version of a loaded module asks for a reload", () => {
  const before = new Map([["a", "1.0.0"], ["b", "1.0.0"], ["c", null]]);
  const mods = [{ name: "a", version: "1.1.0" }, { name: "b", version: "1.0.0" }, { name: "c", version: "2.0.0" }, { name: "d", version: "1.0.0" }];
  assert.deepEqual(updatedModules(before, mods, new Set(["a", "b", "c"])), ["a"]);
  assert.deepEqual(updatedModules(before, mods, new Set()), [], "a module not loaded yet is simply loaded");
});

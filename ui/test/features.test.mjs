// The one reader of the server's features (lib/features.js): its contract for every caller.
import { test } from "node:test";
import assert from "node:assert/strict";
import { serverFeatures, hasFeature, featuresOf, forgetFeatures, FEATURES_TIMEOUT } from "../lib/features.js";
import { featuresOf as modulesFeaturesOf } from "../lib/modules.js";
import { ApiError } from "../lib/api-error.js";

/** A fetch-like api (as the operator page has): answers with a Response-like object, ok or not. */
function fetchLike(answer) {
  const f = async (path, init = {}) => {
    f.calls.push({ path, init });
    const r = typeof answer === "function" ? await answer() : answer;
    return { ok: (r.status ?? 200) < 400, status: r.status ?? 200, json: async () => r.body };
  };
  f.calls = [];
  return f;
}

test("featuresOf: strings only, none without a list; lib/modules.js names the same function", () => {
  assert.deepEqual(featuresOf({ features: ["seats", 3, "folders"] }), ["seats", "folders"]);
  assert.deepEqual(featuresOf({ version: "0.12" }), []);
  assert.deepEqual(featuresOf(null), []);
  assert.equal(modulesFeaturesOf, featuresOf);
});

test("serverFeatures: one read, without retry and with a timeout; callers at once share it", async () => {
  let release;
  const gate = new Promise((r) => { release = r; });
  const api = fetchLike(() => gate.then(() => ({ body: { features: ["seats"] } })));
  const both = Promise.all([serverFeatures(api), serverFeatures(api), hasFeature(api, "seats")]);
  release();
  const [a, b, seats] = await both;
  assert.equal(a, b);
  assert.deepEqual([...a], ["seats"]);
  assert.equal(seats, true);
  assert.equal(api.calls.length, 1);
  assert.equal(api.calls[0].path, "/v1/version");
  assert.equal(api.calls[0].init.retry, false);
  assert.equal(api.calls[0].init.headers, undefined, "nothing but the read itself");
  if (globalThis.AbortSignal?.timeout) assert.ok(api.calls[0].init.signal instanceof AbortSignal);
  assert.equal(FEATURES_TIMEOUT, 10000);
});

test("serverFeatures: a fetch-like answer that is not ok rejects as an ApiError and is not kept", async () => {
  let fail = true;
  const api = fetchLike(() => (fail ? { status: 503, body: { error_id: "tenant.syncing" } } : { body: { features: ["room-kinds"] } }));
  await assert.rejects(serverFeatures(api), (e) => e instanceof ApiError && e.status === 503 && e.error_id === "tenant.syncing");
  assert.equal(await hasFeature(api, "room-kinds"), false, "a failed read is false for hasFeature");
  fail = false;
  assert.equal(await hasFeature(api, "room-kinds"), true, "read again after the failure");
  assert.equal(await hasFeature(api, "room-kinds"), true);
  assert.equal(api.calls.length, 3, "the good answer is kept");
});

test("serverFeatures: the read is cut off by AbortSignal.timeout(10000); the abort rejects and is read again", async (t) => {
  const had = AbortSignal.timeout, asked = [];
  let ctl;
  AbortSignal.timeout = (ms) => { asked.push(ms); ctl = new AbortController(); return ctl.signal; };
  t.after(() => { AbortSignal.timeout = had; });
  let n = 0;
  // like fetch: a request whose signal aborts rejects with the signal's reason
  const api = (path, init) => {
    n++;
    if (n === 1) return new Promise((_, reject) => init.signal.addEventListener("abort", () => reject(init.signal.reason)));
    if (n === 2) return Promise.resolve({ ok: true, json: async () => { throw new SyntaxError("<html>"); } });
    return Promise.resolve({ ok: true, json: async () => ({ features: ["folders"] }) });
  };
  const hanging = serverFeatures(api);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(asked, [10000]);
  const timeout = new Error("timed out"); timeout.name = "TimeoutError";
  ctl.abort(timeout);
  await assert.rejects(hanging, (e) => e.name === "TimeoutError");
  await assert.rejects(serverFeatures(api), SyntaxError);
  assert.deepEqual([...await serverFeatures(api)], ["folders"]);
  assert.deepEqual([...await serverFeatures(api)], ["folders"]);
  assert.equal(n, 3);
  assert.deepEqual(asked, [10000, 10000, 10000], "each read its own 10 seconds");
});

test("forgetFeatures: the kept answer is dropped, the next caller reads anew", async () => {
  let features = ["folders"];
  const api = fetchLike(() => ({ body: { features } }));
  assert.equal(await hasFeature(api, "seats"), false);
  assert.equal(await hasFeature(api, "seats"), false);
  assert.equal(api.calls.length, 1);
  features = ["folders", "seats"];
  forgetFeatures(api);
  assert.equal(await hasFeature(api, "seats"), true, "a new session after an update of the server");
  assert.equal(api.calls.length, 2);
  forgetFeatures(null);
});

test("serverFeatures: without an api function nothing is asked", async () => {
  assert.deepEqual([...await serverFeatures(undefined)], []);
  assert.equal(await hasFeature(null, "seats"), false);
});

// The one reader of the server's features (lib/features.js): its contract for every caller.
import { test } from "node:test";
import assert from "node:assert/strict";
import { serverFeatures, hasFeature, featuresOf, FEATURES_TIMEOUT } from "../lib/features.js";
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

test("serverFeatures: a timeout, no answer or a body that is not JSON rejects and is read again", async () => {
  let n = 0;
  const api = async () => {
    n++;
    if (n === 1) { const e = new Error("timed out"); e.name = "TimeoutError"; throw e; }
    if (n === 2) return { ok: true, json: async () => { throw new SyntaxError("<html>"); } };
    return { ok: true, json: async () => ({ features: ["folders"] }) };
  };
  await assert.rejects(serverFeatures(api), (e) => e.name === "TimeoutError");
  await assert.rejects(serverFeatures(api), SyntaxError);
  assert.deepEqual([...await serverFeatures(api)], ["folders"]);
  assert.deepEqual([...await serverFeatures(api)], ["folders"]);
  assert.equal(n, 3);
});

test("serverFeatures: without an api function nothing is asked", async () => {
  assert.deepEqual([...await serverFeatures(undefined)], []);
  assert.equal(await hasFeature(null, "seats"), false);
});

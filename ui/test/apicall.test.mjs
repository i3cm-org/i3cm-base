// The frame's api() (lib/api-call.js) with a fake fetch and clock.
import { test } from "node:test";
import assert from "node:assert/strict";
import { apiCaller, RETRY_BUDGET_MS } from "../lib/api-call.js";
import { ApiError } from "../lib/api-error.js";
import { NetworkError } from "../lib/failure.js";

function fakeFetch(queue) {
  const f = async (url, init) => {
    f.calls.push({ url, init });
    const r = queue.length > 1 ? queue.shift() : queue[0];
    if (r === "network") throw new TypeError("Failed to fetch");
    const text = r.body === undefined ? "" : JSON.stringify(r.body);
    return { status: r.status ?? 200, ok: (r.status ?? 200) < 300, headers: new Map(Object.entries(r.headers ?? {})), json: async () => JSON.parse(text) };
  };
  f.calls = [];
  return f;
}

test("headers of every call, the base before the path, credentials of the origin", async () => {
  const fetch = fakeFetch([{ body: { ok: 1 } }]);
  const api = apiCaller({ fetch, base: "/api", headers: () => ({ "X-I3cm-Request": "1", "Accept-Language": "de" }) });
  const r = await api("/v1/me", { headers: { "If-Match": "3" } });
  assert.deepEqual(await r.json(), { ok: 1 });
  assert.equal(fetch.calls[0].url, "/api/v1/me");
  assert.equal(fetch.calls[0].init.credentials, "same-origin");
  assert.deepEqual(fetch.calls[0].init.headers, { "X-I3cm-Request": "1", "Accept-Language": "de", "If-Match": "3" });
  await assert.rejects(() => api("//elsewhere/v1/me"), TypeError);
});

test("a 503 with Retry-After is repeated, the wait is announced; retry: false sends exactly once", async () => {
  let t = 0;
  const waits = [], slept = [];
  const fetch = fakeFetch([{ status: 503, headers: { "Retry-After": "2" } }, { body: {} }]);
  const api = apiCaller({ fetch, now: () => t, sleep: async (ms) => { slept.push(ms); t += ms; }, waiting: (d) => waits.push(d) });
  await api("/v1/me");
  assert.equal(fetch.calls.length, 2);
  assert.deepEqual(slept, [2000]);
  assert.deepEqual(waits, [1, -1]);
  const once = fakeFetch([{ status: 503, headers: { "Retry-After": "2" } }, { body: {} }]);
  const api2 = apiCaller({ fetch: once, sleep: async () => {} });
  await assert.rejects(() => api2("/v1/invitations", { method: "POST", retry: false }), (e) => e instanceof ApiError && e.status === 503);
  assert.equal(once.calls.length, 1);
  assert.equal("retry" in once.calls[0].init, false, "the option is not passed to fetch");
});

test("the repetition stops within its budget", async () => {
  let t = 0;
  const fetch = fakeFetch([{ status: 503, headers: { "Retry-After": "30" } }]);
  const api = apiCaller({ fetch, now: () => t, sleep: async (ms) => { t += ms; } });
  await assert.rejects(() => api("/v1/me"), (e) => e.status === 503);
  assert.equal(fetch.calls.length, 1 + RETRY_BUDGET_MS / 30000, "at 0, 30 and 60 seconds; a further wait would pass the minute");
});

test("401 ends the session before it is thrown; no answer is a NetworkError", async () => {
  let ended = 0;
  const api = apiCaller({ fetch: fakeFetch([{ status: 401 }]), unauthorized: () => ended++ });
  await assert.rejects(() => api("/v1/me"), (e) => e instanceof ApiError && e.status === 401 && e.error_id === "auth.not_signed_in");
  assert.equal(ended, 1);
  const offline = apiCaller({ fetch: fakeFetch(["network"]) });
  await assert.rejects(() => offline("/v1/me"), NetworkError);
});

test("a 401 ends the session only for a call begun in the current session", async () => {
  let session = 1, ended = 0;
  let release;
  const gate = new Promise((r) => (release = r));
  const fetch = async () => { await gate; return { status: 401, ok: false, headers: new Map(), json: async () => ({}) }; };
  const api = apiCaller({ fetch, unauthorized: () => { ended++; session++; }, session: () => session });
  const old = api("/v1/modules");
  session++; // the account changed while the call ran
  release();
  const e = await old.then(() => null, (x) => x);
  assert.ok(e instanceof ApiError);
  assert.equal(e.status, 401);
  assert.equal(ended, 0, "the new session is not ended");
  assert.equal(e.ended, undefined);
  const now = await api("/v1/modules").then(() => null, (x) => x);
  assert.equal(ended, 1);
  assert.equal(now.ended, true);
});

test("a 503 of a call begun in an earlier session is not repeated: nothing is sent under the new session", async () => {
  let session = 1, t = 0;
  const waits = [];
  const fetch = fakeFetch([{ status: 503, headers: { "Retry-After": "2" }, body: { error_id: "tenant.syncing" } }, { body: {} }]);
  // the account changes while the call waits for its repetition
  const api = apiCaller({ fetch, now: () => t, sleep: async (ms) => { t += ms; session++; }, waiting: (d) => waits.push(d), session: () => session });
  const e = await api("/v1/x/ops/run", { method: "POST", body: "{}" }).then(() => null, (x) => x);
  assert.equal(fetch.calls.length, 1, "sent once, not again under the new session");
  assert.ok(e instanceof ApiError);
  assert.equal(e.status, 503);
  assert.equal(e.stale, true);
  assert.deepEqual(waits, [1, -1], "the notice of the wait ends");
  // within one session the repetition still happens
  const same = fakeFetch([{ status: 503, headers: { "Retry-After": "2" } }, { body: {} }]);
  await apiCaller({ fetch: same, now: () => t, sleep: async () => {}, session: () => session })("/v1/me");
  assert.equal(same.calls.length, 2);
});

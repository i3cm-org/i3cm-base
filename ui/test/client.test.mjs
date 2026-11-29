import { test } from "node:test";
import assert from "node:assert/strict";
import { client, ConflictError } from "../lib/client.js";
import { fakeApi } from "../lib/testing.js";
import { ApiError } from "../lib/api-error.js";

const conflict = (current) => ({ status: 409, body: { error_id: "version.changed", description: "changed", hint: "reread", params: { objects: [{ id: "a", expected: 3, current: current._version, object: current }] } } });

test("save sends an order with the version read and returns a conflict as a result, not an exception", async () => {
  const api = fakeApi({ "GET /v1/objects/a": { body: { id: "a", _version: 3, n: 1 } }, "POST /v1/orders": conflict({ id: "a", _version: 5, n: 7 }) });
  const c = client(api);
  const doc = await c.get("a");
  assert.equal(doc.version, 3);
  const r = await c.save(doc, { "t:T": { n: 2 } });
  assert.deepEqual(api.calls[1].body, { ops: [{ op: "update", id: "a", types: { "t:T": { n: 2 } } }], expectVersions: { a: 3 } });
  assert.ok(api.calls[1].headers["Idempotency-Key"]);
  assert.equal(r.saved, undefined);
  assert.deepEqual(r.conflict, { id: "a", version: 5, value: { id: "a", _version: 5, n: 7 } });
  assert.throws(() => c.throwOnConflict(r), (e) => e instanceof ConflictError && e.current.version === 5);
});

test("a saved object is read again with its new version", async () => {
  let v = 3;
  const api = fakeApi({ "GET /v1/objects/a": () => ({ body: { id: "a", _version: v, n: v } }), "POST /v1/orders": () => { v = 9; return { body: { txn: 9 } }; } });
  const c = client(api);
  const r = await c.save(await c.get("a"), { "t:T": { n: 2 } }, { lock: "lk_1" });
  assert.deepEqual(api.calls[1].body.locks, ["lk_1"]);
  assert.equal(r.saved.version, 9);
  assert.equal(r.saved.id, "a");
});

test("a conflict without a readable state is still a conflict", async () => {
  const api = fakeApi({ "POST /v1/orders": { status: 409, body: { error_id: "version.changed", params: { objects: [{ id: "a", expected: 1, current: 2 }] } } } });
  const r = await client(api).save({ id: "a", version: 1 }, {});
  assert.ok("conflict" in r);
  assert.equal(r.conflict, null);
});

test("other errors stay ApiError with error_id and hint", async () => {
  const api = fakeApi({ "POST /v1/orders": { status: 404, body: { error_id: "rights.denied", hint: "ask for write" } } });
  await assert.rejects(client(api).save({ id: "a", version: 1 }, {}), (e) => e instanceof ApiError && e.error_id === "rights.denied" && e.hint === "ask for write" && e.status === 404);
});

test("retry rereads from the conflict and applies the change again", async () => {
  let n = 0;
  let cur = { id: "a", _version: 1, count: 1 };
  const api = fakeApi({
    "GET /v1/objects/a": () => ({ body: cur }),
    "POST /v1/orders": ({ body }) => {
      if (++n === 1) return conflict({ id: "a", _version: 2, count: 10 });
      cur = { id: "a", _version: 3, count: body.ops[0].types["t:T"].count, expected: body.expectVersions.a };
      return { body: { txn: 3 } };
    },
  });
  const saved = await client(api).retry("a", (c) => ({ "t:T": { count: c.value.count + 1 } }));
  assert.equal(saved.value.count, 11);
  assert.equal(saved.value.expected, 2);
});

test("locks: objects in the body, partial release and full release", async () => {
  const api = fakeApi({ "POST /v1/locks": { body: { lock: "lk_1", objects: ["a", "b"], expires: "t" } }, "POST /v1/locks/lk_1/release": { body: {} }, "DELETE /v1/locks/lk_1": { body: {} } });
  const lock = await client(api).lock(["a", "b"], { ttl: 30 });
  assert.deepEqual(api.calls[0].body, { objects: ["a", "b"], mode: "write", ttl: 30 });
  await lock.release(["a"]);
  assert.deepEqual(api.calls[1].body, { ids: ["a"] });
  await lock.release();
  assert.equal(api.calls[2].method, "DELETE");
});

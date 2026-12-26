import { test } from "node:test";
import assert from "node:assert/strict";
import { ApiError } from "../lib/api-error.js";
import { blockerItem, blockersView, referencedRefusal, mergeBlockers, hasMore, blockerTexts, blockerDetail, blockersPath, readBlockers } from "../lib/blockers.js";

const ID = "6223b40d-800c-42c8-9f05-e42eae097b28";
const A = "7a1f0c2e-0000-4000-8000-000000000001";
const B = "7a1f0c2e-0000-4000-8000-000000000002";
const PART = "7a1f0c2e-0000-4000-8000-000000000003";
const TX = "7a1f0c2e-0000-4000-8000-0000000000aa";
const refusal = (params) => new ApiError(409, { error_id: "object.referenced", description: "live references point at what the order deletes", params });

test("a refusal object.referenced: the references, the count and the hints", () => {
  const v = referencedRefusal(refusal({
    blockers: [{ object: A.toUpperCase(), type: "sales:Invoice", field: "offer", target: ID }, { object: B, type: "sales:Order", field: "offer", target: PART, transaction: TX }],
    total: 2, more_hidden: true, hidden_settings: true,
  }));
  assert.deepEqual(v.items, [
    { object: A, type: "sales:Invoice", field: "offer", target: ID, transaction: null },
    { object: B, type: "sales:Order", field: "offer", target: PART, transaction: TX },
  ]);
  assert.equal(v.total, 2); assert.equal(v.capped, false); assert.equal(v.moreHidden, true); assert.equal(v.hiddenSettings, true);
  assert.equal(hasMore(v), false);
  assert.deepEqual(blockerTexts(v), {
    count: "2 references stand in the way:",
    hidden: "Further references you cannot see stand in the way as well.",
    settings: "People who chose this object in their settings have to choose something else first.",
  });
});

test("a reference to any type (type \"*\") names no type", () => {
  assert.equal(blockerItem({ object: A, type: "*", field: "clonedFrom" }).type, null);
});

test("other failures are no list of blockers", () => {
  assert.equal(referencedRefusal(new ApiError(409, { error_id: "room.not_empty" })), null);
  assert.equal(referencedRefusal(new Error("x")), null);
  assert.equal(referencedRefusal(null), null);
});

test("one reference; a capped count is a lower bound and offers more", () => {
  const one = blockersView({ blockers: [{ object: A, type: "t:T", field: "f", target: ID }], total: 1, more_hidden: false });
  assert.equal(blockerTexts(one).count, "1 reference stands in the way:");
  assert.equal(blockerTexts(one).hidden, null);
  assert.equal(blockerTexts(one).settings, null);
  const capped = blockersView({ blockers: [{ object: A }], total: 1000, total_capped: true, more_hidden: false });
  assert.equal(blockerTexts(capped).count, "At least 1000 references stand in the way:");
  assert.equal(hasMore(capped), true);
  assert.equal(hasMore(capped, 1000), false);
});

test("only hidden references: no count, a hint without number", () => {
  const v = blockersView({ blockers: [], total: 0, more_hidden: true });
  assert.deepEqual(blockerTexts(v), { count: null, hidden: "References you cannot see stand in the way.", settings: null });
});

test("odd params: missing or wrong values are left out, the count never below the items", () => {
  for (const p of [undefined, null, "x", [], { blockers: "x" }, { blockers: [null, 3, { object: "nope" }] }]) {
    const v = blockersView(p);
    assert.deepEqual(v, { items: [], total: 0, capped: false, moreHidden: false, hiddenSettings: false }, JSON.stringify(p));
  }
  const v = blockersView({ blockers: [{ object: A, type: 3, field: "", target: "x", transaction: 5 }], total: "7", more_hidden: "true", total_capped: 1 });
  assert.deepEqual(v.items, [{ object: A, type: null, field: null, target: null, transaction: null }]);
  assert.equal(v.total, 1); assert.equal(v.moreHidden, false); assert.equal(v.capped, false);
  assert.equal(blockersView({ blockers: [{ object: A }, { object: B }], total: 1 }).total, 2);
  assert.equal(blockersView({ blockers: [], total: -3 }).total, 0);
  assert.equal(blockersView({ blockers: [], total: 2.5 }).total, 0);
  assert.equal(blockerItem({ object: A, transaction: "tx-1" }).transaction, "tx-1", "a transaction id of another form is kept");
  assert.equal(referencedRefusal(new ApiError(409, { error_id: "object.referenced" })).items.length, 0, "a refusal without params");
});

test("more than shown offers all of them; pages merge without duplicates", () => {
  const v = blockersView({ blockers: [{ object: A, field: "f", target: ID }], total: 3 });
  assert.equal(hasMore(v), true);
  const merged = mergeBlockers(v.items, [blockerItem({ object: A, field: "f", target: ID }), blockerItem({ object: A, field: "g", target: ID }), blockerItem({ object: B, field: "f", target: ID })]);
  assert.deepEqual(merged.map((b) => `${b.object.slice(-1)}${b.field}`), ["1f", "1g", "2f"]);
  assert.equal(hasMore(v, merged.length), false);  // a pending reference of an open transaction is an entry of its own beside the live one
  const tx = mergeBlockers(merged, [blockerItem({ object: A, field: "f", target: ID, transaction: "tx-1" })]);
  assert.equal(tx.length, 4);
});

test("the detail of a reference: field, another target, the transaction; translated", () => {
  assert.equal(blockerDetail(blockerItem({ object: A, field: "offer", target: ID }), ID.toUpperCase()), "field offer");
  assert.equal(blockerDetail(blockerItem({ object: A, field: "offer", target: PART, transaction: TX }), ID),
    `field offer, points at ${PART}, pending in open transaction ${TX}`);
  assert.equal(blockerDetail(blockerItem({ object: A }), ID), "");
  const de = { "field {field}": "Feld {field}" };
  assert.equal(blockerDetail(blockerItem({ object: A, field: "offer" }), ID, (x) => de[x] ?? x), "Feld offer");
  const de2 = { "1 reference stands in the way:": "1 Verweis steht im Weg:", "{n} references stand in the way:": "{n} Verweise stehen im Weg:" };
  assert.equal(blockerTexts(blockersView({ blockers: [], total: 4 }), (x) => de2[x] ?? x).count, "4 Verweise stehen im Weg:");
});

test("the blockers route is paged with I3cm-Next until the end", async () => {
  assert.equal(blockersPath(ID), `/v1/objects/${ID}/blockers?limit=1000`);
  assert.equal(blockersPath(ID, "a b", 5), `/v1/objects/${ID}/blockers?limit=5&after=a+b`);
  const pages = {
    [blockersPath(ID)]: { body: { blockers: [{ object: A, field: "f" }], total: 2, more_hidden: false }, next: "n1" },
    [blockersPath(ID, "n1")]: { body: { blockers: [{ object: B, field: "f" }], total: 2, more_hidden: true, hidden_settings: true }, next: null },
  };
  const asked = [], seen = [];
  const v = await readBlockers(ID, async (p) => { asked.push(p); return pages[p]; }, { onPage: (x) => seen.push(x.items.length) });
  assert.deepEqual(asked, [blockersPath(ID), blockersPath(ID, "n1")]);
  assert.deepEqual(seen, [1, 1]);
  assert.equal(v.complete, true); assert.equal(v.total, 2); assert.equal(v.moreHidden, true); assert.equal(v.hiddenSettings, true);
});

test("paging stops after maxPages, and errors are thrown", async () => {
  let n = 0;
  const v = await readBlockers(ID, async () => ({ body: { blockers: [{ object: A, field: `f${n++}` }], total: 9 }, next: "again" }), { maxPages: 3 });
  assert.equal(n, 3); assert.equal(v.complete, false);
  await assert.rejects(readBlockers(ID, async () => { throw new ApiError(403, { error_id: "rights.denied" }); }), (e) => e.error_id === "rights.denied");
  const empty = await readBlockers(ID, async () => ({ body: null, next: "" }));
  assert.equal(empty.complete, true); assert.equal(empty.items.length, 0);
});

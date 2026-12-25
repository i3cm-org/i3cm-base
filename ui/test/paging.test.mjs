// Paging by key: the cursor of the next page and reading pages one after the other.
import { test } from "node:test";
import assert from "node:assert/strict";
import { nextAfter, readPages } from "../lib/paging.js";

const h = (o = {}) => new Map(Object.entries(o));
const rows = (from, n) => Array.from({ length: n }, (_, i) => ({ node: `n${from + i}` }));

test("nextAfter: the header I3cm-Next unchanged, also after a short or empty page", () => {
  assert.equal(nextAfter(h({ "I3cm-Next": "n7" }), rows(0, 3), 50), "n7");
  assert.equal(nextAfter(h({ "I3cm-Next": "n7" }), [], 50), "n7");
  assert.equal(nextAfter(h({ "I3cm-Next": "o:1#3" }), rows(0, 2), 2), "o:1#3");
  assert.equal(nextAfter(h({ "I3cm-Next": "a b/&#?" }), [], 2), "a b/&#?");
});

test("nextAfter: with the header the rows never make the cursor", () => {
  assert.equal(nextAfter(h({ "I3cm-Next": "x" }), rows(0, 2), 2), "x");
});

test("nextAfter: without the header the last node of a full page, else the end", () => {
  assert.equal(nextAfter(h(), rows(0, 2), 2), "n1");
  assert.equal(nextAfter(h(), rows(0, 1), 2), null);
  assert.equal(nextAfter(h(), [], 2), null);
  assert.equal(nextAfter(undefined, rows(0, 2), 2), "n1");
  assert.equal(nextAfter(h({ "I3cm-Next": "" }), rows(0, 1), 2), null);
  assert.equal(nextAfter(h(), [{ node: "a" }, {}], 2), null);
  assert.equal(nextAfter(h(), "no list", 2), null);
});

/** A server of pages by cursor: `pages[after ?? ""]` is `{ rows, next }`. */
function server(pages) {
  const calls = [];
  const page = async (after) => {
    calls.push(after);
    const p = pages[after ?? ""];
    if (!p) throw new Error(`no page after ${after}`);
    return { rows: p.rows, headers: h(p.next != null ? { "I3cm-Next": p.next } : {}) };
  };
  return { page, calls };
}

test("readPages follows I3cm-Next past short and empty pages to its absence", async () => {
  const s = server({ "": { rows: rows(0, 1), next: "n1" }, n1: { rows: [], next: "n5" }, n5: { rows: rows(6, 2) } });
  const r = await readPages(s.page, { pageSize: 3 });
  assert.deepEqual(r.rows.map((x) => x.node), ["n0", "n6", "n7"]);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, [null, "n1", "n5"]);
});

test("readPages starts after the given cursor and stops when until holds", async () => {
  const s = server({ a: { rows: [], next: "b" }, b: { rows: rows(0, 2), next: "c" }, c: { rows: rows(2, 2), next: "d" } });
  const r = await readPages(s.page, { after: "a", pageSize: 2, until: (rs) => rs.length > 0 });
  assert.equal(r.rows.length, 2);
  assert.equal(r.next, "c");
  assert.deepEqual(s.calls, ["a", "b"]);
});

test("readPages: until with the end reached gives next null", async () => {
  const s = server({ "": { rows: rows(0, 2) } });
  const r = await readPages(s.page, { pageSize: 5, until: () => true });
  assert.equal(r.next, null);
});

test("readPages without the header goes on after the last node of a full page", async () => {
  const s = server({ "": { rows: rows(0, 2) }, n1: { rows: rows(2, 2) }, n3: { rows: rows(4, 1) } });
  const r = await readPages(s.page, { pageSize: 2 });
  assert.equal(r.rows.length, 5);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, [null, "n1", "n3"]);
});

test("readPages stops after maxPages and names the cursor to go on with", async () => {
  let n = 0;
  const page = async () => ({ rows: [], headers: h({ "I3cm-Next": `c${++n}` }) });
  const r = await readPages(page, { pageSize: 50, maxPages: 20 });
  assert.equal(n, 20);
  assert.deepEqual(r, { rows: [], next: "c20" });
});

test("readPages stops when a cursor comes again (also the one it started after)", async () => {
  const s = server({ "": { rows: rows(0, 1), next: "a" }, a: { rows: rows(1, 1), next: "a" } });
  const r = await readPages(s.page, { pageSize: 5 });
  assert.equal(r.rows.length, 2);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, [null, "a"]);
  const t = server({ x: { rows: [], next: "x" } });
  assert.deepEqual(await readPages(t.page, { after: "x", pageSize: 5 }), { rows: [], next: null });
  assert.deepEqual(t.calls, ["x"]);
});

test("readPages passes errors on and checks its arguments", async () => {
  await assert.rejects(readPages(async () => { throw new Error("boom"); }, { pageSize: 2 }), /boom/);
  await assert.rejects(readPages(null, { pageSize: 2 }), TypeError);
  await assert.rejects(readPages(async () => ({ rows: [] }), { pageSize: 2, maxPages: 0 }), TypeError);
});

// Paging by key: the cursor of the next page, reading pages one after the other, and the paging of
// a list shown page by page.
import { test } from "node:test";
import assert from "node:assert/strict";
import { nextCursor, readPages, listPager } from "../lib/paging.js";

const h = (o = {}) => new Map(Object.entries(o));
const rows = (from, n) => Array.from({ length: n }, (_, i) => ({ node: `n${from + i}` }));

const K = (after) => ({ after, keyed: true });

test("nextCursor: the header I3cm-Next unchanged, also after a short or empty page", () => {
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "n7" }), rows(0, 3), 50), K("n7"));
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "n7" }), [], 50), K("n7"));
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "o:1#3" }), rows(0, 2), 2), K("o:1#3"));
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "a b/&#?" }), [], 2), K("a b/&#?"));
});

test("nextCursor: with the header the rows never make the cursor, not even for files", () => {
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "x" }), rows(0, 2), 2, 40), K("x"));
  const files = [{ node: "o:1", file: true }, { node: "o:1", file: true }];
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "o:1#2" }), files, 2, 40), K("o:1#2"));
});

test("nextCursor: without the header always an offset after a full page, never a key from the rows", () => {
  assert.deepEqual(nextCursor(h(), rows(0, 2), 2), { offset: 2 });
  assert.deepEqual(nextCursor(h(), rows(0, 2), 2, 10), { offset: 12 });
  assert.deepEqual(nextCursor(undefined, [{ node: "n0" }, { node: "o:1", file: true }], 2, 4), { offset: 6 });
  assert.equal(nextCursor(h(), rows(0, 1), 2), null);
  assert.equal(nextCursor(h(), [], 2), null);
  assert.equal(nextCursor(h({ "I3cm-Next": "" }), rows(0, 1), 2), null);
  assert.equal(nextCursor(h(), "no list", 2), null);
});

test("nextCursor: in a listing paged by key a missing header is the end, also after a full page", () => {
  assert.equal(nextCursor(h(), rows(0, 2), 2, 50, true), null);
  assert.deepEqual(nextCursor(h({ "I3cm-Next": "z" }), rows(0, 2), 2, 50, true), K("z"));
});

/** A server of pages by cursor: `pages[key]` is `{ rows, next }`, key "" for the first page. */
function server(pages) {
  const calls = [];
  const page = async (c) => {
    const k = c == null ? "" : c.after ?? `@${c.offset}`;
    calls.push(k);
    const p = pages[k];
    if (!p) throw new Error(`no page ${k}`);
    return { rows: p.rows, headers: h(p.next != null ? { "I3cm-Next": p.next } : {}) };
  };
  return { page, calls };
}

test("readPages follows I3cm-Next past short and empty pages to its absence", async () => {
  const s = server({ "": { rows: rows(0, 1), next: "n1" }, n1: { rows: [], next: "n5" }, n5: { rows: rows(6, 2) } });
  const r = await readPages(s.page, { pageSize: 3 });
  assert.deepEqual(r.rows.map((x) => x.node), ["n0", "n6", "n7"]);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, ["", "n1", "n5"]);
});

test("readPages starts at the given cursor and stops when until holds", async () => {
  const s = server({ a: { rows: [], next: "b" }, b: { rows: rows(0, 2), next: "c" }, c: { rows: rows(2, 2), next: "d" } });
  const r = await readPages(s.page, { cursor: K("a"), pageSize: 2, until: (rs) => rs.length > 0 });
  assert.equal(r.rows.length, 2);
  assert.deepEqual(r.next, K("c"));
  assert.deepEqual(s.calls, ["a", "b"]);
});

test("readPages: until with the end reached gives next null", async () => {
  const s = server({ "": { rows: rows(0, 2) } });
  assert.equal((await readPages(s.page, { pageSize: 5, until: () => true })).next, null);
});

test("readPages: until holds and the cursor repeats: the end, not the repeated cursor", async () => {
  const s = server({ "": { rows: rows(0, 2), next: "a" }, a: { rows: rows(2, 2), next: "a" } });
  const r = await readPages(s.page, { pageSize: 2, until: (rs) => rs.length >= 4 });
  assert.equal(r.rows.length, 4);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, ["", "a"]);
});

test("readPages without the header goes on by offset after a full page", async () => {
  const s = server({ "": { rows: rows(0, 2) }, "@2": { rows: rows(2, 2) }, "@4": { rows: rows(4, 1) } });
  const r = await readPages(s.page, { pageSize: 2 });
  assert.equal(r.rows.length, 5);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, ["", "@2", "@4"]);
});

test("readPages reads every row of a server that ignores after (without the header)", async () => {
  const listing = rows(0, 120);
  const page = async (c) => {
    const from = c?.offset ?? 0; // `after` is ignored: it would answer the first page again
    return { rows: listing.slice(from, from + 50), headers: h() };
  };
  const r = await readPages(page, { pageSize: 50 });
  assert.deepEqual(r.rows.map((x) => x.node), listing.map((x) => x.node));
  assert.equal(r.next, null);
});

test("readPages: once a page named I3cm-Next, a page without it ends the listing", async () => {
  const s = server({ "": { rows: rows(0, 2), next: "n1" }, n1: { rows: rows(2, 2) } });
  const r = await readPages(s.page, { pageSize: 2 });
  assert.equal(r.rows.length, 4);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, ["", "n1"]);
  // also when going on from a keyed cursor of an earlier call
  const t = server({ n1: { rows: rows(2, 2) } });
  assert.deepEqual(await readPages(t.page, { cursor: K("n1"), pos: 2, pageSize: 2 }), { rows: rows(2, 2), next: null });
});

test("readPages without the header reads every file of an object once, by offset", async () => {
  // a server that does not send I3cm-Next and, given `after=<node>`, skips only the first row with
  // that node: following the node would repeat files and never reach the rest
  const listing = [{ node: "g:1" }, ...Array.from({ length: 120 }, (_, k) => ({ node: "o:1", name: `f${k}`, file: true }))];
  const calls = [];
  const page = async (c) => {
    calls.push(c);
    let from = 0;
    if (c?.offset != null) from = c.offset;
    else if (c?.after != null) from = listing.findIndex((r) => r.node === c.after) + 1;
    return { rows: listing.slice(from, from + 50), headers: h() };
  };
  const r = await readPages(page, { pageSize: 50 });
  assert.equal(r.rows.length, 121);
  assert.equal(new Set(r.rows.map((x) => x.name ?? x.node)).size, 121);
  assert.equal(r.next, null);
  assert.deepEqual(calls, [null, { offset: 50 }, { offset: 100 }]);
  // on from a position already read (the next click of "Load more")
  const s = await readPages(page, { cursor: { offset: 50 }, pos: 50, pageSize: 50, until: (rs) => rs.length > 0 });
  assert.deepEqual(s.next, { offset: 100 });
  assert.equal(s.rows[0].name, "f49");
});

test("readPages stops after maxPages and names the cursor to go on with", async () => {
  let n = 0;
  const page = async () => ({ rows: [], headers: h({ "I3cm-Next": `c${++n}` }) });
  assert.deepEqual(await readPages(page, { pageSize: 50, maxPages: 20 }), { rows: [], next: K("c20") });
  assert.equal(n, 20);
});

test("readPages stops when a cursor comes again (also the one it started at)", async () => {
  const s = server({ "": { rows: rows(0, 1), next: "a" }, a: { rows: rows(1, 1), next: "a" } });
  const r = await readPages(s.page, { pageSize: 5 });
  assert.equal(r.rows.length, 2);
  assert.equal(r.next, null);
  assert.deepEqual(s.calls, ["", "a"]);
  const t = server({ x: { rows: [], next: "x" } });
  assert.deepEqual(await readPages(t.page, { cursor: K("x"), pageSize: 5 }), { rows: [], next: null });
  assert.deepEqual(t.calls, ["x"]);
});

test("readPages passes errors on and checks its arguments", async () => {
  await assert.rejects(readPages(async () => { throw new Error("boom"); }, { pageSize: 2 }), /boom/);
  await assert.rejects(readPages(null, { pageSize: 2 }), TypeError);
  await assert.rejects(readPages(async () => ({ rows: [] }), { pageSize: 2, maxPages: 0 }), TypeError);
});

test("listPager reads the page size at each page when it is a function", async () => {
  let size = 2;
  const calls = [];
  const p = listPager(async (offset, limit) => { calls.push(limit); return rows(offset, limit); }, () => size);
  await p.more();
  size = 3;
  assert.deepEqual(await p.more(), { items: rows(2, 3), more: true });
  assert.deepEqual(calls, [2, 3]);
});

test("listPager: a source answering a list pages by offset, more while a page is full", async () => {
  const calls = [];
  const p = listPager(async (offset, limit, next) => { calls.push([offset, limit, next]); return rows(offset, offset ? 1 : 2); }, 2);
  assert.deepEqual(await p.more(), { items: rows(0, 2), more: true });
  assert.deepEqual(await p.more(), { items: rows(2, 1), more: false });
  assert.deepEqual(calls, [[0, 2, null], [2, 2, null]]);
  assert.equal(p.count, 3);
});

test("listPager: a source answering { items, next } gets next back, more while it is set", async () => {
  const calls = [];
  const answers = [{ items: rows(0, 1), next: { after: "n0" } }, { items: [], next: { after: "n9" } }, { items: rows(1, 1), next: null }];
  const p = listPager(async (...a) => { calls.push(a); return answers.shift(); }, 50);
  assert.deepEqual(await p.more(), { items: rows(0, 1), more: true });
  assert.deepEqual(await p.more(), { items: [], more: true });
  assert.deepEqual(await p.more(), { items: rows(1, 1), more: false });
  assert.deepEqual(calls, [[0, 50, null], [1, 50, { after: "n0" }], [1, 50, { after: "n9" }]]);
});

test("listPager: an answer that comes after reset is dropped and changes nothing", async () => {
  const waiting = [];
  const calls = [];
  const p = listPager((...a) => { calls.push(a); return new Promise((res, rej) => waiting.push({ res, rej })); }, 2);
  const old = p.more();
  p.reset();
  const fresh = p.more();
  waiting[0].res({ items: rows(0, 2), next: { after: "stale" } });
  assert.equal(await old, null);
  waiting[1].res({ items: rows(5, 1), next: { after: "n5" } });
  assert.deepEqual(await fresh, { items: rows(5, 1), more: true });
  assert.equal(p.count, 1);
  const after = p.more();
  assert.deepEqual(calls[2], [1, 2, { after: "n5" }]);
  waiting[2].res([]);
  await after;
  // an error of a dropped answer is dropped too; one of the current answer is passed on
  const stale = p.more();
  p.reset();
  waiting[3].rej(new Error("old"));
  assert.equal(await stale, null);
  const now = p.more();
  waiting[4].rej(new Error("now"));
  await assert.rejects(now, /now/);
});

test("entryKey and rowKeys: files of one object apart by name and occurrence, the same across pages", async () => {
  const { entryKey, rowKeys } = await import("../lib/paging.js");
  const f = (name) => ({ node: "o:1", id: "AB", name, file: true });
  assert.equal(entryKey({ id: "AB", node: "o:ab" }), "id:ab");
  assert.equal(entryKey({ node: "g:x" }), "n:g:x");
  assert.equal(entryKey({ name: "x" }), "n:x");
  assert.equal(entryKey(f("a.txt")), "f:o:1/a.txt#1");
  // read at once
  const all = rowKeys([f("a"), f("b"), f("a"), { id: "AB", node: "o:1" }], new Map());
  assert.deepEqual(all, ["f:o:1/a#1", "f:o:1/b#1", "f:o:1/a#2", "id:ab"]);
  // the same listing read in two pages gives the same keys
  const occ = new Map();
  assert.deepEqual([...rowKeys([f("a"), f("b")], occ), ...rowKeys([f("a"), { id: "AB", node: "o:1" }], occ)], all);
  assert.equal(new Set(all).size, 4);
});

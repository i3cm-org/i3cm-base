import { test } from "node:test";
import assert from "node:assert/strict";
import { rows, diffStates, changeCount, versionList, showValue } from "../lib/versions.js";
import { fakeApi, installDom, settle } from "../lib/testing.js";

const v18 = { _version: 18, room: "r1", deleted: false, content: null, texts: [],
  types: [{ type: "dms:Document", implied: false }], parts: [{ type: "dms:Document", attributes: { title: "Alpha", sender: "ACME" } }] };
const v21 = { _version: 21, room: "r1", deleted: false, content: { filename: "a.pdf", mediaType: "application/pdf", size: 3, sha256: "ab" }, texts: ["dms:mdplain"],
  types: [{ type: "base:Person", implied: false }, { type: "dms:Document", implied: false }],
  parts: [{ type: "base:Person", attributes: { lastName: "Muster" } }, { type: "dms:Document", attributes: { title: "Alpha (signed)", documentDate: "2026-11-01", sender: null } }] };

test("values are shown as text: money, lists, null", () => {
  assert.equal(showValue({ amount: "10.00", currency: "EUR" }), "10.00 EUR");
  assert.equal(showValue(["a", 1]), "a, 1");
  assert.equal(showValue(null), "∅");
  assert.equal(showValue(undefined), "");
});

test("rows of a state: system fields, types, attributes with unique keys", () => {
  const r = rows(v21);
  assert.deepEqual(r.map((x) => x.key), ["@room", "@deleted", "@content", "@texts", "type:base:Person", "type:dms:Document", "base:Person.lastName", "dms:Document.documentDate", "dms:Document.sender", "dms:Document.title"]);
});

test("differences: added type and attribute, removed (null) attribute, changed value, content", () => {
  const d = diffStates(v18, v21);
  const by = Object.fromEntries(d.map((x) => [x.key, x.kind]));
  assert.equal(by["type:base:Person"], "added");
  assert.equal(by["base:Person.lastName"], "added");
  assert.equal(by["dms:Document.documentDate"], "added");
  assert.equal(by["dms:Document.sender"], "removed", "a null attribute counts as absent");
  assert.equal(by["dms:Document.title"], "changed");
  assert.equal(by["@content"], "changed");
  assert.equal(by["@texts"], "changed");
  assert.equal(by["@room"], "same");
  assert.deepEqual(changeCount(d), { added: 3, removed: 1, changed: 3 });
  assert.deepEqual(changeCount(diffStates(v21, v21)), { added: 0, removed: 0, changed: 0 });
});

test("records compare by content, not by key order", () => {
  const a = { ...v18, parts: [{ type: "t:T", attributes: { r: { x: 1, y: 2 } } }] };
  const b = { ...v18, parts: [{ type: "t:T", attributes: { r: { y: 2, x: 1 } } }] };
  assert.equal(diffStates(a, b).find((x) => x.key === "t:T.r").kind, "same");
});

test("version list: newest first, each with the one before", () => {
  const l = versionList([{ version: 20 }, { version: 18 }, { version: 21 }]);
  assert.deepEqual(l.map((v) => [v.version, v.previous]), [[21, 20], [20, 18], [18, null]]);
});

// ---- the component ----
installDom();
const { BaseVersionHistory } = await import("../components/version-history.js");

function history(extra = {}) {
  const h = document.createElement("base-version-history");
  h.api = fakeApi({
    "GET /v1/objects/o1/versions?newest=true": { body: [{ version: 18, at: "2026-11-29T19:30:42Z", account: "acc" }, { version: 21, at: "2026-11-29T19:31:00Z", account: "acc" }] },
    "POST /v1/objects/batch": { body: { objects: [{ id: "acc", types: [{ displayName: "Admin" }] }], missing: [] } },
    "GET /v1/objects/o1?at=18": { body: v18 },
    "GET /v1/objects/o1?at=21": { body: v21 },
    "GET /v1/objects/o1": { body: v21 },
    ...extra,
  });
  document.connect(h);
  h.objectId = "o1";
  return h;
}

test("the history lists versions with account names and compares the newest with the one before", async () => {
  const h = history();
  await settle(); await settle();
  assert.ok(h.textContent.includes("Admin"), "account by display name");
  const v = await h.compare();
  assert.equal(v.a, 18); assert.equal(v.b, 21);
  assert.ok(h.textContent.includes("Alpha (signed)"));
  assert.ok(h.textContent.includes("3 added, 1 removed, 3 changed"));
  // the older version is always the left side
  const w = await h.compare(21, 18);
  assert.deepEqual([w.a, w.b], [18, 21]);
  // each state is read once
  assert.equal(h.api.calls.filter((c) => c.path === "/v1/objects/o1?at=18").length, 1);
});

test("an old state opens as it was; an error answer is shown with its hint", async () => {
  const h = history({ "GET /v1/objects/o1?at=21": { status: 404, body: { error_id: "rights.denied", description: "not allowed or not found", hint: "ask for read" } } });
  await settle(); await settle();
  const s = await h.open(18);
  assert.equal(s.state._version, 18);
  assert.ok(h.textContent.includes("ACME"));
  await h.open(21);
  assert.ok(h.textContent.includes("ask for read"));
});

test("the newest version is the current one, with what changed in it; a stale answer does not overwrite", async () => {
  const h = history({ "GET /v1/objects/o1/versions?newest=true": { body: [
    { version: 30, at: "2026-11-29T19:40:00Z", account: "acc", kinds: ["reference"] }, { version: 29, at: "2026-11-29T19:39:00Z", kinds: ["hidden"] },
    { version: 21, at: "2026-11-29T19:31:00Z", account: "acc", kinds: ["attributes", "text"] }] } });
  await settle(); await settle();
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(h).includes("30 (current)"));
  assert.ok(!text(h).includes("21 (current)"));
  assert.ok(text(h).includes("references") && text(h).includes("not visible to you") && text(h).includes("attributes, texts"));
  assert.ok(!h.api.calls.some((c) => c.path === "/v1/objects/o1"), "the list alone names the current version");
  // a slow open of another object's version must not replace the newer view
  let release;
  h.api = fakeApi({ "GET /v1/objects/o1?at=18": () => new Promise((r) => (release = () => r({ body: v18 }))), "GET /v1/objects/o1?at=21": { body: v21 } });
  const slow = h.open(18);
  await h.open(21);
  release();
  assert.equal(await slow, null);
  assert.equal(h.view.version, 21);
});

test("an error while loading is not shown as an empty history", async () => {
  const h = history({ "GET /v1/objects/o1/versions?newest=true": { status: 404, body: { error_id: "rights.denied", description: "not allowed or not found" } } });
  await settle(); await settle();
  assert.ok(h.textContent.includes("not allowed or not found"));
  assert.ok(!h.textContent.includes("No versions."));
});

test("more versions: first of the page read, then the server's next page", async () => {
  const page = (from, n) => Array.from({ length: n }, (_, i) => ({ version: from - i, at: null, account: null, kinds: ["attributes"] }));
  const h = history({
    "GET /v1/objects/o1/versions?newest=true": { body: page(120, 100), headers: { "I3cm-Next": "21" } },
    "GET /v1/objects/o1/versions?newest=true&after=21": { body: page(20, 20) },
  });
  h.pageSize = 60;
  await settle(); await settle();
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(h).includes("100+ versions"));
  const rows = () => (h.querySelector(".vh-list")?.children?.[1]?.children ?? []).length;
  assert.equal(rows(), 60);
  await h.more();
  assert.equal(rows(), 100);
  assert.ok(!h.api.calls.some((c) => c.path.includes("after=")), "the page read is shown first");
  await h.more();
  assert.ok(h.api.calls.some((c) => c.path === "/v1/objects/o1/versions?newest=true&after=21"));
  assert.equal(rows(), 120);
  assert.ok(text(h).includes("120 versions") && !text(h).includes("120+"));
  const oldest = h.querySelector(".vh-list").children[1].children.at(-1);
  assert.equal(oldest.getAttribute("data-version"), "1");
});

test("a failed next page is shown and a retry clears it; overlapping pages are merged once; unknown kinds stay text", async () => {
  const page = (from, n) => Array.from({ length: n }, (_, i) => ({ version: from - i, at: null, account: null, kinds: ["constructor"] }));
  let fail = true;
  const h = history({
    "GET /v1/objects/o1/versions?newest=true": { body: page(30, 10), headers: { "I3cm-Next": "21" } },
    // the next page overlaps the first by one version
    "GET /v1/objects/o1/versions?newest=true&after=21": () => (fail ? { status: 500, body: { error_id: "internal", description: "try again" } } : { body: page(21, 21), headers: { "I3cm-Next": "" } }),
  });
  h.pageSize = 10;
  await settle(); await settle();
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(text(h).includes("constructor"), "a kind the page does not know is shown as it is");
  await h.more();
  assert.ok(text(h).includes("try again"));
  fail = false;
  await h.more();
  assert.ok(!text(h).includes("try again"), "the error of the failed try is gone");
  const versions = (h.querySelector(".vh-list")?.children?.[1]?.children ?? []).map((r) => r.getAttribute("data-version"));
  assert.equal(new Set(versions).size, versions.length, "no version twice");
  assert.ok(text(h).includes("30 versions") && !text(h).includes("+"), "an empty I3cm-Next is the end");
});

test("choosing a version dispatches version-open and opens it; with selectOnly it only dispatches", async () => {
  const h = history();
  await settle(); await settle();
  const seen = [];
  h.addEventListener("version-open", (ev) => seen.push(ev));
  const s = await h.choose(18);
  assert.equal(s.state._version, 18, "without selectOnly the old state opens as before");
  assert.equal(seen.length, 1);
  assert.deepEqual(seen[0].detail, { version: 18 });
  assert.ok(seen[0].bubbles && seen[0].composed);

  const g = history();
  g.selectOnly = true;
  assert.equal(g.selectOnly, true);
  assert.equal(g.getAttribute("select-only"), "");
  await settle(); await settle();
  const got = [];
  g.addEventListener("version-open", (ev) => got.push(ev.detail.version));
  assert.equal(await g.choose(21), null);
  assert.deepEqual(got, [21]);
  assert.equal(g.view, null, "nothing opened");
  assert.ok(!g.api.calls.some((c) => c.path.includes("?at=")), "no old state read");
  const text = (e) => (e?.children ?? []).map((x) => (typeof x === "string" ? x : x?.children?.length ? text(x) : x?.textContent ?? "")).join("");
  assert.ok(!text(g).includes("Compare A with B") && !text(g).includes("Changes"), "no comparison controls");
  const row = g.querySelector(".vh-list").children[1].children.find((r) => r.getAttribute("data-version") === "21");
  assert.equal(row.getAttribute("class"), "vh-open");
  assert.ok(row.querySelectorAll("span").some((x) => x.getAttribute("class") === "sr-only" && x.textContent.includes("(selected)")), "the chosen row says so to screen readers");
  const other = g.querySelector(".vh-list").children[1].children.find((r) => r.getAttribute("data-version") === "18");
  assert.ok(!other.querySelectorAll("span").some((x) => x.getAttribute("class") === "sr-only"));
  assert.equal(other.querySelector("fluent-button").getAttribute("aria-label"), "Show version 18");
  assert.equal(other.querySelector("fluent-button").getAttribute("aria-pressed"), "false");
  // open, compare and mark do nothing in this mode
  assert.equal(await g.open(18), null);
  assert.equal(await g.compare(18, 21), null);
  g.mark("a", 21);
  assert.equal(g.view, null);
  assert.ok(!g.api.calls.some((c) => c.path.includes("?at=")), "still no old state read");
  // the attribute switches it as well
  const k = history();
  k.attributeChangedCallback("select-only", null, "");
  assert.equal(k.selectOnly, true);
});

test("the kind frozen has a label", async () => {
  const h = history({ "GET /v1/objects/o1/versions?newest=true": { body: [{ version: 5, at: null, account: null, kinds: ["frozen"] }] } });
  await settle(); await settle();
  assert.equal(h.querySelector(".vh-kinds").textContent, "frozen");
});

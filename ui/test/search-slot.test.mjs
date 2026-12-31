// The search slot: when it asks, debounce, cancelling and late answers, the hit count, Escape, and
// the element <base-search-slot>.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { installDom, settle } from "../lib/testing.js";
import { queryable, searchAsYouType, hitCount, escapeAction, SLOT_MIN, HEADER_MIN, SLOT_DELAY,
  slotParams, withSlot, probeVerdict, listSearch, forgetListSearch, aborted, PROBE_PATH, fold, matchesLoaded, loadedFilter, loadedCount } from "../lib/search-slot.js";
import { ApiError } from "../lib/api-error.js";
import { NetworkError } from "../lib/failure.js";

/** A timer the test runs by hand. */
function handTimer() {
  const q = new Map();
  let id = 0;
  return {
    set: (f, ms) => { q.set(++id, { f, ms }); return id; },
    clear: (h) => { q.delete(h); },
    run() { const due = [...q.values()]; q.clear(); for (const x of due) x.f(); },
    get waiting() { return [...q.values()].map((x) => x.ms); },
  };
}
/** A fetch whose answers the test releases one by one, in any order; it records the signals. */
function heldFetch() {
  const held = new Map();
  const fetch = (text, signal) => new Promise((resolve, reject) => {
    held.set(text, { signal, answer: resolve, fail: reject });
  });
  return { fetch, held };
}

test("a text is asked from 2 characters, trimmed; the header waits for 3", () => {
  assert.deepEqual([SLOT_MIN, HEADER_MIN, SLOT_DELAY], [2, 3, 150]);
  assert.equal(queryable(""), false);
  assert.equal(queryable("a"), false);
  assert.equal(queryable(" a  "), false, "spaces do not count");
  assert.equal(queryable("ab"), true);
  assert.equal(queryable("ab", HEADER_MIN), false);
  assert.equal(queryable("abc", HEADER_MIN), true);
  assert.equal(queryable("😀😀"), true, "characters, not UTF-16 units");
  assert.equal(queryable("😀", 2), false);
  assert.equal(queryable(null), false);
});

test("the hit count: one, many, more than n, none with the text", () => {
  assert.equal(hitCount({ n: 1 }), "1 hit");
  assert.equal(hitCount({ n: 7 }), "7 hits");
  assert.equal(hitCount({ n: 20, more: true }), "More than 20 hits");
  assert.equal(hitCount({ n: 0, q: " zuc " }), "No hits for “zuc”");
  assert.equal(hitCount({ n: 0, more: true, q: "zuc" }), "No hits so far; “Load more” reads on", "none yet, but the list goes on");
  assert.equal(hitCount({ n: 37, shown: 8 }), "8 of 37 hits", "fewer offered than found");
  assert.equal(hitCount({ n: 10000, more: true, shown: 8 }), "8 of more than 10000 hits");
  assert.equal(hitCount({ n: 8, shown: 8 }), "8 hits", "all offered");
  const de = { "{n} hits": "{n} Treffer", "1 hit": "1 Treffer", "More than {n} hits": "Mehr als {n} Treffer", "No hits for “{q}”": "Keine Treffer für „{q}“" };
  const T = (s) => de[s] ?? s;
  assert.equal(hitCount({ n: 3 }, T), "3 Treffer");
  assert.equal(hitCount({ n: 50, more: true }, T), "Mehr als 50 Treffer");
  assert.equal(hitCount({ n: 0, q: "x" }, T), "Keine Treffer für „x“");
});

test("Escape clears a text and leaves an empty slot", () => {
  assert.equal(escapeAction("ab"), "clear");
  assert.equal(escapeAction(" "), "clear", "even spaces are cleared first");
  assert.equal(escapeAction(""), "leave");
  assert.equal(escapeAction(null), "leave");
});

test("typing waits for the delay after the last key press, then asks once with the trimmed text", async () => {
  const timer = handTimer(), asked = [], got = [];
  const c = searchAsYouType({ timer, fetch: async (text, signal) => { asked.push([text, signal instanceof AbortSignal]); return { items: [text] }; },
    onresult: (r, text) => got.push([r.items, text]) });
  c.input("g"); c.input("ga"); c.input("gar ");
  assert.deepEqual(timer.waiting, [150], "one request waits, the earlier ones were dropped");
  assert.deepEqual(asked, []);
  timer.run();
  await settle();
  assert.deepEqual(asked, [["gar", true]]);
  assert.deepEqual(got, [[["gar"], "gar"]]);
  c.input("gar  ");
  assert.deepEqual(timer.waiting, [], "the same text is not asked again");
  c.delay = 0;
  c.input("garden");
  assert.deepEqual(timer.waiting, [0], "the delay can be changed");
});

test("a new request aborts the one running; a late answer is dropped", async () => {
  const timer = handTimer(), { fetch, held } = heldFetch(), got = [], errors = [];
  const c = searchAsYouType({ timer, fetch, onresult: (r, t) => got.push([r, t]), onerror: (e) => errors.push(e) });
  c.input("old"); timer.run();
  await settle();
  c.input("new"); timer.run();
  await settle();
  assert.equal(held.get("old").signal.aborted, true);
  assert.equal(held.get("new").signal.aborted, false);
  assert.equal(c.busy, true);
  held.get("new").answer("N");
  await settle();
  held.get("old").answer("O");
  held.get("old").fail(Object.assign(new Error("aborted"), { name: "AbortError" }));
  await settle();
  assert.deepEqual(got, [["N", "new"]]);
  assert.deepEqual(errors, [], "an abort is no error");
  assert.equal(c.busy, false);
});

test("errors are reported for the current text only; the text can be asked again after one", async () => {
  const timer = handTimer(), { fetch, held } = heldFetch(), errors = [];
  const c = searchAsYouType({ timer, fetch, onerror: (e, t) => errors.push([e.status, t]) });
  c.input("ab"); timer.run();
  await settle();
  held.get("ab").fail({ status: 503 });
  await settle();
  assert.deepEqual(errors, [[503, "ab"]]);
  c.input("ab");
  assert.deepEqual(timer.waiting, [150], "after an error the same text is asked again");
});

test("a text too short or empty cancels and clears; cancel drops what is running", async () => {
  const timer = handTimer(), { fetch, held } = heldFetch(), got = [];
  let cleared = 0, started = [];
  const c = searchAsYouType({ timer, fetch, onstart: (t) => started.push(t), onresult: (r) => got.push(r), onclear: () => cleared++ });
  c.input("a");
  assert.equal(cleared, 1, "a text too short always shows everything");
  assert.deepEqual(timer.waiting, []);
  c.input("ab"); timer.run();
  await settle();
  c.input("a");
  assert.equal(cleared, 2);
  assert.equal(held.get("ab").signal.aborted, true);
  held.get("ab").answer("late");
  await settle();
  assert.deepEqual(got, [], "the answer of a cleared text is dropped");
  c.input("");
  assert.equal(cleared, 3, "an empty slot always shows everything again");
  c.input("xy");
  c.cancel();
  timer.run();
  assert.deepEqual(started, ["ab"], "a cancelled request does not start");
  c.run("now");
  assert.deepEqual(started, ["ab", "now"], "run asks at once");
  c.cancel();
});

test("an abort of the request still current is no error, nor a result", async () => {
  const timer = handTimer(), errors = [], got = [];
  const c = searchAsYouType({ timer, fetch: async () => { throw Object.assign(new Error("aborted"), { name: "AbortError" }); },
    onresult: (r) => got.push(r), onerror: (e) => errors.push(e) });
  c.input("ab"); timer.run();
  await settle();
  assert.deepEqual([errors, got], [[], []]);
  assert.equal(c.busy, false);
  c.input("ab");
  assert.deepEqual(timer.waiting, [150], "the text can be asked again");
});

test("a callback that throws is reported, the promise does not reject", async () => {
  const timer = handTimer(), reported = [];
  const before = globalThis.reportError;
  globalThis.reportError = (e) => reported.push(e.message);
  try {
    const c = searchAsYouType({ timer, fetch: async () => ({}), onresult: () => { throw new Error("boom"); } });
    c.input("ab"); timer.run();
    await settle();
    assert.deepEqual(reported, ["boom"]);
    await c.run("cd");
    assert.deepEqual(reported, ["boom", "boom"]);
  } finally { if (before) globalThis.reportError = before; else delete globalThis.reportError; }
});

// ---- <base-search-slot> ----
installDom();
const { BaseSearchSlot } = await import("../components/search-slot.js");
const slot = (search) => {
  const s = document.connect(document.createElement("base-search-slot"));
  Object.assign(s, { t: (x) => x, delay: 0 });
  if (search) s.search = search;
  return s;
};
const type = (s, v) => { s.input.value = v; s.input.dispatchEvent({ type: "input" }); };
const wait = async () => { await new Promise((r) => setTimeout(r, 5)); await settle(); };

test("the slot: a labelled search input, a live line, its own id", () => {
  const a = slot(), b = slot();
  assert.equal(a.input.getAttribute("type"), "search");
  assert.equal(a.input.getAttribute("placeholder"), "Search…");
  const label = a.querySelector("label");
  assert.equal(label.getAttribute("for"), a.input.getAttribute("id"));
  assert.equal(label.textContent, "Search");
  assert.notEqual(a.input.getAttribute("id"), b.input.getAttribute("id"));
  assert.equal(a.count.getAttribute("role"), "status");
  assert.equal(a.count.getAttribute("aria-live"), "polite");
  const de = document.createElement("base-search-slot");
  de.setAttribute("label", "Search devices");
  de.t = (x) => ({ "Search devices": "Geräte durchsuchen", "Search…": "Suchen…" })[x] ?? x;
  assert.equal(de.querySelector("label").textContent, "Geräte durchsuchen");
  assert.equal(de.input.getAttribute("placeholder"), "Suchen…");
});

test("the slot asks its search while typing and says how many hits there are", async () => {
  const asked = [];
  const s = slot(async (text, signal) => { asked.push([text, !!signal]); return text === "zu" ? { items: [1, 2, 3], more: true } : { items: [] }; });
  const events = [];
  for (const k of ["query", "results", "clear"]) s.addEventListener(k, (ev) => events.push([k, ev.detail]));
  type(s, "z");
  await wait();
  assert.deepEqual(asked, [], "one character is not asked");
  type(s, "zu");
  await wait();
  assert.deepEqual(asked, [["zu", true]]);
  assert.deepEqual(events, [["clear", null], ["query", "zu"], ["results", { text: "zu", items: [1, 2, 3], more: true, total: null }]]);
  assert.equal(s.count.textContent, "More than 3 hits");
  type(s, "zux");
  await wait();
  assert.equal(s.count.textContent, "No hits for “zux”");
  type(s, "z");
  assert.equal(s.count.textContent, "");
  assert.equal(events.at(-1)[0], "clear");
});

test("the slot: Escape clears first, then leaves; an error shows in the line", async () => {
  const s = slot(async () => { throw { status: 503, error_id: "search.unavailable" }; });
  const events = [];
  for (const k of ["clear", "leave"]) s.addEventListener(k, () => events.push(k));
  type(s, "ab");
  await wait();
  assert.equal(s.count.textContent, "The search is not available right now. Try again later.");
  assert.ok(s.count.getAttribute("class").includes("error"));
  s.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault() {} });
  assert.equal(s.value, "");
  assert.deepEqual(events, ["clear"]);
  assert.equal(s.count.textContent, "");
  s.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault() {} });
  assert.deepEqual(events, ["clear", "leave"]);
});

test("the slot without a search reports the text only; setting value asks it", async () => {
  const s = slot();
  const asked = [];
  s.addEventListener("query", (ev) => asked.push(ev.detail));
  s.value = "garden";
  await wait();
  assert.deepEqual(asked, ["garden"]);
  assert.equal(s.count.textContent, "", "no count without a search");
});

test("the slot: Enter asks at once and submits no form; Escape clears without closing a dialog", async () => {
  const asked = [];
  const s = slot(async (text) => { asked.push(text); return { items: [text] }; });
  s.delay = 60000;
  type(s, "ab");
  let prevented = false;
  s.input.dispatchEvent({ type: "keydown", key: "Enter", preventDefault: () => (prevented = true) });
  await settle();
  assert.ok(prevented, "no form is submitted");
  assert.deepEqual(asked, ["ab"], "without waiting for the delay");
  type(s, "a");
  s.input.dispatchEvent({ type: "keydown", key: "Enter", preventDefault() {} });
  await settle();
  assert.deepEqual(asked, ["ab"], "a text too short is not asked");
  type(s, "abc");
  s.input.dispatchEvent({ type: "keydown", key: "Enter", isComposing: true, preventDefault() {} });
  s.input.dispatchEvent({ type: "keydown", key: "Escape", keyCode: 229, preventDefault() {} });
  await settle();
  assert.deepEqual(asked, ["ab"], "keys of an input method are its own");
  assert.equal(s.value, "abc");
  let stopped = 0, prevented2 = 0;
  s.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault: () => prevented2++, stopPropagation: () => stopped++ });
  assert.deepEqual([stopped, prevented2], [1, 1], "the first Escape goes no further");
  s.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault: () => prevented2++, stopPropagation: () => stopped++ });
  assert.deepEqual([stopped, prevented2], [1, 1], "the second one is left to a dialog (its own close)");
});

test("the slot: an error event, report() for a holder that loads itself, min, removal aborts", async () => {
  const failing = slot(async () => { throw { status: 401 }; });
  const errs = [];
  failing.addEventListener("error", (ev) => errs.push([ev.detail.text, ev.detail.error.status]));
  type(failing, "ab");
  await wait();
  assert.deepEqual(errs, [["ab", 401]]);
  const own = slot();
  own.value = "zucchini";
  own.report({ n: 20, more: true });
  assert.equal(own.count.textContent, "More than 20 hits");
  own.report({ n: 0 });
  assert.equal(own.count.textContent, "No hits for “zucchini”");
  const asked = [];
  const three = slot(async (t) => { asked.push(t); return { items: [] }; });
  three.min = 3;
  assert.equal(three.min, 3);
  type(three, "ab");
  await wait();
  assert.deepEqual(asked, []);
  type(three, "abc");
  await wait();
  assert.deepEqual(asked, ["abc"]);
  let signal = null;
  const slow = slot((t, sg) => { signal = sg; return new Promise(() => {}); });
  type(slow, "ab");
  await wait();
  slow.disconnectedCallback();
  await Promise.resolve();
  assert.equal(signal.aborted, false, "moved, not removed: the search goes on");
  slow.isConnected = false;
  slow.disconnectedCallback();
  await Promise.resolve();
  assert.equal(signal.aborted, true);
});

test("the slot: value= asks at once; the live line and the id stay across a new t and new attributes", async () => {
  const asked = [];
  const s = slot(async (t) => { asked.push(t); return { items: [1] }; });
  s.delay = 60000;
  s.value = "garden";
  await settle();
  assert.deepEqual(asked, ["garden"], "without the delay");
  const line = s.count, id = s.input.getAttribute("id");
  assert.equal(line.textContent, "1 hit");
  s.t = (x) => ({ "Search…": "Suchen…" })[x] ?? x;
  assert.equal(s.count, line, "the same live region");
  assert.equal(s.input.getAttribute("id"), id);
  assert.equal(s.value, "garden");
  s.setAttribute("placeholder", "Find a device…");
  s.attributeChangedCallback("placeholder");
  assert.equal(s.input.getAttribute("placeholder"), "Find a device…");
  assert.equal(s.count, line);
});

test("the slot: a value too short clears; label and placeholder change in place", async () => {
  const s = slot(async () => ({ items: [1, 2] }));
  const events = [];
  s.addEventListener("clear", () => events.push("clear"));
  s.value = "garden";
  await settle();
  assert.equal(s.count.textContent, "2 hits");
  s.value = "g";
  assert.deepEqual(events, ["clear"]);
  assert.equal(s.count.textContent, "");
  assert.deepEqual(BaseSearchSlot.observedAttributes, ["label", "placeholder", "loaded"]);
  const input = s.input, label = s.label;
  s.setAttribute("label", "Search devices");
  s.attributeChangedCallback("label");
  assert.equal(s.input, input, "the same field, so the focus stays");
  assert.equal(s.label, label);
  assert.equal(label.textContent, "Search devices");
});

test("every text of the slot has a German entry in the frame", () => {
  const src = ["../components/search-slot.js", "../lib/search-slot.js"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  for (const [, args] of src.matchAll(/\b[Tt]\(([^()]*)\)/g)) for (const [, k] of args.matchAll(/"((?:[^"\\]|\\.)+)"/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\|\| "([^"]+)"\)/g)) keys.add(k);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.ok(keys.size >= 6, `found ${keys.size} texts`);
  const missing = [...keys].filter((k) => !de.includes(`"${k}": "`));
  assert.deepEqual(missing, []);
});

// ---- the search slot of the server's lists ----
test("slotParams: q and prefix from two characters, trimmed; nothing for a short or blank text", () => {
  assert.deepEqual(slotParams("  rechnung mai "), { q: "rechnung mai", prefix: "true" });
  assert.deepEqual(slotParams("ab"), { q: "ab", prefix: "true" });
  assert.deepEqual(slotParams("a"), {});
  assert.deepEqual(slotParams("   "), {});
  assert.deepEqual(slotParams(null), {});
  assert.deepEqual(slotParams("ab", { prefix: false }), { q: "ab" });
  assert.deepEqual(slotParams("abc", { min: 4 }), {});
  assert.deepEqual(slotParams("😀😀"), { q: "😀😀", prefix: "true" }, "code points, as the slot counts");
});

test("withSlot adds q and prefix after the query a path already has", () => {
  assert.equal(withSlot("/v1/rooms/r/objects", "a b"), "/v1/rooms/r/objects?q=a+b&prefix=true");
  assert.equal(withSlot("/v1/types/t%3AT/objects?limit=50", "x&y"), "/v1/types/t%3AT/objects?limit=50&q=x%26y&prefix=true");
  assert.equal(withSlot("/v1/x?", "ab"), "/v1/x?q=ab&prefix=true");
  assert.equal(withSlot("/v1/x?a=1", "a"), "/v1/x?a=1", "too short: the plain list");
});

test("probeVerdict: a refused query string means the lists take q; the list or another refusal means not", () => {
  assert.equal(probeVerdict({ status: 400, error_id: "request.invalid" }), true, "the query string was refused before anything was read");
  assert.equal(probeVerdict(new ApiError(400, { error_id: "request.invalid" })), true);
  assert.equal(probeVerdict({ status: 400, error_id: "query.invalid" }), true);
  assert.equal(probeVerdict({ status: 400, error_id: "type.unknown" }), false, "a server that ignores prefix refuses the unknown type: the status alone never decides");
  assert.equal(probeVerdict({ status: 400, error_id: "type.invalid" }), false, "another refusal: prefix was ignored");
  assert.equal(probeVerdict({ status: 400, error_id: null }), false, "a 400 without an id is not the server's (a proxy)");
  assert.equal(probeVerdict(new ApiError(400, {})), false);
  assert.equal(probeVerdict({ ok: true }), false, "an older server lists and ignores prefix");
  assert.equal(probeVerdict({ status: 404, error_id: "type.unknown" }), false);
  assert.equal(probeVerdict({ status: 403 }), false);
  for (const o of [{ status: 401 }, { status: 503 }, { status: 500 }, { status: 429 }, new NetworkError(new Error("x")), {}, null]) assert.equal(probeVerdict(o), null, JSON.stringify(o));
});

test("listSearch probes once per api and keeps the answer; an unknown answer is asked again", async () => {
  assert.equal(PROBE_PATH.includes("prefix=probe"), true);
  // a kernel that does not name the feature (its version answer without it) is probed
  const version = (features) => ({ ok: true, json: async () => ({ version: "0.13.0", features }) });
  let n = 0;
  const newer = async (path, init) => {
    assert.equal(init.retry, false);
    if (path === "/v1/version") return version(["blockers"]);
    n++; assert.equal(path, PROBE_PATH); throw new ApiError(400, { error_id: "request.invalid" });
  };
  assert.equal(await listSearch(newer), true);
  assert.equal(await listSearch(newer), true);
  assert.equal(n, 1);
  const older = async (path) => path === "/v1/version" ? version(undefined) : ({ ok: true, json: async () => [] });
  assert.equal(await listSearch(older), false);
  let m = 0;
  const flaky = async (path) => {
    if (path === "/v1/version") throw new NetworkError(new Error("offline"));
    m++; if (m === 1) throw new NetworkError(new Error("offline")); throw new ApiError(400, { error_id: "request.invalid" });
  };
  assert.equal(await listSearch(flaky), false, "no answer: not this time");
  assert.equal(await listSearch(flaky), true, "asked again");
  assert.equal(await listSearch(null), false);
});

test("listSearch: a kernel that names list-search in its version is not probed", async () => {
  const asked = [];
  const named = async (path) => { asked.push(path); return { ok: true, json: async () => ({ features: ["list-search"] }) }; };
  assert.equal(await listSearch(named), true);
  assert.equal(await listSearch(named), true);
  assert.deepEqual(asked, ["/v1/version"], "asked once, no probe");
  // a refused or unreadable version answer leaves the probe to decide
  const refused = async (path) => { if (path === "/v1/version") throw new ApiError(503, {}); throw new ApiError(400, { error_id: "request.invalid" }); };
  assert.equal(await listSearch(refused), true);
  const html = async (path) => path === "/v1/version" ? { ok: true, json: async () => { throw new SyntaxError("<html>"); } } : { ok: true, json: async () => [] };
  assert.equal(await listSearch(html), false);
});

test("aborted: an abort, also wrapped as a network error; not other errors", () => {
  const abort = Object.assign(new Error("x"), { name: "AbortError" });
  assert.equal(aborted(abort), true);
  assert.equal(aborted(new NetworkError(abort)), true);
  assert.equal(aborted(new NetworkError(new TypeError("failed"))), false);
  assert.equal(aborted(new ApiError(400, {})), false);
  assert.equal(aborted(null), false);
});

test("the slot counts the rows of a list that knows its total", async () => {
  const s = slot(async () => ({ items: [1, 2], total: 37 }));
  const got = [];
  s.addEventListener("results", (ev) => got.push(ev.detail));
  type(s, "ab");
  await wait();
  assert.equal(s.count.textContent, "37 hits");
  assert.deepEqual(got, [{ text: "ab", items: [1, 2], more: false, total: 37 }]);
});

// ---- a server without the slot: the filter of loaded entries ----
test("fold: lower case without accents", () => {
  assert.equal(fold("Café MÜLLER Straße"), "cafe muller straße");
  assert.equal(fold(null), "");
});

test("matchesLoaded: every word in a shown field, ignoring case and accents; a short text matches all", () => {
  const it = { displayName: "Rechnung Müller", secondary: "acme:Invoice · 12.05.2026", type: "acme:Invoice", id: "zz-hidden" };
  assert.ok(matchesLoaded(it, "rechnung"));
  assert.ok(matchesLoaded(it, "  MULLER  rech "), "words in any order, accents folded");
  assert.ok(matchesLoaded(it, "invoice 2026"), "the secondary line counts");
  assert.ok(!matchesLoaded(it, "rechnung meier"), "every word has to occur");
  assert.ok(!matchesLoaded(it, "zz-hidden"), "fields not shown do not count");
  assert.ok(matchesLoaded(it, "x"), "one character is the plain list, as on the server");
  assert.ok(matchesLoaded(it, "   "));
  assert.ok(!matchesLoaded({ name: "Garten" }, "gar"), "a name a list does not show does not count");
  const row = { displayName: "Order 7", cells: ["Order 7", 42, { amount: "12.50", currency: "EUR" }, { content: "Bemerkung über Lieferung" }, null, ["rot", "grün"]] };
  assert.ok(matchesLoaded(row, "12.50 eur"), "an amount as shown");
  assert.ok(matchesLoaded(row, "uber liefer"), "a text's content");
  assert.ok(matchesLoaded(row, "42"));
  assert.ok(matchesLoaded(row, "grun"));
  assert.ok(!matchesLoaded(row, "null"));
  assert.ok(matchesLoaded({ displayName: "Ab" }, "ab", { min: 3 }) && !matchesLoaded({ displayName: "Ab" }, "abc", { min: 3 }));
});

test("matchesLoaded: a grid row with cells matches only its cells; a list row what the list shows", () => {
  const row = { displayName: "Hidden title", name: "hidden-name", secondary: "hidden line", type: "acme:Order", cells: ["Order 7", "Berlin"] };
  assert.ok(matchesLoaded(row, "berlin"));
  for (const t of ["hidden", "title", "acme", "line"]) assert.ok(!matchesLoaded(row, t), `${t}: not in the cells`);
  const bare = { displayName: "Order 8", secondary: "Köln", cells: [] };
  assert.ok(matchesLoaded(bare, "order") && matchesLoaded(bare, "koln"), "no cells: what a list shows");
  const li = { displayName: "Rechnung", secondary: "acme:Invoice", badge: "Entwurf", name: "rg-17", type: "acme:Invoice", id: "x1" };
  assert.ok(matchesLoaded(li, "rechnung"));
  assert.ok(matchesLoaded(li, "entwurf"), "the badge is shown");
  assert.ok(matchesLoaded(li, "invoice"), "the secondary line is shown");
  assert.ok(!matchesLoaded(li, "rg-17"), "the name is not shown");
  assert.ok(!matchesLoaded({ displayName: "A", type: "acme:Order" }, "order"), "the type alone is not shown");
  assert.ok(matchesLoaded({ displayName: "A", badge: 3 }, "3 a", { min: 1 }), "a number badge");
});

test("loadedFilter: a predicate from 2 characters, null below; loadedCount says how many of the loaded", () => {
  assert.equal(loadedFilter("a"), null);
  assert.equal(loadedFilter(""), null);
  const f = loadedFilter("gar");
  const items = [{ displayName: "Garten" }, { displayName: "Haus" }, { displayName: "Garage" }];
  assert.deepEqual(items.filter(f).map((x) => x.displayName), ["Garten", "Garage"]);
  assert.equal(loadedCount({ n: 2, loaded: 3 }), "2 of 3 loaded entries");
  const de = { "{n} of {loaded} loaded entries": "{n} von {loaded} geladenen Einträgen" };
  assert.equal(loadedCount({ n: 0, loaded: 50 }, (x) => de[x] ?? x), "0 von 50 geladenen Einträgen");
});

test("the slot with `loaded`: a note always shown, its own placeholder, the count of loaded entries", async () => {
  const s = document.createElement("base-search-slot");
  s.setAttribute("loaded", "");
  document.connect(s);
  Object.assign(s, { t: (x) => x, delay: 0 });
  assert.equal(s.note.textContent, "only loaded entries", "before anything is typed");
  assert.equal(s.input.getAttribute("placeholder"), "Filter loaded entries…");
  assert.equal(s.input.getAttribute("aria-describedby"), s.note.getAttribute("id"));
  assert.ok(s.children.includes(s.note));
  assert.equal(s.count.getAttribute("role"), "status");
  const items = [{ displayName: "Garten" }, { displayName: "Haus" }, { displayName: "Garage" }];
  s.search = async (text) => { const f = loadedFilter(text); return { items: items.filter(f), loaded: items.length }; };
  const got = [];
  s.addEventListener("results", (ev) => got.push(ev.detail.items.length));
  type(s, "gar");
  await wait();
  assert.equal(s.count.textContent, "2 of 3 loaded entries");
  assert.deepEqual(got, [2]);
  type(s, "zz");
  await wait();
  assert.equal(s.count.textContent, "0 of 3 loaded entries");
  s.report({ n: 1, loaded: 53 });
  assert.equal(s.count.textContent, "1 of 53 loaded entries", "a further page loaded");
  s.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault() {}, stopPropagation() {} });
  assert.equal(s.value, "");
  assert.equal(s.count.textContent, "");
  assert.equal(s.note.textContent, "only loaded entries", "the note stays");
  const plain = slot();
  assert.equal(plain.note.hidden, true, "without `loaded` the note is hidden");
  assert.equal(plain.input.getAttribute("aria-describedby"), null);
  const field = plain.input, kids = [...plain.children];
  plain.value = "ga";
  plain.setAttribute("loaded", "");
  plain.attributeChangedCallback("loaded", null, "");
  assert.equal(plain.input, field, "the field stays (and with it the focus)");
  assert.deepEqual(plain.children, kids, "nothing is replaced");
  assert.equal(plain.value, "ga");
  assert.equal(plain.note.hidden, false, "set later, the note shows");
  assert.equal(plain.note.textContent, "only loaded entries");
  assert.equal(plain.input.getAttribute("aria-describedby"), plain.note.getAttribute("id"));
  assert.equal(plain.input.getAttribute("placeholder"), "Filter loaded entries…");
  plain.note.textContent = "untouched";
  plain.attributeChangedCallback("loaded", "", "");
  assert.equal(plain.note.textContent, "untouched", "the same value changes nothing");
  plain.removeAttribute("loaded");
  plain.attributeChangedCallback("loaded", "", null);
  assert.equal(plain.input, field);
  assert.equal(plain.note.hidden, true, "taken away, the note hides");
  assert.equal(plain.input.getAttribute("aria-describedby"), null);
  assert.equal(plain.input.getAttribute("placeholder"), "Search…");
  const own = document.createElement("base-search-slot");
  own.setAttribute("loaded", ""); own.setAttribute("placeholder", "Filter invoices…");
  document.connect(own);
  assert.equal(own.input.getAttribute("placeholder"), "Filter invoices…");
});

test("the texts of the filter of loaded entries have German entries", () => {
  const de = readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  for (const k of ["only loaded entries", "Filter loaded entries…", "{n} of {loaded} loaded entries"]) assert.ok(de.includes(`"${k}": "`), k);
  assert.ok(de.includes('"only loaded entries": "nur geladene Einträge"'));
});

test("module code gets the filter of loaded entries from the frame's library", async () => {
  const ui = await import("../lib/i3cm-ui.js");
  assert.equal(typeof ui.loadedFilter, "function");
  assert.equal(typeof ui.matchesLoaded, "function");
});

test("the lists' lines under a filter of loaded rows have German entries", () => {
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.ok(frame.includes('"{n} of {m} shown": "{n} von {m} angezeigt"'));
  assert.ok(frame.includes('"No match among the loaded rows.": "'));
  for (const k of ["{n} of {m} shown", "No match among the loaded rows."]) assert.ok(frame.includes(`T("${k}")`), k);
});

test("forgetListSearch: after the end of a session the server is asked anew", async () => {
  const { forgetFeatures } = await import("../lib/features.js");
  let features = [];
  const asked = [];
  const api = async (path) => {
    asked.push(path);
    if (path === "/v1/version") return { ok: true, json: async () => ({ features }) };
    return { ok: true, json: async () => [] };
  };
  assert.equal(await listSearch(api), false, "an older server ignores the probe");
  assert.equal(await listSearch(api), false);
  assert.equal(asked.length, 2, "version and probe, once");
  features = ["list-search"];
  forgetFeatures(api); forgetListSearch(api);
  assert.equal(await listSearch(api), true, "the updated server names the feature");
  assert.deepEqual(asked.slice(2), ["/v1/version"]);
  forgetListSearch(null);
});

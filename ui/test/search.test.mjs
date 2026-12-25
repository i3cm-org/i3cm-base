// The search field and its hits: request, rendering from the default views, empty answers,
// errors, paging, opening an object, keyboard.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "../lib/testing.js";
import { readFileSync } from "node:fs";
import { searchPath, nextMarker, hitView, snippetParts, searchMessage, searchNotes, focusesSearch, searchHref, searchFromHash, showSearchIn } from "../lib/search.js";

const ID = "6223b40d-800c-42c8-9f05-e42eae097b28";
const ID2 = "0e5a3c1b-2d4f-4a6b-8c9d-1e2f3a4b5c6d";
const HIT = {
  id: ID, types: ["wiki:Page"], rank: 0.42, displayName: "Garden", snippet: "The **zucchini** grows fast.", truncated: false,
  defaultViews: [{
    type: "wiki:Page", icon: "/v1/ui/modules/wiki/icons/page.svg", displayName: "Garden (wiki)", description: "A page about *plants*.",
    views: [{ aspect: "wiki:pages", label: "Pages", node: `o:${ID}`, href: `#a=wiki:pages&n=o:${ID}` }, { label: "evil", href: "javascript:alert(1)" }],
    fields: [{ key: "author", label: "Author", value: "Ada" }], provider: null,
  }],
};

test("the request: query trimmed, page size, the marker of the next page", () => {
  assert.equal(searchPath({ q: "  rechnung mai " }), "/v1/search?q=rechnung+mai&limit=20");
  assert.equal(searchPath({ q: "a&b", after: "xyz", limit: 5 }), "/v1/search?q=a%26b&limit=5&after=xyz");
  assert.equal(searchPath({ q: "a", all: true }), "/v1/search?q=a&limit=20&all=true", "all only when asked for");
  assert.equal(searchPath({ q: "gar", limit: 8, prefix: true }), "/v1/search?q=gar&limit=8&prefix=true", "prefix only when asked for");
  assert.equal(searchPath({ q: "gar", limit: 8, prefix: true, views: "declared" }), "/v1/search?q=gar&limit=8&prefix=true&views=declared");
  assert.equal(searchPath({ q: "gar", views: "other" }), "/v1/search?q=gar&limit=20", "only declared is passed on");
  assert.equal(nextMarker(new Map([["i3cm-next", "m2"]])), "m2");
  assert.equal(nextMarker(new Map()), null);
});

test("a hit shows what its default view declares; the hit itself stands in without one", () => {
  const v = hitView(HIT);
  assert.equal(v.title, "Garden (wiki)");
  assert.equal(v.type, "wiki:Page");
  assert.equal(v.icon, "/v1/ui/modules/wiki/icons/page.svg");
  assert.equal(v.href, `#a=_id&n=o:${ID}`);
  assert.deepEqual(v.views, [{ label: "Pages", href: `#a=wiki:pages&n=o:${ID}` }], "only frame addresses become links");
  assert.deepEqual(v.fields, [{ label: "Author", value: "Ada" }]);
  assert.equal(v.room, null, "no room unless the hit names one");
  const bare = hitView({ id: ID2, types: ["dms:Doc"], displayName: "Scan", snippet: "", defaultViews: [] });
  assert.deepEqual([bare.title, bare.type, bare.icon, bare.views.length], ["Scan", "dms:Doc", null, 0]);
  assert.equal(hitView({ id: ID2, roomName: "Finance" }).room, "Finance");
  assert.equal(hitView({ id: ID2, defaultViews: [{ icon: "https://evil/x.svg" }] }).icon, null, "icons only from the API");
  for (const icon of ["/v1/ui/modules/../objects/x", "/v1/ui/modules/wiki/../../objects", "/v1/ui/modules/%2e%2e/objects", "/v1/ui/modules/.%2E/x", "/v1/ui/modules//x", "/v1/ui/modules/a\"),url(\"x",
    "/v1/ui/modules/./x", "/v1/ui/modules/%2e/x", "/v1/ui/modules/%2e./x", "/v1/ui/modules/%2E%2E/x", "/v1/ui/modules/wiki/..", "/v1/ui/modules/wiki/",
    "/v1/ui/modules/..\\x", "/v1/ui/modules/x%2f..%2fy", "/v1/ui/modules/x%5C..%5Cy"])
    assert.equal(hitView({ id: ID2, defaultViews: [{ icon }] }).icon, null, icon);
  for (const icon of ["/v1/ui/modules/wiki/icons/page.v2.svg", "/v1/ui/modules/wiki/icons/..page.svg", "/v1/ui/modules/wiki/icons/a%2eb.svg", "/v1/ui/modules/wiki/icons/a%20b.svg", "/v1/ui/modules/wiki/.../x.svg"])
    assert.equal(hitView({ id: ID2, defaultViews: [{ icon }] }).icon, icon, icon);
  assert.equal(hitView({ id: "not-an-id" }).href, null);
});

test("the snippet marks the matches the server put between **", () => {
  assert.deepEqual(snippetParts("The **zucchini** grows **fast**."), [
    { text: "The ", mark: false }, { text: "zucchini", mark: true }, { text: " grows ", mark: false }, { text: "fast", mark: true }, { text: ".", mark: false },
  ]);
  assert.deepEqual(snippetParts(""), []);
});

test("errors in plain words: not signed in, not allowed (404 rights.denied), unavailable, a refused query with its hint", () => {
  assert.equal(searchMessage({ status: 401 })[0], "Sign in again to search.");
  assert.deepEqual(searchMessage({ status: 404, error_id: "rights.denied", description: "not allowed or not found" }), ["You may not search here.", null]);
  assert.equal(searchMessage({ status: 403 })[0], "You may not search here.");
  assert.equal(searchMessage({ status: 503, error_id: "search.unavailable", description: "no btree_gin" })[0], "The search is not available right now. Try again later.");
  assert.deepEqual(searchMessage({ status: 400, description: "too many words", hint: "use at most 32" }), ["too many words", "use at most 32"]);
  assert.deepEqual(searchMessage({ status: 400, error_id: "search.too_many_terms", description: "too many" }), ["Too many words: a search takes at most 32.", null]);
  assert.deepEqual(searchMessage({ status: 400, error_id: "search.query_too_long" }), ["The search text is too long: at most 1 KiB.", null]);
  assert.deepEqual(searchMessage({ status: 500, message: "boom (500)" }), ["The search failed.", null], "never the English message with its status");
});

test("a warning the frame does not know shows the server's description", () => {
  assert.deepEqual(searchNotes({ warnings: [{ id: "x.new", description: "Something changed.", hint: "Ask later." }] }), [["Something changed. Ask later.", {}]]);
  assert.deepEqual(searchNotes({ warnings: ["x.bare"] }), [["Note from the search: {id}", { id: "x.bare" }]]);
});

test("/ focuses the field only when no field has the focus", () => {
  assert.equal(focusesSearch({ key: "/" }, { localName: "body" }), true);
  assert.equal(focusesSearch({ key: "/" }, { localName: "input" }), false);
  assert.equal(focusesSearch({ key: "/" }, { localName: "textarea" }), false);
  assert.equal(focusesSearch({ key: "/" }, { localName: "fluent-text-input" }), false);
  assert.equal(focusesSearch({ key: "/" }, { localName: "div", isContentEditable: true }), false);
  assert.equal(focusesSearch({ key: "/", ctrlKey: true }, { localName: "body" }), false);
  assert.equal(focusesSearch({ key: "a" }, { localName: "body" }), false);
  for (const tag of ["fluent-select", "fluent-number-field", "fluent-search"]) assert.equal(focusesSearch({ key: "/" }, { localName: tag }), false, tag);
  assert.equal(focusesSearch({ key: "/" }, { localName: "div", getAttribute: (k) => (k === "role" ? "textbox" : null) }), false);
  const host = { localName: "my-editor", shadowRoot: { activeElement: { localName: "textarea" } } };
  assert.equal(focusesSearch({ key: "/" }, host), false, "a field inside a component's shadow root");
});

// ---- components ----
installDom();
await import("../components/search.js");
/** All text below an element (the test DOM keeps textContent of a parent from the time of append). */
const text = (e) => (e?.children ?? []).map((c) => (typeof c === "string" ? c : c?.children?.length ? text(c) : c?.textContent ?? "")).join("");
/** Elements below e whose class list contains cls. */
const all = (e, cls) => { const out = []; const walk = (x) => { for (const c of x?.children ?? []) if (typeof c === "object") { if ((c.getAttribute?.("class") ?? "").split(" ").includes(cls)) out.push(c); walk(c); } }; walk(e); return out; };
const one = (e, cls) => all(e, cls)[0];
const results = (api) => {
  const r = document.createElement("base-search-results");
  Object.assign(r, { api, t: (s) => s, describe: (md) => `[${md}]` });
  return r;
};

test("a query renders its hits from the default views, with snippet and fields", async () => {
  const api = fakeApi({ "GET /v1/search?q=zucchini&limit=20": { body: { hits: [HIT, { id: ID2, types: ["dms:Doc"], displayName: "Scan", snippet: "", defaultViews: [] }], total: 2, ranked: "full", complete: true } } });
  const r = results(api);
  r.query = "zucchini";
  await settle();
  assert.equal(api.calls.length, 1);
  assert.equal(api.calls[0].path, "/v1/search?q=zucchini&limit=20");
  const hits = all(r, "sr-hit");
  assert.equal(hits.length, 2);
  assert.equal(text(one(hits[0], "sr-title")), "Garden (wiki)");
  assert.equal(one(hits[0], "sr-title").getAttribute("href"), `#a=_id&n=o:${ID}`);
  assert.equal(text(one(hits[0], "sr-type")), "wiki:Page");
  assert.equal(text(one(hits[0], "sr-desc")), "[A page about *plants*.]", "the description goes through the description renderer");
  const snippet = one(hits[0], "sr-snippet");
  assert.equal(text(snippet), "The zucchini grows fast.");
  assert.equal(snippet.querySelector("mark").textContent, "zucchini");
  assert.ok(text(one(hits[0], "sr-fields")).includes("Ada"));
  assert.equal(all(one(hits[0], "sr-views"), "link").length, 1);
  assert.equal(text(one(hits[1], "sr-title")), "Scan");
  assert.equal(one(hits[1], "sr-snippet"), undefined);
  assert.equal(text(one(r, "sr-status")), "2 results");
  assert.equal(one(r, "sr-more"), undefined, "no next page, no button");
});

test("an empty result says so", async () => {
  const api = fakeApi({ "GET /v1/search?q=nothing&limit=20": { body: { hits: [], total: 0, ranked: "full", complete: true } } });
  const r = results(api);
  r.query = "nothing";
  await settle();
  assert.equal(all(r, "sr-hit").length, 0);
  const status = one(r, "sr-status");
  assert.ok(text(status).startsWith("No results for “nothing”."));
  assert.ok(text(status).includes("Only types that have a default view are searched."));
  assert.ok(!api.calls[0].path.includes("all="), "the default search leaves all out");
});

test("\"Search all types\" repeats the query with all=true and says so", async () => {
  const api = fakeApi({
    "GET /v1/search?q=vertrag&limit=20": { body: { hits: [], total: 0, complete: true } },
    "GET /v1/search?q=vertrag&limit=20&all=true": { body: { hits: [HIT], total: 1, complete: true } },
  });
  const r = results(api);
  const asked = [];
  r.addEventListener("searchall", (ev) => asked.push(ev.detail));
  r.query = "vertrag";
  await settle();
  one(r, "sr-all").dispatchEvent({ type: "click" });
  await settle();
  assert.equal(api.calls[1].path, "/v1/search?q=vertrag&limit=20&all=true");
  assert.deepEqual(asked, ["vertrag"]);
  assert.equal(all(r, "sr-hit").length, 1);
  assert.equal(r.heading.textContent, "Search results for “vertrag” in all types");
  assert.equal(one(r, "sr-all"), undefined);
});

test("warnings of the answer show as a note above the hits, so an empty result does not read as nothing there", async () => {
  const api = fakeApi({ "GET /v1/search?q=vertrag&limit=20": { body: { hits: [], total: 0, ranked: "full", complete: false, progress: 60, rebuilding: true,
    warnings: [{ id: "search.no_default_view" }, { id: "search.no_default_view" }, { id: "config.fallback", config: "german_compound", used: "german" }, { id: "x.new" }] } } });
  const r = results(api);
  r.query = "vertrag";
  await settle();
  assert.ok(!api.calls[0].path.includes("all="), "the frame searches the types with a default view only");
  const notes = one(r, "sr-notes").children;
  assert.deepEqual(notes.map((n) => n.textContent), [
    "The search index is still being built (60 %); results may be missing.",
    "The search index is being rebuilt; some objects may be missing or out of date.",
    "The types searched have no default view, so their objects are not found.",
    "A language setting of the search is not available; another stands in, so some word forms may not be found.",
    "Note from the search: x.new",
  ]);
  assert.ok(r.children.indexOf(one(r, "sr-notes")) < r.children.indexOf(one(r, "sr-list")), "above the hits");
  assert.ok(text(one(r, "sr-status")).startsWith("No results for “vertrag”."));
  const quiet = results(fakeApi({ "GET /v1/search?q=a&limit=20": { body: { hits: [], total: 0, complete: true } } }));
  quiet.query = "a";
  await settle();
  assert.equal(one(quiet, "sr-notes").children.length, 0, "no warnings, no note");
});

test("an error is shown with its hint; 401 and 403 in plain words", async () => {
  const r = results(fakeApi({ "GET /v1/search?q=a&limit=20": { status: 400, body: { error_id: "search.bad_query", description: "too many words", hint: "use at most 32 words" } } }));
  r.query = "a";
  await settle();
  const err = one(r, "sr-error");
  assert.equal(err.getAttribute("role"), "alert");
  assert.equal(text(err), "too many wordsuse at most 32 words");
  for (const [status, id, msg] of [[401, "auth.not_signed_in", "Sign in again to search."], [404, "rights.denied", "You may not search here."],
    [503, "search.unavailable", "The search is not available right now. Try again later."]]) {
    const x = results(fakeApi({ "GET /v1/search?q=b&limit=20": { status, body: { error_id: id, description: "server words" } } }));
    x.query = "b";
    await settle();
    assert.ok(text(one(x, "sr-error")).startsWith(msg));
    assert.equal(all(x, "sr-hit").length, 0);
  }
});

test("clicking a hit opens the object at its stable address", async () => {
  const r = results(fakeApi({ "GET /v1/search?q=zucchini&limit=20": { body: { hits: [HIT], total: 1 } } }));
  const opened = [];
  r.addEventListener("open", (ev) => opened.push(ev.detail));
  r.query = "zucchini";
  await settle();
  let prevented = false;
  one(r, "sr-title").dispatchEvent({ type: "click", preventDefault: () => (prevented = true) });
  assert.deepEqual(opened, [{ id: ID, href: `#a=_id&n=o:${ID}` }]);
  assert.ok(prevented, "the frame sets the address itself");
  assert.equal(text(one(r, "sr-status")), "1 result");
});

test("more results follow the marker of I3cm-Next", async () => {
  const api = fakeApi({
    "GET /v1/search?q=zucchini&limit=20": { body: { hits: [HIT], totalAtLeast: 10000, ranked: "partial", complete: false, progress: 40 }, headers: { "i3cm-next": "p2" } },
    "GET /v1/search?q=zucchini&limit=20&after=p2": { body: { hits: [{ ...HIT, id: ID2 }], totalAtLeast: 10000 } },
  });
  const r = results(api);
  r.query = "zucchini";
  await settle();
  assert.ok(text(one(r, "sr-status")).startsWith("More than 10000 results"));
  assert.ok(text(one(r, "sr-notes")).includes("40 %"), "a note while the index is built");
  one(r, "sr-more").dispatchEvent({ type: "click" });
  await settle();
  assert.equal(api.calls[1].path, "/v1/search?q=zucchini&limit=20&after=p2");
  assert.equal(all(r, "sr-hit").length, 2);
  assert.equal(one(r, "sr-more"), undefined, "the last page has no marker");
});

test("the field: a labelled search form, Enter searches, Escape clears", async () => {
  const f = document.connect(document.createElement("base-search"));
  f.t = (s) => (s === "Search objects" ? "Objekte durchsuchen" : s);
  const form = f.querySelector("form");
  assert.equal(form.getAttribute("role"), "search");
  const label = f.querySelector("label");
  assert.match(f.input.getAttribute("id"), /^search-q-\d+$/);
  assert.equal(label.getAttribute("for"), f.input.getAttribute("id"));
  assert.equal(label.textContent, "Objekte durchsuchen");
  const asked = [];
  f.addEventListener("query", (ev) => asked.push(ev.detail));
  f.value = "  ";
  form.dispatchEvent({ type: "submit", preventDefault() {} });
  assert.deepEqual(asked, [], "an empty query is not sent");
  f.value = " zucchini ";
  form.dispatchEvent({ type: "submit", preventDefault() {} });
  assert.deepEqual(asked, ["zucchini"]);
  f.input.dispatchEvent({ type: "keydown", key: "Escape", preventDefault() {} });
  assert.equal(f.value, "");
});

/** An api whose answers the test releases one by one, in any order; it records the abort signals. */
function heldApi() {
  const held = new Map();
  const api = (path, init = {}) => new Promise((resolve) => {
    const q = new URL(path, "http://x").searchParams.get("q");
    held.set(q, { signal: init.signal, answer: (body, headers = {}) => resolve({ ok: true, status: 200, headers: new Map(Object.entries(headers)), json: async () => body }) });
  });
  return { api, held };
}

test("a new query cancels the one still running; a late answer of the old query is dropped", async () => {
  const { api, held } = heldApi();
  const r = results(api);
  r.query = "old";
  await settle();
  r.query = "new";
  await settle();
  assert.equal(held.get("old").signal?.aborted, true, "the old request is aborted");
  assert.equal(held.get("new").signal?.aborted, false);
  // out of order: the new answer first, then the old one (an api that ignores the signal)
  held.get("new").answer({ hits: [{ ...HIT, id: ID2, displayName: "New hit", defaultViews: [] }], total: 1 });
  await settle();
  held.get("old").answer({ hits: [HIT, HIT], total: 2 });
  await settle();
  assert.deepEqual(all(r, "sr-title").map(text), ["New hit"]);
  assert.equal(text(one(r, "sr-status")), "1 result");
  assert.equal(r.heading.textContent, "Search results for “new”");
});

test("mark-up in titles, snippets and fields stays text", async () => {
  const xss = "<img src=x onerror=alert(1)>";
  const r = results(fakeApi({ "GET /v1/search?q=x&limit=20": { body: { total: 1, hits: [{
    id: ID, types: ["wiki:Page"], displayName: xss, snippet: `before **${xss}** after`,
    defaultViews: [{ type: "wiki:Page", displayName: xss, description: "", views: [], fields: [{ label: xss, value: xss }] }],
  }] } } }));
  r.query = "x";
  await settle();
  assert.equal(r.querySelectorAll("img").length, 0, "no element made from the text");
  assert.equal(text(one(r, "sr-title")), xss);
  assert.equal(r.querySelector("mark").textContent, xss, "the marked match is text in a <mark>");
  assert.ok(text(one(r, "sr-fields")).includes(xss));
});

test("a failed later page keeps \"More results\" to try again; the first page takes the focus", async () => {
  let fail = true;
  const api = fakeApi({
    "GET /v1/search?q=z&limit=20": { body: { hits: [HIT], total: 2 }, headers: { "i3cm-next": "p2" } },
    "GET /v1/search?q=z&limit=20&after=p2": () => (fail ? { status: 503, body: { error_id: "search.unavailable" } } : { body: { hits: [{ ...HIT, id: ID2 }], total: 2 } }),
  });
  const r = results(api);
  let focused = 0;
  r.query = "z";
  r.heading.focus = () => focused++;
  await settle();
  assert.equal(focused, 1, "after a search the focus moves to the results heading");
  one(r, "sr-more").dispatchEvent({ type: "click" });
  await settle();
  assert.ok(text(one(r, "sr-error")).startsWith("The search is not available right now."));
  assert.ok(one(r, "sr-more"), "the button stays");
  assert.equal(all(r, "sr-hit").length, 1, "the hits shown stay");
  fail = false;
  one(r, "sr-more").dispatchEvent({ type: "click" });
  await settle();
  assert.equal(api.calls.at(-1).path, "/v1/search?q=z&limit=20&after=p2", "the same page again");
  assert.equal(all(r, "sr-hit").length, 2);
  assert.equal(one(r, "sr-error"), undefined);
  assert.equal(focused, 1, "a later page leaves the focus where it is");
});

test("one live region for the element's life; a hit without an object id is not a link", async () => {
  const api = fakeApi({
    "GET /v1/search?q=a&limit=20": { body: { hits: [{ id: "broken", displayName: "No id" }], total: 1 } },
    "GET /v1/search?q=b&limit=20": { body: { hits: [], total: 0 } },
  });
  const r = results(api);
  r.query = "a";
  await settle();
  const region = one(r, "sr-status");
  assert.equal(region.getAttribute("role"), "status");
  assert.equal(one(r, "sr-title").localName, "span");
  r.query = "b";
  await settle();
  assert.equal(one(r, "sr-status"), region, "the same element");
});

test("the frame's search page: address, Back from an object, all types", async () => {
  const api = fakeApi({ "GET /v1/search?q=zucchini&limit=20": { body: { hits: [HIT], total: 1 } }, "GET /v1/search?q=zucchini&limit=20&all=true": { body: { hits: [HIT], total: 1 } } });
  const res = results(api);
  const loc = { hash: "" }, entries = [];
  const hist = { pushState: (_, __, h) => { entries.push(["push", h]); loc.hash = h; }, replaceState: (_, __, h) => { entries.push(["replace", h]); loc.hash = h; } };
  const page = document.createElement("div"), main = { hidden: false }, field = { value: "" };
  const parts = { page, main, field, results: res, loc, hist };
  page.hidden = true;
  // Enter in the field: a new history entry
  showSearchIn(parts, "zucchini");
  await settle();
  assert.deepEqual(entries, [["push", "#s=zucchini"]]);
  assert.deepEqual([main.hidden, page.hidden, page.children[0]], [true, false, res]);
  assert.equal(field.value, "zucchini");
  assert.equal(all(res, "sr-hit").length, 1);
  // a hit opens its object (the frame sets the address), then Back returns to the address of the hits
  res.addEventListener("open", (ev) => { loc.hash = ev.detail.href; main.hidden = false; page.hidden = true; field.value = ""; });
  one(res, "sr-title").dispatchEvent({ type: "click", preventDefault() {} });
  assert.equal(loc.hash, `#a=_id&n=o:${ID}`);
  loc.hash = "#s=zucchini";
  const back = searchFromHash(loc.hash);
  showSearchIn(parts, back.query, { keep: true, all: back.all });
  await settle();
  assert.equal(entries.length, 1, "Back adds no entry");
  assert.deepEqual([main.hidden, page.hidden, field.value, page.children.length], [true, false, "zucchini", 1]);
  assert.equal(api.calls.length, 2, "the hits are asked again");
  // an address of all types
  assert.deepEqual(searchFromHash(searchHref("zucchini", true)), { query: "zucchini", all: true });
  assert.equal(searchFromHash("#s=%20"), null);
  assert.equal(searchFromHash("#a=_id&n=o:x"), null);
  showSearchIn(parts, "zucchini", { keep: true, all: true });
  await settle();
  assert.deepEqual(entries.at(-1), ["replace", "#s=zucchini&all=1"]);
  assert.equal(api.calls.at(-1).path, "/v1/search?q=zucchini&limit=20&all=true");
});

// ---- suggestions of the header field ----
const field = (api) => {
  const f = document.connect(document.createElement("base-search"));
  Object.assign(f, { t: (s) => s, delay: 0 });
  if (api) f.api = api;
  return f;
};
const typeIn = (f, v) => { f.input.value = v; f.input.dispatchEvent({ type: "input" }); };
const press = (f, key, more = {}) => { let prevented = false; f.input.dispatchEvent({ type: "keydown", key, preventDefault: () => (prevented = true), ...more }); return prevented; };
const pause = async () => { await new Promise((r) => setTimeout(r, 5)); await settle(); };
const SUGGEST = "GET /v1/search?q=gar&limit=8&prefix=true&views=declared";
const TWO = { hits: [HIT, { id: ID2, types: ["dms:Doc"], displayName: "Garage", defaultViews: [] }], total: 2 };
const listId = (f) => f.list.getAttribute("id");

test("suggestions: from 3 characters, a prefix search of 8 with declared views, as an ARIA combobox", async () => {
  const api = fakeApi({ [SUGGEST]: { body: { hits: [HIT, { id: ID2, types: ["dms:Doc"], displayName: "Garage", roomName: "Finance", defaultViews: [] }, { id: "broken", displayName: "No id" }], total: 3 } } });
  const f = field(api);
  const input = f.input;
  assert.equal(input.getAttribute("type"), "text", "a combobox is no search input");
  assert.equal(input.getAttribute("enterkeyhint"), "search");
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(input.getAttribute("aria-expanded"), "false");
  assert.match(listId(f), /^search-suggest-\d+$/);
  assert.equal(input.getAttribute("aria-controls"), listId(f));
  assert.equal(f.list.getAttribute("role"), "listbox");
  assert.notEqual(listId(field(api)), listId(f), "each field has its own ids");
  typeIn(f, "ga");
  await pause();
  assert.equal(api.calls.length, 0, "two characters are not enough in the header");
  typeIn(f, "gar");
  await pause();
  assert.deepEqual(api.calls.map((c) => c.path), ["/v1/search?q=gar&limit=8&prefix=true&views=declared"]);
  assert.equal(f.pop.hidden, false);
  assert.equal(input.getAttribute("aria-expanded"), "true");
  const opts = f.list.children;
  assert.equal(opts.length, 2, "a hit that cannot be opened is no suggestion");
  assert.deepEqual(opts.map((o) => [o.getAttribute("role"), o.getAttribute("id")]), [["option", `${listId(f)}-0`], ["option", `${listId(f)}-1`]]);
  assert.equal(text(one(opts[0], "sb-title")), "Garden (wiki)");
  assert.equal(text(one(opts[0], "sb-type")), "wiki:Page");
  assert.equal(text(one(opts[1], "sb-room")), "Finance");
  assert.equal(opts[0].getAttribute("aria-label"), "Garden (wiki), wiki:Page");
  assert.equal(opts[1].getAttribute("aria-label"), "Garage, dms:Doc, Finance");
  assert.equal(f.status.textContent, "2 of 3 hits", "fewer offered than found");
});

test("suggestions: no api, no combobox; the request is not repeated after a 503", async () => {
  const plain = field();
  assert.equal(plain.input.getAttribute("role"), null);
  assert.equal(plain.input.getAttribute("aria-expanded"), null);
  const inits = [];
  const api = async (path, init) => { inits.push(init); return { json: async () => ({ hits: [], total: 0 }) }; };
  plain.api = api;
  assert.equal(plain.input.getAttribute("role"), "combobox", "setting the api makes it one");
  typeIn(plain, "gar");
  await pause();
  assert.equal(inits[0].retry, false);
  assert.ok(inits[0].signal);
});

test("suggestions: arrow keys move, Enter opens the highlighted one, Enter without one searches", async () => {
  const api = fakeApi({ [SUGGEST]: { body: TWO } });
  const f = field(api);
  const opened = [], asked = [];
  f.addEventListener("open", (ev) => opened.push(ev.detail));
  f.addEventListener("query", (ev) => asked.push(ev.detail));
  typeIn(f, "gar");
  await pause();
  assert.equal(press(f, "ArrowDown"), true);
  assert.equal(f.input.getAttribute("aria-activedescendant"), `${listId(f)}-0`);
  assert.equal(f.list.children[0].getAttribute("aria-selected"), "true");
  press(f, "ArrowDown");
  assert.equal(f.input.getAttribute("aria-activedescendant"), `${listId(f)}-1`);
  assert.equal(f.list.children[0].getAttribute("aria-selected"), "false");
  press(f, "ArrowDown");
  assert.equal(f.input.getAttribute("aria-activedescendant"), `${listId(f)}-0`, "the list wraps");
  press(f, "ArrowUp");
  assert.equal(f.input.getAttribute("aria-activedescendant"), `${listId(f)}-1`);
  assert.equal(press(f, "Enter", { isComposing: true }), false, "Enter of an input method is its own");
  assert.deepEqual(opened, []);
  assert.equal(press(f, "Enter"), true, "Enter on a suggestion does not submit the form");
  assert.deepEqual(opened, [{ id: ID2, href: `#a=_id&n=o:${ID2}` }]);
  assert.equal(f.pop.hidden, true);
  assert.equal(f.input.getAttribute("aria-expanded"), "false");
  assert.equal(f.input.getAttribute("aria-activedescendant"), null);
  assert.equal(press(f, "ArrowDown"), false, "the suggestions chosen from are gone");
  // again, without highlighting: Enter submits the form as before
  typeIn(f, "garden");
  typeIn(f, "gar");
  await pause();
  assert.equal(press(f, "Enter"), false);
  f.form.dispatchEvent({ type: "submit", preventDefault() {} });
  assert.deepEqual(asked, ["gar"]);
  assert.equal(f.pop.hidden, true, "searching closes the suggestions");
  assert.equal(press(f, "ArrowDown"), false, "and forgets them");
  // a click on a suggestion opens it too; a mousedown anywhere in the list keeps the focus
  typeIn(f, "garden"); typeIn(f, "gar");
  await pause();
  let kept = false;
  f.pop.dispatchEvent({ type: "mousedown", preventDefault: () => (kept = true) });
  f.list.children[0].dispatchEvent({ type: "click" });
  assert.ok(kept, "the field keeps the focus");
  assert.deepEqual(opened.at(-1), { id: ID, href: `#a=_id&n=o:${ID}` });
});

test("suggestions: typing resets the highlight; value= forgets them", async () => {
  const api = fakeApi({ [SUGGEST]: { body: TWO }, "GET /v1/search?q=garx&limit=8&prefix=true&views=declared": { body: TWO } });
  const f = field(api);
  typeIn(f, "gar");
  await pause();
  press(f, "ArrowDown");
  assert.equal(f.input.getAttribute("aria-activedescendant"), `${listId(f)}-0`);
  typeIn(f, "garx");
  assert.equal(f.input.getAttribute("aria-activedescendant"), null, "a new key press drops the highlight");
  assert.equal(f.list.children[0].getAttribute("aria-selected"), "false");
  let opened = 0;
  f.addEventListener("open", () => opened++);
  assert.equal(press(f, "Enter"), false, "Enter after typing searches, it opens nothing");
  assert.equal(opened, 0);
  await pause();
  f.value = "garden";
  assert.equal(f.pop.hidden, true);
  assert.equal(press(f, "ArrowDown"), false, "the suggestions of another text are gone");
  assert.equal(f.status.textContent, "", "the live line is cleared");
});

test("suggestions: Escape closes them and clears, a second Escape leaves; no hits say so", async () => {
  const api = fakeApi({ [SUGGEST]: { body: { hits: [HIT], total: 1 } }, "GET /v1/search?q=xyz&limit=8&prefix=true&views=declared": { body: { hits: [], total: 0 } } });
  const f = field(api);
  let blurred = 0;
  f.input.blur = () => blurred++;
  typeIn(f, "gar");
  await pause();
  assert.equal(f.pop.hidden, false);
  assert.equal(press(f, "Escape", { keyCode: 229 }), false, "Escape of an input method is its own");
  assert.equal(f.pop.hidden, false);
  press(f, "Escape");
  assert.deepEqual([f.pop.hidden, f.value, blurred], [true, "", 0]);
  assert.equal(press(f, "ArrowDown"), false, "Escape forgets the suggestions");
  press(f, "Escape");
  assert.equal(blurred, 1);
  typeIn(f, "xyz");
  await pause();
  assert.equal(f.pop.hidden, false);
  assert.equal(f.input.getAttribute("aria-expanded"), "false", "an empty listbox is not expanded");
  assert.equal(f.note.textContent, "No hits for “xyz”");
});

test("suggestions: leaving the field closes them and cancels the request; they stay for a return", async () => {
  const { api, held } = heldApi();
  const f = field(api);
  typeIn(f, "gar");
  await pause();
  f.input.dispatchEvent({ type: "blur" });
  assert.equal(held.get("gar").signal?.aborted, true, "the request is aborted");
  held.get("gar").answer({ hits: [HIT], total: 1 });
  await settle();
  assert.equal(f.pop.hidden, true, "a late answer opens nothing");
  // an answer that arrives while the focus is elsewhere opens nothing either
  let focused = false;
  f.input.matches = (sel) => sel === ":focus" && focused;
  {
    typeIn(f, "garden");
    await pause();
    held.get("garden").answer({ hits: [HIT], total: 1 });
    await settle();
    assert.equal(f.pop.hidden, true);
    focused = true;
    typeIn(f, "gard");
    await pause();
    held.get("gard").answer({ hits: [HIT], total: 1 });
    await settle();
    assert.equal(f.pop.hidden, false);
    f.input.dispatchEvent({ type: "blur" });
    assert.equal(f.pop.hidden, true);
    assert.equal(press(f, "ArrowDown"), true, "back in the field, the arrow keys show them again");
    assert.equal(f.pop.hidden, false);
  }
  // back in the field, a text too short forgets them: nothing stale to open
  const asked = [];
  f.addEventListener("query", (ev) => asked.push(ev.detail));
  typeIn(f, "ga");
  assert.equal(f.pop.hidden, true);
  assert.equal(press(f, "ArrowDown"), false, "nothing to highlight");
  assert.equal(f.input.getAttribute("aria-activedescendant"), null);
  assert.equal(press(f, "Enter"), false);
  f.form.dispatchEvent({ type: "submit", preventDefault() {} });
  assert.deepEqual(asked, ["ga"], "Enter searches");
});

test("suggestions: leaving the field during the delay asks nothing; removing the api stops them", async () => {
  const api = fakeApi({ [SUGGEST]: { body: TWO } });
  const f = field(api);
  f.delay = 60000;
  typeIn(f, "gar");
  f.input.dispatchEvent({ type: "blur" });
  await pause();
  assert.equal(api.calls.length, 0, "the waiting request is dropped");
  f.delay = 0;
  typeIn(f, "garx"); typeIn(f, "gar");
  await pause();
  assert.equal(f.pop.hidden, false);
  f.api = null;
  assert.equal(f.pop.hidden, true, "closed first");
  assert.equal(press(f, "ArrowDown"), false, "and forgotten");
  for (const k of ["role", "aria-expanded", "aria-controls", "aria-autocomplete", "aria-activedescendant"]) assert.equal(f.input.getAttribute(k), null, k);
  const { api: slow, held } = heldApi();
  const g = field(slow);
  typeIn(g, "gar");
  await pause();
  g.api = null;
  assert.equal(held.get("gar").signal?.aborted, true, "the running request is cancelled");
});

test("suggestions: an error is quiet, many hits read as more than n, removing the field aborts", async () => {
  const api = fakeApi({
    [SUGGEST]: { status: 503, body: { error_id: "search.unavailable" } },
    "GET /v1/search?q=gard&limit=8&prefix=true&views=declared": { body: { hits: [HIT], totalAtLeast: 10000 } },
  });
  const f = field(api);
  typeIn(f, "gar");
  await pause();
  assert.equal(f.pop.hidden, true);
  assert.equal(all(f, "error").length, 0, "no error shown while typing");
  typeIn(f, "gard");
  await pause();
  assert.equal(f.status.textContent, "1 of more than 10000 hits");
  const { api: slow, held } = heldApi();
  const g = field(slow);
  typeIn(g, "gar");
  await pause();
  g.disconnectedCallback();
  assert.equal(held.get("gar").signal?.aborted, true);
});

test("suggestions: a late answer is dropped, Enter during the delay asks nothing, no api means none", async () => {
  const { api, held } = heldApi();
  const f = field(api);
  typeIn(f, "gar");
  await pause();
  typeIn(f, "garden");
  await pause();
  assert.equal(held.get("gar").signal?.aborted, true);
  held.get("garden").answer({ hits: [{ ...HIT, id: ID2, displayName: "New", defaultViews: [] }], total: 1 });
  await settle();
  held.get("gar").answer({ hits: [HIT, HIT], total: 2 });
  await settle();
  assert.deepEqual(f.list.children.map((o) => text(one(o, "sb-title"))), ["New"]);
  // the answer of a text already searched with Enter does not open the list again
  typeIn(f, "garde");
  await pause();
  f.form.dispatchEvent({ type: "submit", preventDefault() {} });
  held.get("garde").answer({ hits: [HIT], total: 1 });
  await settle();
  assert.equal(f.pop.hidden, true);
  // Enter before the delay is over: the search runs, the suggestion is never asked
  const wait = fakeApi({});
  const w = field(wait);
  w.delay = 60000;
  const asked = [];
  w.addEventListener("query", (ev) => asked.push(ev.detail));
  typeIn(w, "garden");
  w.form.dispatchEvent({ type: "submit", preventDefault() {} });
  await pause();
  assert.deepEqual(asked, ["garden"]);
  assert.equal(wait.calls.length, 0);
  // the frame's value setter (the address of the hits) asks nothing
  const quiet = fakeApi({});
  const g = field(quiet);
  g.value = "garden";
  await pause();
  assert.equal(quiet.calls.length, 0);
  const none = field();
  typeIn(none, "garden");
  await pause();
  assert.equal(none.pop.hidden, true, "without an api the field behaves as before");
});

test("every text of the search has a German entry in the frame", () => {
  const src = ["../components/search.js", "../lib/search.js"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
  const keys = new Set();
  for (const [, args] of src.matchAll(/\b[Tt]\(([^()]*)\)/g)) for (const [, k] of args.matchAll(/"((?:[^"\\]|\\.)+)"/g)) keys.add(k);
  for (const [, k] of src.matchAll(/^\s+"[\w.]+": "([^"]+)",$/gm)) keys.add(k);
  for (const [, k] of src.matchAll(/out\.push\(\["([^"]+)"/g)) keys.add(k);
  for (const [, k] of src.matchAll(/\? \["([^"]+)", \{/g)) keys.add(k);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.ok(keys.size > 20, `found ${keys.size} texts`);
  const missing = [...keys].filter((k) => !de.includes(`"${k}": "`));
  assert.deepEqual(missing, []);
});

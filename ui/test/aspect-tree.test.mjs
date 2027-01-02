// The decisions of <base-aspect-tree> (lib/aspect-tree.js) with a fake api, history and location:
// the aspects shown, the address of a selection (push or replace, the parameters dropped), the
// context of folders and the root, Back and Forward, select() from code.
import { test } from "node:test";
import assert from "node:assert/strict";
import { treeAspects, treeDetail, treeSwitch, tabSwitch, markTab, nodeAddress, addressStep, addressTarget, objectOf, aspectTreeNav, searched, buildFocus, STATE_KEY, DROPPED } from "../lib/aspect-tree.js";
import { placeContext, readNodeContext, placeNode, isFolderNode } from "../lib/pagenav.js";
import { fakeApi } from "../lib/testing.js";

const ASPECTS = [{ name: "wiki:pages", displayName: "Pages" }, { name: "wiki:recent", displayName: "Recent" }, { name: "tasks:mine", displayName: "Mine" }];
const NODE = { node: { id: "o1", type: "wiki:Page", displayName: "Start", node: "o:o1" }, attributes: [{ key: "title", values: ["Start"] }] };

/** A building block over a fake api, history, location and tree; `log` records what reaches the page. */
const FOLDER = "f:0b1e2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d:files";

function setup({ hash = "#p=wiki/main", aspects = ASPECTS, detail = "none", routes = {}, drives = () => true, mark, given } = {}) {
  const location = { hash, pathname: "/", search: "" };
  const history = {
    state: null, entries: [],
    pushState(s, _, h) { this.entries.push(["push", h]); this.state = s; location.hash = h; },
    replaceState(s, _, h) { this.entries.push(["replace", h]); this.state = s; location.hash = h; },
  };
  const api = fakeApi({ "GET /v1/aspects/wiki%3Apages/node?node=o%3Ao1": { body: NODE }, ...routes });
  const log = { shown: [], marked: [], lives: [], cleared: 0, applied: [], selected: [], opened: [] };
  const tree = {
    show: (a) => log.shown.push(a),
    mark: async (t, live) => { log.marked.push(`${t.aspect}|${t.node}${t.file ? `|${t.file}` : ""}`); log.lives.push(live); return mark ? mark(t, live) : true; },
    clear: () => { log.cleared++; },
  };
  const nav = aspectTreeNav({
    api, history, location, key: () => "wiki/main", aspects, detail, tree,
    apply: (r) => log.applied.push(r), selected: (c) => log.selected.push(c), open: (id) => log.opened.push(id), drives, ...(given ? { given } : {}),
  });
  /** Go back to an entry: its address and state, then popstate as the browser does. */
  const back = (h, state = { [STATE_KEY]: "wiki/main" }) => { location.hash = h; history.state = state; return nav.popstate(); };
  return { nav, api, history, location, log, back };
}

test("treeAspects: * is every readable aspect in their order; names keep their order, unknown ones are left out", () => {
  assert.deepEqual(treeAspects("*", ASPECTS).map((a) => a.name), ["wiki:pages", "wiki:recent", "tasks:mine"]);
  assert.deepEqual(treeAspects("tasks:mine  wiki:pages tasks:mine", ASPECTS).map((a) => a.name), ["tasks:mine", "wiki:pages"]);
  assert.deepEqual(treeAspects("wiki:recent", ASPECTS).map((a) => a.name), ["wiki:recent"]);
  assert.deepEqual(treeAspects("wiki:secret other", ASPECTS), [], "an aspect the person may not read is not shown");
  assert.deepEqual(treeAspects("", ASPECTS), []);
  assert.deepEqual(treeAspects(null, ASPECTS), []);
  assert.deepEqual(treeAspects("* wiki:pages", ASPECTS).length, 3);
});

test("treeDetail: pane by default, page and none as given", () => {
  assert.equal(treeDetail(null), "pane");
  assert.equal(treeDetail("page"), "page");
  assert.equal(treeDetail("none"), "none");
  assert.equal(treeDetail("side"), "pane");
});

test("treeSwitch: tabs as given, otherwise the select", () => {
  assert.equal(treeSwitch("tabs"), "tabs");
  assert.equal(treeSwitch(null), "select");
  assert.equal(treeSwitch("select"), "select");
  assert.equal(treeSwitch("Tabs"), "select");
});

const fakeTab = (id) => {
  const t = { id, tabIndex: 0, attrs: new Set(), focused: 0 };
  t.toggleAttribute = (n, on) => (on ? t.attrs.add(n) : t.attrs.delete(n));
  t.focus = () => { t.focused++; };
  return t;
};

test("markTab: activeid as property, one tab stop with focusgroupstart, the focus moved only from another tab of the list", () => {
  const tabs = ["a", "b", "c"].map(fakeTab);
  const list = { activeid: "a" };
  tabs[0].attrs.add("focusgroupstart");
  // a deep link to b: the list started on a, nothing focused
  assert.equal(markTab(list, tabs, "b", null), false);
  assert.equal(list.activeid, "b");
  assert.deepEqual(tabs.map((t) => t.tabIndex), [-1, 0, -1]);
  assert.deepEqual(tabs.map((t) => t.attrs.has("focusgroupstart")), [false, true, false]);
  // Back to a while the focus stands on b: the focus goes to a
  assert.equal(markTab(list, tabs, "a", tabs[1]), true);
  assert.equal(tabs[0].focused, 1);
  assert.equal(list.activeid, "a");
  // the focus on the tab marked, or outside the list: it stays
  assert.equal(markTab(list, tabs, "a", tabs[0]), false);
  assert.equal(markTab(list, tabs, "c", { id: "tree" }), false);
  assert.equal(tabs[0].focused, 1);
  assert.equal(tabs[2].focused, 0);
  // an unknown tab: nothing changes
  assert.equal(markTab(list, tabs, "x", tabs[2]), false);
  assert.equal(list.activeid, "c");
  // activeid already set: not written again (the list reports every write as a change)
  let writes = 0;
  const watched = { get activeid() { return "c"; }, set activeid(v) { writes++; } };
  markTab(watched, tabs, "c", null);
  assert.equal(writes, 0);
});

test("markTab native: the browser's focusgroup keeps the tab stops, focusgroupstart moves", () => {
  const tabs = ["a", "b"].map(fakeTab);
  const list = { activeid: "a" };
  markTab(list, tabs, "b", null, { native: true });
  assert.deepEqual(tabs.map((t) => t.tabIndex), [0, 0]);
  assert.deepEqual(tabs.map((t) => t.attrs.has("focusgroupstart")), [false, true]);
});

test("tabSwitch: only a change of the list itself, after an aspect is shown, to another aspect", () => {
  const list = {};
  const tab = (aspect) => ({ dataset: { aspect } });
  assert.equal(tabSwitch({ target: list, detail: tab("b") }, list, "a"), "b");
  assert.equal(tabSwitch({ target: list, detail: tab("a") }, list, "a"), null, "the aspect shown: the frame's own marking");
  assert.equal(tabSwitch({ target: list, detail: tab("b") }, list, null), null, "the list's start before the address is read");
  assert.equal(tabSwitch({ target: {}, detail: tab("b") }, list, "a"), null, "a change from inside");
  assert.equal(tabSwitch({ target: list, detail: null }, list, "a"), null);
  assert.equal(tabSwitch({ target: list, detail: {} }, list, "a"), null);
  assert.equal(tabSwitch(null, list, "a"), null);
});

test("nodeAddress: a different node drops v, q, filter and all; the same node keeps them; other parameters stay", () => {
  assert.deepEqual(DROPPED, ["v", "q", "filter", "all"]);
  const h = "#p=wiki/main&a=wiki:pages&n=o:1&v=3&q=x&filter=open&all=1&mode=edit";
  assert.equal(nodeAddress(h, { aspect: "wiki:pages", node: "o:2" }), "#p=wiki/main&a=wiki:pages&n=o:2&mode=edit");
  assert.equal(nodeAddress(h, { aspect: "wiki:pages", node: "o:1" }), h, "same node: v and the rest kept");
  assert.equal(nodeAddress("#p=wiki/main&mode=edit", { aspect: "wiki:pages", node: "" }), "#p=wiki/main&mode=edit&a=wiki:pages&n=", "the root is n=");
  assert.equal(nodeAddress("#p=wiki/main&a=wiki%3Apages&n=o%3A1", { aspect: "wiki:recent", node: null }), "#p=wiki/main&a=wiki:recent", "an aspect, nothing selected");
  assert.equal(nodeAddress("#p=wiki/main&a=wiki:pages&n=o:1&f=a.md", { aspect: "wiki:pages", node: "o:1" }), "#p=wiki/main&a=wiki:pages&n=o:1", "f only for a file");
  assert.equal(nodeAddress("#p=wiki/main", { aspect: "wiki:pages", node: "o:1", file: "a b.md" }), "#p=wiki/main&a=wiki:pages&n=o:1&f=a%20b.md");
});

test("addressStep: the person's choice pushes, a completion replaces, the node of the address writes nothing", () => {
  const h = "#p=wiki/main&a=wiki:pages&n=o:1";
  assert.deepEqual(addressStep(h, { aspect: "wiki:pages", node: "o:2" }, { person: true }), { method: "pushState", hash: "#p=wiki/main&a=wiki:pages&n=o:2" });
  assert.deepEqual(addressStep("#p=wiki/main", { aspect: "wiki:pages", node: null }), { method: "replaceState", hash: "#p=wiki/main&a=wiki:pages" });
  assert.equal(addressStep(h, { aspect: "wiki:pages", node: "o:1" }, { person: true }), null);
  assert.equal(addressStep("#p=wiki/main&a=wiki%3Apages&n=o%3A1", { aspect: "wiki:pages", node: "o:1" }, { person: true }), null, "encoded alike");
  assert.deepEqual(addressTarget("#p=x/y&n=o:1"), { aspect: null, node: null, file: null }, "n without a names nothing");
});

test("objectOf: object nodes by id or o:, nothing for groups, folders, the root and files", () => {
  assert.equal(objectOf({ node: "o:abc" }), "abc");
  assert.equal(objectOf({ node: "o:abc", entry: { id: "def" } }), "def");
  for (const node of ["", "g:2026", "f:abc:files"]) assert.equal(objectOf({ node }), null, node);
  assert.equal(objectOf({ node: "o:abc", file: "a.md" }), null);
});

test("context of the root of a readable aspect and of a folder: no request, {id: null, aspect, type: null, node, attrs: {}}", async () => {
  const api = fakeApi({});
  assert.equal(isFolderNode(FOLDER), true);
  for (const n of ["f:1:files", "f:garbage", `f:${FOLDER.slice(2, -6)}:`, "g:2026", "o:1", ""]) assert.equal(isFolderNode(n), false, n);
  assert.equal(placeNode("wiki:pages", "", ["wiki:pages"]), true);
  assert.equal(placeNode("wiki:pages", "", [{ name: "wiki:pages" }]), true, "names or the entries of GET /v1/aspects");
  assert.equal(placeNode("wiki:other", "", ["wiki:pages"]), false, "the root of an aspect not known to be readable is read");
  assert.equal(placeNode("wiki:pages", "", undefined), false);
  assert.equal(placeNode("x", FOLDER), true);
  assert.equal(placeNode("x", "g:2026", ["x"]), false);
  const root = await readNodeContext(api, "wiki:pages", "", { node: "", displayName: "Pages" }, { readable: ["wiki:pages"] });
  assert.deepEqual(root.context, { id: null, aspect: "wiki:pages", type: null, node: { node: "", displayName: "Pages" }, attrs: {} });
  const folder = await readNodeContext(api, "wiki:pages", FOLDER);
  assert.deepEqual(folder.context, placeContext("wiki:pages", { node: FOLDER }));
  assert.equal(folder.notice, null);
  assert.equal(api.calls.length, 0, "the kernel has no details for them (aspect.bad_node)");
});

test("readNodeContext: a malformed folder or the root of an unknown aspect is read; 400 aspect.bad_node is context null without notice or failure", async () => {
  const api = fakeApi({
    "GET /v1/aspects/a/node?node=f%3Agarbage": { status: 400, body: { error_id: "aspect.bad_node" } },
    "GET /v1/aspects/nope/node?node=": { status: 404, body: { error_id: "aspect.unknown" } },
    "GET /v1/aspects/a/node?node=x": { status: 400, body: { error_id: "request.invalid" } },
  });
  assert.deepEqual(await readNodeContext(api, "a", "f:garbage"), { context: null, detail: null, notice: null, failure: null });
  const root = await readNodeContext(api, "nope", "", null, { readable: ["a"] });
  assert.deepEqual([root.context, root.notice], [null, "unreadable"]);
  assert.equal((await readNodeContext(api, "a", "x")).failure.error_id, "request.invalid", "another 400 is a failure");
  assert.equal(api.calls.length, 3);
});

test("readNodeContext: an object gives its context; unreadable gives the notice; another failure is named; 401 is thrown", async () => {
  const api = fakeApi({
    "GET /v1/aspects/a/node?node=o%3A1": { body: NODE },
    "GET /v1/aspects/a/node?node=o%3A2": { status: 403, body: { error_id: "rights.denied" } },
    "GET /v1/aspects/a/node?node=o%3A3": { status: 500, body: {} },
    "GET /v1/aspects/a/node?node=o%3A4": { status: 401, body: {} },
  });
  const ok = await readNodeContext(api, "a", "o:1");
  assert.deepEqual(ok.context, { id: "o1", aspect: "a", type: "wiki:Page", node: NODE.node, attrs: { title: "Start" } });
  assert.deepEqual(ok.detail, NODE);
  assert.deepEqual([(await readNodeContext(api, "a", "o:2")).notice, (await readNodeContext(api, "a", "o:2")).context], ["unreadable", null]);
  assert.equal((await readNodeContext(api, "a", "o:3")).failure.status, 500);
  await assert.rejects(readNodeContext(api, "a", "o:4"));
});

test("start without a: the first aspect, its root marked, a completes the address by replace; the entry is marked", async () => {
  const s = setup({ hash: "#p=wiki/main&v=2" });
  await s.nav.start();
  assert.deepEqual(s.log.shown, ["wiki:pages"]);
  assert.deepEqual(s.log.marked, ["wiki:pages|"], "the root, as after a switch");
  assert.deepEqual(s.history.entries, [["replace", "#p=wiki/main&v=2&a=wiki:pages"]]);
  assert.equal(s.history.state[STATE_KEY], "wiki/main");
  assert.deepEqual(s.log.applied, [], "the page's context (null) stays");
  assert.equal(s.nav.context, null, "null before the first selection");
  assert.deepEqual(s.log.selected, []);
  assert.equal(s.nav.current, null);
});

test("start with a node: its aspect, the node selected, nothing written but the mark; the frame's context stays", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:recent&n=g:2026&v=4" });
  await s.nav.start();
  assert.deepEqual(s.log.shown, ["wiki:recent"]);
  assert.deepEqual(s.log.marked, ["wiki:recent|g:2026"]);
  assert.deepEqual(s.history.entries, [["replace", "#p=wiki/main&a=wiki:recent&n=g:2026&v=4"]], "the same address, only the entry's state");
  assert.equal(s.api.calls.length, 0, "detail none: the node is not read again");
  assert.deepEqual(s.log.applied.map((r) => r.setContext), [false]);
  assert.deepEqual(s.log.selected, []);
});

test("start with the pane: the node is read for the pane, the page's context is not set", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1", detail: "pane" });
  await s.nav.start();
  assert.equal(s.api.calls.length, 1);
  assert.equal(s.log.applied[0].setContext, false, "the page's context is the frame's");
  assert.deepEqual(s.log.applied[0].detail, NODE);
});

test("start with an aspect the block does not show: the first aspect, nothing selected, the address stays", async () => {
  const s = setup({ hash: "#p=wiki/main&a=other:x&n=o:9", aspects: ASPECTS.slice(0, 2) });
  await s.nav.start();
  assert.deepEqual(s.log.shown, ["wiki:pages"]);
  assert.deepEqual(s.log.marked, []);
  assert.equal(s.location.hash, "#p=wiki/main&a=other:x&n=o:9");
  assert.deepEqual(s.log.applied, []);
});

test("the person selects: pushState, v and q dropped, context set, select dispatched with it", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=&v=2&q=abc&tab=x", detail: "pane" });
  await s.nav.start();
  s.history.entries.length = 0;
  const ctx = await s.nav.choose("wiki:pages", { node: "o:o1", displayName: "Start", id: "o1" });
  assert.deepEqual(s.history.entries, [["push", "#p=wiki/main&a=wiki:pages&n=o:o1&tab=x"]]);
  assert.equal(s.history.state[STATE_KEY], "wiki/main");
  assert.deepEqual(ctx, { id: "o1", aspect: "wiki:pages", type: "wiki:Page", node: NODE.node, attrs: { title: "Start" } });
  assert.deepEqual(s.log.selected, [ctx]);
  assert.equal(s.log.applied.at(-1).setContext, true);
  assert.deepEqual(s.log.marked, ["wiki:pages|"], "the person's own selection is not marked again");
});

test("the person selects a folder and the root: context without a request", async () => {
  const s = setup();
  await s.nav.start();
  const folder = await s.nav.choose("wiki:pages", { node: FOLDER, displayName: "Files" });
  assert.deepEqual(folder, { id: null, aspect: "wiki:pages", type: null, node: { node: FOLDER, displayName: "Files" }, attrs: {} });
  const root = await s.nav.choose("wiki:pages", { node: "", displayName: "Pages" });
  assert.deepEqual(root, { id: null, aspect: "wiki:pages", type: null, node: { node: "", displayName: "Pages" }, attrs: {} });
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=");
  assert.equal(s.api.calls.length, 0);
  assert.deepEqual(s.log.selected, [folder, root]);
});

test("a file: n is its object's node, f its name; context of the place", async () => {
  const s = setup();
  await s.nav.start();
  const c = await s.nav.choose("wiki:pages", { node: "o:o1", file: true, name: "a.md", displayName: "a.md" });
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=o:o1&f=a.md");
  assert.equal(c.id, null);
  assert.equal(c.node.name, "a.md");
  assert.equal(s.api.calls.length, 0);
});

test("selecting the node of the address again writes nothing, the same node keeps v", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1&v=7" });
  await s.nav.start();
  s.history.entries.length = 0;
  await s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.deepEqual(s.history.entries, []);
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=o:o1&v=7");
});

test("an unreadable node: context null with the notice, select dispatched with null", async () => {
  const s = setup({ routes: { "GET /v1/aspects/wiki%3Apages/node?node=o%3Ax": { status: 404, body: {} } } });
  await s.nav.start();
  const c = await s.nav.choose("wiki:pages", { node: "o:x" });
  assert.equal(c, null);
  assert.equal(s.log.applied.at(-1).notice, "unreadable");
  assert.deepEqual(s.log.selected, [null]);
});

test("detail page: an object node opens the object, writes no address and sets no context; a group selects", async () => {
  const s = setup({ detail: "page" });
  await s.nav.start();
  s.history.entries.length = 0;
  await s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.deepEqual(s.log.opened, ["o1"]);
  assert.deepEqual(s.history.entries, []);
  assert.deepEqual(s.log.selected, []);
  await s.nav.choose("wiki:pages", { node: "g:2026" , displayName: "2026" });
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=g:2026");
  assert.equal(s.log.selected.length, 1);
});

test("switching the aspect: its tree, nothing selected, a pushed address without n, context null", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1&v=1" });
  await s.nav.start();
  s.history.entries.length = 0;
  await s.nav.switchTo("wiki:recent");
  assert.deepEqual(s.log.shown, ["wiki:pages", "wiki:recent"]);
  assert.deepEqual(s.history.entries, [["push", "#p=wiki/main&a=wiki:recent"]]);
  assert.deepEqual(s.log.marked, ["wiki:pages|o:o1", "wiki:recent|"], "the root of the new aspect is marked");
  assert.equal(s.nav.context, null);
  assert.deepEqual(s.log.selected, [null]);
  assert.equal(await s.nav.switchTo("wiki:recent"), undefined, "the aspect shown: nothing");
  assert.equal(await s.nav.switchTo("nope:x"), undefined);
  assert.equal(s.history.entries.length, 1);
});

test("Back to an entry of the block: the node of the address selected, context anew, nothing written", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1", detail: "pane" });
  await s.nav.start();
  await s.nav.choose("wiki:pages", { node: "g:2026" });
  s.history.entries.length = 0;
  s.log.marked.length = 0;
  assert.equal(s.nav.owns(), true);
  assert.equal(await s.back("#p=wiki/main&a=wiki:pages&n=o:o1"), true);
  assert.deepEqual(s.history.entries, []);
  assert.deepEqual(s.log.marked, ["wiki:pages|o:o1"]);
  assert.equal(s.nav.context.id, "o1");
  assert.equal(s.log.selected.at(-1).id, "o1");
  // Back to the entry without a node: the root of its aspect marked, context null
  await s.back("#p=wiki/main&a=wiki:recent");
  assert.equal(s.nav.context, null);
  assert.equal(s.nav.current, null);
  assert.ok(s.log.cleared >= 1);
  assert.equal(s.log.marked.at(-1), "wiki:recent|", "as after a switch in the selector");
  assert.equal(s.log.selected.at(-1), null);
  // Back to an entry of an aspect not shown: nothing marked
  const n = s.log.marked.length;
  await s.back("#p=wiki/main&a=other:x");
  assert.equal(s.log.marked.length, n);
});

test("the root marked alike for an address with a and no n: switch, Back and the start (a reload)", async () => {
  const sw = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1" });
  await sw.nav.start();
  await sw.nav.switchTo("wiki:recent");
  const back = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1" });
  await back.nav.start();
  await back.back("#p=wiki/main&a=wiki:recent");
  const reload = setup({ hash: "#p=wiki/main&a=wiki:recent&v=1" });
  await reload.nav.start();
  for (const s of [sw, back, reload]) {
    assert.equal(s.log.marked.at(-1), "wiki:recent|");
    assert.equal(s.nav.context, null);
    assert.equal(s.nav.current, null);
  }
  assert.deepEqual(reload.history.entries, [["replace", "#p=wiki/main&a=wiki:recent&v=1"]], "a reload writes only the mark");
  assert.deepEqual(reload.log.selected, [], "the start dispatches no select");
  assert.deepEqual(reload.log.applied, []);
});

test("Back to an entry the block does not own (a link, another page): left to the frame", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1" });
  await s.nav.start();
  const applied = s.log.applied.length;
  assert.equal(await s.back("#p=wiki/main&a=wiki:pages&n=g:1", null), false, "a link: the state is not the block's");
  assert.equal(await s.back("#p=tasks/main&a=wiki:pages&n=g:1"), false, "another page");
  assert.equal(s.nav.owns(), false);
  assert.equal(s.log.applied.length, applied);
});

test("select() from code: selected in the tree and as context, no address, no select event", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=" });
  await s.nav.start();
  s.history.entries.length = 0;
  s.log.marked.length = 0;
  assert.equal(await s.nav.select("wiki:pages", "o:o1"), true);
  assert.deepEqual(s.log.marked, ["wiki:pages|o:o1"]);
  assert.equal(s.nav.context.id, "o1");
  assert.deepEqual(s.history.entries, [], "no address");
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=");
  assert.deepEqual(s.log.selected, [], "no select event");
  await s.nav.select("wiki:recent", "");
  assert.deepEqual(s.log.shown, ["wiki:pages", "wiki:recent"]);
  assert.deepEqual(s.nav.context, placeContext("wiki:recent", { node: "" }));
  assert.equal(await s.nav.select("other:x", "o:1"), false, "an aspect the block does not show");
  assert.deepEqual(s.history.entries, []);
});

test("a selection overtaken by a newer one is not applied", async () => {
  let release;
  const wait = new Promise((r) => (release = r));
  const s = setup({ detail: "pane", routes: { "GET /v1/aspects/wiki%3Apages/node?node=o%3Aslow": async () => { await wait; return { body: NODE }; } } });
  await s.nav.start();
  const slow = s.nav.choose("wiki:pages", { node: "o:slow" });
  await s.nav.choose("wiki:pages", { node: "", displayName: "Pages" });
  release();
  assert.equal(await slow, undefined);
  assert.equal(s.nav.context.node.node, "");
  assert.equal(s.log.selected.length, 1);
});

test("no aspect to show: start does nothing", async () => {
  const s = setup({ aspects: [] });
  await s.nav.start();
  assert.deepEqual(s.history.entries, []);
  assert.deepEqual(s.log.shown, []);
});

test("a file is named as the frame names it: name, else displayName", async () => {
  const s = setup();
  await s.nav.start();
  await s.nav.choose("wiki:pages", { node: "o:o1", file: true, name: "", displayName: "b.md" });
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=o:o1&f=b.md");
});

test("an expansion still running ends with the person's choice, clear, a switch, Back and a newer select", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:deep", mark: () => new Promise(() => {}) });
  s.nav.start();
  await Promise.resolve(); await Promise.resolve();
  const live = () => s.log.lives.at(-1);
  assert.equal(live()(), true);
  s.nav.choose("wiki:pages", { node: "g:1" });
  assert.equal(live()(), false, "the person's click wins");
  s.nav.select("wiki:pages", "o:deep");
  await Promise.resolve(); await Promise.resolve();
  const mine = live();
  assert.equal(mine(), true);
  s.nav.switchTo("wiki:recent");
  assert.equal(mine(), false, "a switch of the aspect");
  s.nav.select("wiki:recent", "o:x");
  await Promise.resolve(); await Promise.resolve();
  const third = live();
  s.nav.select("wiki:recent", "o:y");
  assert.equal(third(), false, "a newer select");
  await Promise.resolve(); await Promise.resolve();
  const fourth = live();
  // (its root is marked then, by an expansion that never ends here)
  s.back("#p=wiki/main&a=wiki:recent");
  assert.equal(fourth(), false, "Back to an entry without n");
});

test("a failed expansion: select resolves false, the context is set all the same; Back too", async () => {
  const s = setup({ detail: "pane", mark: async () => { throw new Error("path"); } });
  await s.nav.start();
  assert.equal(await s.nav.select("wiki:pages", "o:o1"), false);
  assert.equal(s.nav.context.id, "o1");
  await s.nav.choose("wiki:pages", { node: "g:1" });
  assert.equal(await s.back("#p=wiki/main&a=wiki:pages&n=o:o1"), true);
  assert.equal(s.nav.context.id, "o1");
  assert.equal(s.log.selected.at(-1).id, "o1");
});

test("a block that does not drive the page: no address read or written, the page's context left alone, Back not its own", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:recent&n=o:o1", drives: () => false, detail: "pane" });
  await s.nav.start();
  assert.deepEqual(s.history.entries, []);
  assert.deepEqual(s.log.shown, ["wiki:pages"], "its first aspect, whatever the address says");
  assert.deepEqual(s.log.marked, []);
  const c = await s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.equal(c.id, "o1");
  assert.deepEqual(s.history.entries, []);
  assert.equal(s.log.applied.at(-1).setContext, false);
  assert.deepEqual(s.log.selected, [c], "select is still dispatched");
  assert.equal(s.nav.context.id, "o1", "its own context");
  await s.nav.switchTo("wiki:recent");
  assert.deepEqual(s.history.entries, []);
  s.history.state = { [STATE_KEY]: "wiki/main" };
  assert.equal(s.nav.owns(), false);
  assert.equal(await s.nav.popstate(), false);
  await s.nav.select("wiki:pages", "o:o1");
  assert.equal(s.log.applied.at(-1).setContext, false);
});

test("start reads the address when it runs: a preset a is taken", async () => {
  const s = setup({ hash: "#p=wiki/main" });
  s.history.replaceState(null, "", "#p=wiki/main&a=wiki:recent");
  s.history.entries.length = 0;
  await s.nav.start();
  assert.deepEqual(s.log.shown, ["wiki:recent"]);
  assert.deepEqual(s.history.entries, [["replace", "#p=wiki/main&a=wiki:recent"]], "only the mark");
});

test("a folder from the listing is a place whatever its id; from code or an address only well-formed", async () => {
  const s = setup();
  await s.nav.start();
  const c = await s.nav.choose("wiki:pages", { node: "f:legacy-7:files", displayName: "Files" });
  assert.deepEqual(c, placeContext("wiki:pages", { node: "f:legacy-7:files", displayName: "Files" }));
  assert.equal(s.api.calls.length, 0);
  await s.nav.select("wiki:pages", "f:legacy-7:files");
  assert.equal(s.api.calls.length, 1, "without an entry the node is read");
});

test("context after the start is the frame's context of the node of the address; null without a node; Back sets it anew", async () => {
  const frame = { id: "o1", aspect: "wiki:pages", type: "wiki:Page", node: NODE.node, attrs: { title: "Start" } };
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1", given: () => frame });
  await s.nav.start();
  assert.equal(s.nav.context, frame);
  assert.equal(s.api.calls.length, 0, "detail none: not read again");
  await s.nav.choose("wiki:pages", { node: "", displayName: "Pages" });
  assert.equal(s.nav.context.node.node, "");
  await s.back("#p=wiki/main&a=wiki:pages&n=o:o1");
  assert.equal(s.nav.context.id, "o1");
  const none = setup({ hash: "#p=wiki/main&a=wiki:pages", given: () => frame });
  await none.nav.start();
  assert.equal(none.nav.context, null, "no node selected");
  const other = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1", given: () => frame, drives: () => false });
  await other.nav.start();
  assert.equal(other.nav.context, null, "a further block selected nothing");
});

test("an object at its stable address (a=_id, n=o:<id>): the tree is not searched, the node is read, nothing selected", async () => {
  const ID = [{ name: "_id", displayName: "Objects" }, ...ASPECTS];
  const routes = { "GET /v1/aspects/_id/node?node=o%3Ao1": { body: NODE } };
  assert.equal(searched({ aspect: "_id", node: "o:o1" }), false);
  assert.equal(searched({ aspect: "_id", node: "" }), true, "the root of _id is marked");
  assert.equal(searched({ aspect: "wiki:pages", node: "o:o1" }), true, "other aspects are searched as before");
  const s = setup({ hash: "#p=wiki/main&a=_id&n=o:o1", aspects: ID, detail: "pane", routes });
  await s.nav.start();
  assert.deepEqual(s.log.shown, ["_id"]);
  assert.deepEqual(s.log.marked, [], "no search for the entry");
  assert.ok(s.log.cleared >= 1, "nothing selected");
  assert.equal(s.log.applied.at(-1).detail.node.id, "o1", "the node is read as before");
  assert.equal(await s.nav.select("_id", "o:o1"), false, "select() from code: read, not shown");
  assert.equal(s.nav.context.id, "o1");
  assert.deepEqual(s.log.marked, []);
  await s.nav.choose("_id", { node: "g:1" });
  assert.equal(await s.back("#p=wiki/main&a=_id&n=o:o1"), true);
  assert.deepEqual(s.log.marked, [], "Back: not searched either");
  assert.equal(s.nav.context.id, "o1");
  await s.nav.select("wiki:pages", "o:o1");
  assert.deepEqual(s.log.marked, ["wiki:pages|o:o1"]);
});

test("the person chooses the node selected again: select again, q dropped by replaceState, nothing else written", async () => {
  assert.deepEqual(addressStep("#p=wiki/main&a=wiki:pages&n=o:1&q=abc&v=2", { aspect: "wiki:pages", node: "o:1" }, { person: true }),
    { method: "replaceState", hash: "#p=wiki/main&a=wiki:pages&n=o:1&v=2" });
  assert.equal(addressStep("#p=wiki/main&a=wiki:pages&n=o:1&q=abc", { aspect: "wiki:pages", node: "o:1" }), null, "not the person's: nothing");
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1&q=abc&v=7", detail: "pane" });
  await s.nav.start();
  s.history.entries.length = 0;
  const nav = s.nav;
  const c = await nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.deepEqual(s.history.entries, [["replace", "#p=wiki/main&a=wiki:pages&n=o:o1&v=7"]]);
  assert.equal(s.history.state[STATE_KEY], "wiki/main", "the entry stays the block's");
  assert.deepEqual(s.log.selected, [c], "select again");
  await nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.equal(s.history.entries.length, 1, "without q: nothing written");
  assert.equal(s.log.selected.length, 2, "select once more");
});

test("detail none: select at once after the address is written, before the node is read; the context follows", async () => {
  let release;
  const wait = new Promise((r) => (release = r));
  const s = setup({ routes: { "GET /v1/aspects/wiki%3Apages/node?node=o%3Ao1": async () => { await wait; return { body: NODE }; } } });
  await s.nav.start();
  const at = s.log.selected.length;
  const run = s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  await Promise.resolve();
  assert.equal(s.log.selected.length, at + 1, "select before the answer");
  assert.equal(s.log.selected.at(-1), null, "a node to read: null until it is read");
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=o:o1");
  assert.deepEqual(s.log.applied, [], "the context not yet");
  release();
  const c = await run;
  assert.equal(c.id, "o1");
  assert.equal(s.nav.context.id, "o1");
  assert.equal(s.log.applied.at(-1).context.id, "o1");
  assert.equal(s.log.selected.length, at + 1, "select once");
  const root = await s.nav.choose("wiki:pages", { node: "", displayName: "Pages" });
  assert.deepEqual(s.log.selected.at(-1), root, "a place: its context at once");
});

test("detail none: select is dispatched with the address already written", async () => {
  const s = setup();
  await s.nav.start();
  const seen = [];
  const nav = aspectTreeNav({
    api: s.api, history: s.history, location: s.location, key: () => "wiki/main", aspects: ASPECTS, detail: "none",
    tree: { show() {}, mark: async () => true, clear() {} }, selected: () => seen.push(s.location.hash),
  });
  await nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  await nav.switchTo("wiki:recent");
  assert.deepEqual(seen, ["#p=wiki/main&a=wiki:pages&n=o:o1", "#p=wiki/main&a=wiki:recent"]);
});

test("buildFocus: the entry selected, else the tree, only after a navigation and with the focus on the body", () => {
  assert.equal(buildFocus({ navigated: true, idle: true, selected: true }), "entry");
  assert.equal(buildFocus({ navigated: true, idle: true, selected: false }), "tree");
  assert.equal(buildFocus({ navigated: true, idle: false, selected: true }), null, "an input keeps the focus");
  assert.equal(buildFocus({ navigated: false, idle: true, selected: true }), null, "not a navigation");
  assert.equal(buildFocus(), null);
});

test("detail none: a slow first reading overtaken by a second choice: two selects, only the second context applies", async () => {
  let release;
  const wait = new Promise((r) => (release = r));
  const s = setup({ routes: {
    "GET /v1/aspects/wiki%3Apages/node?node=o%3Aslow": async () => { await wait; return { body: { ...NODE, node: { ...NODE.node, id: "slow", node: "o:slow" } } }; },
  } });
  await s.nav.start();
  const at = s.log.selected.length;
  const slow = s.nav.choose("wiki:pages", { node: "o:slow", id: "slow" });
  await Promise.resolve();
  const fast = await s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  release();
  assert.equal(await slow, undefined, "overtaken");
  assert.equal(fast.id, "o1");
  assert.equal(s.log.selected.length, at + 2, "each choice dispatched its select");
  assert.deepEqual(s.log.applied.map((r) => r.context?.id), ["o1"], "only the second context applied");
  assert.equal(s.nav.context.id, "o1");
  assert.equal(s.location.hash, "#p=wiki/main&a=wiki:pages&n=o:o1");
});

test("detail none: a failed reading: select first, then the failure applied, no stale context", async () => {
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=o:o1", routes: { "GET /v1/aspects/wiki%3Apages/node?node=o%3Abad": { status: 500, body: {} } } });
  await s.nav.start();
  await s.nav.choose("wiki:pages", { node: "o:o1", id: "o1" });
  assert.equal(s.nav.context.id, "o1");
  const sel = s.log.selected.length, app = s.log.applied.length;
  const c = await s.nav.choose("wiki:pages", { node: "o:bad", id: "bad" });
  assert.equal(c, null);
  assert.equal(s.log.selected.length, sel + 1);
  assert.equal(s.log.selected.at(-1), null);
  assert.equal(s.log.applied.length, app + 1);
  const r = s.log.applied.at(-1);
  assert.equal(r.failure.status, 500, "the failure is shown");
  assert.equal(r.context, null);
  assert.equal(r.setContext, true);
  assert.equal(s.nav.context, null, "the context before is not kept");
});

test("detail none: Back dispatches select before the context is set", async () => {
  let release;
  const wait = new Promise((r) => (release = r));
  const s = setup({ hash: "#p=wiki/main&a=wiki:pages&n=g:1", routes: { "GET /v1/aspects/wiki%3Apages/node?node=o%3Ao1": async () => { await wait; return { body: NODE }; } } });
  await s.nav.start();
  await s.nav.choose("wiki:pages", { node: "g:2" });
  const sel = s.log.selected.length, app = s.log.applied.length;
  s.history.entries.length = 0;
  const pending = s.back("#p=wiki/main&a=wiki:pages&n=o:o1");
  await Promise.resolve();
  assert.equal(s.log.selected.length, sel + 1, "select at once");
  assert.equal(s.log.selected.at(-1), null, "a node to read: null until it is read");
  assert.equal(s.log.applied.length, app, "the context not yet");
  release();
  assert.equal(await pending, true);
  assert.equal(s.log.selected.length, sel + 1, "select once");
  assert.equal(s.nav.context.id, "o1");
  assert.equal(s.log.applied.at(-1).context.id, "o1");
  assert.deepEqual(s.history.entries, [], "Back writes no address");
});

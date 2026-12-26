// Activation of tree entries (lib/tree-activation.js) on a small fake DOM with capture and bubble
// phases: one gesture opens a page once, whatever the component derives from Enter, and when.
import { test } from "node:test";
import assert from "node:assert/strict";
import { treeActivation, fromExpander } from "../lib/tree-activation.js";

/** A node with listeners per phase; events go tree (capture) → item (target) → tree (bubble). */
function node(name, parent = null) {
  const n = {
    name, parent, listeners: [],
    addEventListener(type, fn, capture = false) { this.listeners.push({ type, fn, capture: !!capture }); },
    closest(sel) { for (let x = this; x; x = x.parent) if (x.name === sel) return x; return null; },
    click() { dispatch(this, { type: "click" }); },
  };
  return n;
}
function dispatch(target, init) {
  const ev = { ...init, target };
  const path = [];
  for (let x = target; x; x = x.parent) path.unshift(x);
  const run = (n, capture) => { for (const l of n.listeners) if (l.type === ev.type && (capture === null || l.capture === capture)) l.fn(ev); };
  for (const n of path.slice(0, -1)) run(n, true);
  run(target, null);
  for (const n of path.slice(0, -1).reverse()) run(n, false);
}

/** A tree whose component (registered first, as the real one is) handles Enter by `onEnter(item)`. */
function setup(onEnter = () => {}) {
  const tree = node("fluent-tree");
  const leaf = node("fluent-tree-item", tree), other = node("fluent-tree-item", tree), aspect = node("fluent-tree-item", tree);
  const pages = new Map([[leaf, "tasks/main"], [other, "_/admin"]]);
  // the component's own listener on the tree, in the bubble phase
  tree.addEventListener("keydown", (ev) => { if (ev.key === "Enter") onEnter(ev.target.closest("fluent-tree-item")); });
  const opened = [], acted = [], later = [];
  treeActivation(tree, { pageOf: (i) => pages.get(i) ?? null, open: (p) => opened.push(p), acting: (i) => acted.push(i), defer: (fn) => later.push(fn) });
  const endTask = () => { while (later.length) later.shift()(); };
  return { tree, leaf, other, aspect, opened, acted, endTask };
}

test("Enter opens once when the component derives a click synchronously", () => {
  const s = setup((item) => item.click());
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  assert.deepEqual(s.opened, ["tasks/main"]);
});

test("Enter opens once when the component derives the click later in the same task", () => {
  let pending = null;
  const s = setup((item) => { pending = item; });
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  pending.click();
  assert.deepEqual(s.opened, ["tasks/main"]);
});

test("Enter opens once when the component derives no click", () => {
  const s = setup();
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  assert.deepEqual(s.opened, ["tasks/main"]);
});

test("a click opens; Enter or a click again in a later task opens again (a selected entry can be opened again)", () => {
  const s = setup((item) => item.click());
  s.leaf.click();
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  s.endTask();
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  s.endTask();
  s.leaf.click();
  assert.deepEqual(s.opened, ["tasks/main", "tasks/main", "tasks/main", "tasks/main"]);
});

test("Enter on one entry does not swallow a click on another; other keys and aspect entries open nothing", () => {
  const s = setup();
  dispatch(s.leaf, { type: "keydown", key: "Enter" });
  s.other.click();
  dispatch(s.leaf, { type: "keydown", key: "ArrowDown" });
  dispatch(s.aspect, { type: "keydown", key: "Enter" });
  s.aspect.click();
  assert.deepEqual(s.opened, ["tasks/main", "_/admin"]);
});

test("every gesture on an entry is reported before anything else runs, any key included", () => {
  const order = [];
  const tree = node("fluent-tree");
  const item = node("fluent-tree-item", tree);
  tree.addEventListener("keydown", () => order.push("component"));
  treeActivation(tree, { pageOf: () => null, open: () => {}, acting: () => order.push("acting"), defer: () => {} });
  dispatch(item, { type: "keydown", key: "ArrowRight" });
  item.click();
  assert.deepEqual(order, ["acting", "component", "acting"]);
});

test("an entry of an aspect is activated once by a click or by Enter (with or without a derived click); Space activates nothing", () => {
  const entries = [];
  const tree = node("fluent-tree");
  const item = node("fluent-tree-item", tree);
  tree.addEventListener("keydown", (ev) => { if (ev.key === "Enter") ev.target.closest("fluent-tree-item").click(); });
  const later = [];
  treeActivation(tree, { pageOf: () => null, open: () => assert.fail("not a page"), entry: (i) => entries.push(i), defer: (fn) => later.push(fn) });
  const endTask = () => { while (later.length) later.shift()(); };
  item.click();
  endTask();
  dispatch(item, { type: "keydown", key: "Enter" });
  endTask();
  dispatch(item, { type: "keydown", key: " " });
  endTask();
  assert.deepEqual(entries, [item, item]);
});

test("activated(): true for the entry of a click or Enter until the task ends; false for Space and for other entries", () => {
  const tree = node("fluent-tree");
  const leaf = node("fluent-tree-item", tree), other = node("fluent-tree-item", tree);
  const later = [], seen = [];
  let activation;
  // the component selects in its own listener (bubble phase) and reports the change at once
  tree.addEventListener("click", (ev) => seen.push(["click", activation.activated(ev.target)]));
  tree.addEventListener("keydown", (ev) => seen.push([ev.key, activation.activated(ev.target)]));
  activation = treeActivation(tree, { pageOf: (i) => (i === leaf ? "tasks/main" : null), open: () => {}, defer: (fn) => later.push(fn) });
  const endTask = () => { while (later.length) later.shift()(); };
  leaf.click();
  assert.equal(activation.activated(other), false);
  endTask();
  assert.equal(activation.activated(leaf), false, "the task ended");
  dispatch(leaf, { type: "keydown", key: "Enter" });
  endTask();
  dispatch(leaf, { type: "keydown", key: " " });
  endTask();
  assert.deepEqual(seen, [["click", true], ["Enter", true], [" ", false]]);
  assert.equal(activation.activated(null), false);
});

/** An element of a composed path: its local name and attributes. */
const elem = (localName, attrs = {}) => ({ localName, getAttribute: (k) => attrs[k] ?? null });
const at = (...path) => ({ composedPath: () => path });

test("fromExpander: the chevron part of the entry or content in its slot chevron; not the label, not a nested entry", () => {
  const item = elem("fluent-tree-item"), tree = elem("fluent-tree");
  const chevron = elem("span", { class: "chevron", part: "chevron" }), svg = elem("svg"), slot = elem("slot", { name: "chevron" });
  const content = elem("div", { part: "content" }), region = elem("div", { part: "positioning-region" });
  assert.equal(fromExpander(at(svg, slot, chevron, content, region, item, tree)), true, "the chevron of the shadow root");
  assert.equal(fromExpander(at(elem("span", { slot: "chevron" }), item, tree)), true, "a chevron of its own, slotted");
  assert.equal(fromExpander(at(elem("span", { part: "x chevron" }), item)), true, "one of several parts");
  assert.equal(fromExpander(at(elem("span"), content, region, item, tree)), false, "the label");
  const outer = elem("fluent-tree-item");
  assert.equal(fromExpander(at(elem("span"), item, chevron, outer, tree)), false, "an entry nested: its label, whatever lies above it");
  assert.equal(fromExpander({}), false, "no composed path");
  assert.equal(fromExpander(null), false);
});

test("ignore: a click it names activates nothing but is still a gesture; Enter is not affected", () => {
  const tree = node("fluent-tree");
  const item = node("fluent-tree-item", tree);
  const entries = [], acted = [];
  let expander = false;
  treeActivation(tree, { pageOf: () => null, open: () => {}, entry: (i) => entries.push(i), acting: (i) => acted.push(i), ignore: () => expander, defer: () => {} });
  expander = true;
  item.click();
  assert.deepEqual(entries, []);
  assert.deepEqual(acted, [item], "the frame's selection is forgotten all the same");
  dispatch(item, { type: "keydown", key: "Enter" });
  assert.deepEqual(entries, [item], "Enter activates");
  expander = false;
  const other = node("fluent-tree-item", tree);
  other.click();
  assert.deepEqual(entries, [item, other]);
});

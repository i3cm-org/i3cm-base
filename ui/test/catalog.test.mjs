import { test } from "node:test";
import assert from "node:assert/strict";
import { card, valueType, indexCatalog, packages, referenced, referencing, hookLabel } from "../lib/catalog.js";
import { catalog } from "./fixture.js";

test("cardinality text", () => {
  assert.equal(card(1, 1), "1");
  assert.equal(card(0, 1), "0..1");
  assert.equal(card(0, null), "0..n");
  assert.equal(card(1, null), "1..n");
  assert.equal(card(2, 5), "2..5");
});

test("value types read like the notation", () => {
  assert.equal(valueType({ kind: "date" }), "LocalDate");
  assert.equal(valueType({ kind: "enum", values: ["a", "b"] }), 'Enum<"a" | "b">');
  assert.equal(valueType({ kind: "decimal", precision: 12, scale: 2 }), "Decimal<12,2>");
  assert.equal(valueType({ kind: "somethingNew" }), "somethingNew");
});

test("packages put the module under development first and list its parts", () => {
  const p = packages(catalog, "lend");
  assert.deepEqual(p.map((x) => [x.name, x.editable]), [["lend", true], ["base", false]]);
  assert.deepEqual(p[0].types, ["lend:Book", "lend:Customer", "lend:Item", "lend:Loan"]);
  assert.deepEqual(p[0].aspects, ["lend:loans"]);
  assert.deepEqual(p[0].profiles, ["lend:clerk"]);
  assert.deepEqual(p[0].rooms, ["lend"]);
  assert.deepEqual([p[0].operations, p[0].hooks, p[0].schedules, p[0].filters, p[0].carriers], [[], [], [], [], []]);
});

test("packages list the module code: operations, hooks, schedules, filters and carriers", () => {
  const code = { modules: [{ name: "lend", requires: ["base"], rooms: [], profiles: [], aspects: [],
    operations: [{ name: "remind", impersonates: [] }, { name: "check", impersonates: [] }],
    hooks: [{ type: "lend:Loan", on: "create", phase: "before", op: "check" },
      { filter: "lend:late", on: "enter", phase: "after", op: "remind" },
      { type: "lend:Loan", on: "link", end: "item", phase: "commit", op: "check" },
      { type: "lend:Loan", on: "text", textType: "lend:note", phase: "after", op: "remind" }],
    schedules: [{ op: "remind", rrule: "FREQ=DAILY;BYHOUR=7" }],
    filters: [{ name: "lend:late", type: "lend:Loan", where: "due < today()" }],
    carriers: [{ name: "lend:system", profiles: [] }] }], types: [], references: [] };
  const [p] = packages(code, "lend");
  assert.deepEqual(p.operations, ["check", "remind"]);
  assert.deepEqual(p.hooks.map((h) => h.label), ["before create lend:Loan → check", "after enter lend:late → remind",
    "commit link lend:Loan.item → check", "after text lend:Loan lend:note → remind"]);
  assert.deepEqual(p.hooks.map((h) => [h.name, h.nth]), [["check", 0], ["remind", 0], ["check", 1], ["remind", 1]]);
  assert.deepEqual(p.schedules, [{ name: "remind", label: "remind FREQ=DAILY;BYHOUR=7", nth: 0 }]);
  assert.deepEqual(p.filters, ["lend:late"]);
  assert.deepEqual(p.carriers, ["lend:system"]);
  assert.equal(hookLabel({ type: "a:B", on: "update", op: "x" }), "after update a:B → x");
});

test("referenced and referencing types", () => {
  const ix = indexCatalog(catalog);
  assert.deepEqual(referenced(ix, "lend:Loan"), ["lend:Customer", "lend:Item"]);
  assert.deepEqual(referenced(ix, "lend:Customer"), ["base:Person"]);
  assert.deepEqual(referenced(ix, "lend:Book"), ["lend:Item"]);
  assert.deepEqual(referencing(ix, "lend:Item"), ["lend:Book", "lend:Loan"]);
  assert.deepEqual(referencing(ix, "base:Person"), ["lend:Customer"]);
  assert.deepEqual(referenced(ix, "lend:Unknown"), []);
});

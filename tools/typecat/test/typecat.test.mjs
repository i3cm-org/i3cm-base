import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildCatalog, copyUi, checkUi, checkSelfService, serverCheck, splitCatalog } from "../typecat.mjs";
import { pack, packWit, foreignDependencies } from "../pack.mjs";
import { spawnSync } from "node:child_process";
import zlib from "node:zlib";
import { untar } from "../deps.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const typesDir = path.resolve(here, "../../../types");

function tmpTypes(files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-"));
  fs.mkdirSync(path.join(dir, "lib"));
  fs.copyFileSync(path.join(typesDir, "lib/index.ts"), path.join(dir, "lib/index.ts"));
  fs.copyFileSync(path.join(typesDir, "tsconfig.json"), path.join(dir, "tsconfig.json"));
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    fs.writeFileSync(path.join(dir, name), content);
  }
  return dir;
}
const mod = (n) => `export const module = { name: "${n}", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`;

test("builds the catalog of the shipped types", () => {
  const cat = buildCatalog(typesDir);
  assert.equal(cat.format, 1);
  const names = cat.types.map((t) => t.name);
  for (const n of ["base:Person", "base:PersonAccount", "fibu:JournalEntry"]) assert.ok(names.includes(n), n);
  assert.ok(!names.includes("base:Mail"), "business types live in modules");
  const pa = cat.types.find((t) => t.name === "base:PersonAccount");
  assert.equal(pa.extends, "base:Account");
  assert.deepEqual(pa.requires, { mode: "any", types: ["base:Person"] });
  const line = cat.references.find((r) => r.name === "fibu:JournalLine.entry");
  assert.equal(line.partOf, true);
  assert.deepEqual([line.target.end, line.target.min, line.target.max], ["lines", 1, null]);
  assert.ok(cat.modules.find((m) => m.name === "base").i18n.de.includes("base-Person-name"));
  const sample = buildCatalog(typesDir, { modules: [path.resolve(here, "../../../tests/modules/sample")] });
  assert.ok(sample.textTypes.some((t) => t.name === "sample:mail.md"));
});

test("rejects plain number attributes", () => {
  const dir = tmpTypes({ "modules/m/module.ts": mod("m"), "modules/m/t.ts": `import { ns } from "../../lib";\n@ns("m") export class A { x!: number; }\n` });
  assert.throws(() => buildCatalog(dir), (e) => e.id === "typecat.plain_number");
});

test("reports TypeScript errors", () => {
  const dir = tmpTypes({ "modules/m/module.ts": mod("m"), "modules/m/t.ts": `import { ns, Ref } from "../../lib";\n@ns("m") export class A { r!: Ref<Missing, "x">; }\n` });
  assert.throws(() => buildCatalog(dir), (e) => e.id === "typecat.compile_error");
});

test("reads list references, struct and enum attributes", () => {
  const dir = tmpTypes({ "modules/m/module.ts": mod("m"), "modules/m/t.ts":
    `import { ns, min, Ref, Struct, Enum } from "../../lib";\n` +
    `@ns("m") export class B {}\n` +
    `@ns("m") export class A { @min(2) bs!: Ref<B, "a", "0..1">[]; addr?: Struct<{ street: string; zip?: string }>; s!: Enum<"x"|"y">; }\n` });
  const cat = buildCatalog(dir);
  const r = cat.references[0];
  assert.deepEqual([r.holder.min, r.holder.max, r.target.min, r.target.max], [2, null, 0, 1]);
  const a = cat.types.find((t) => t.name === "m:A");
  assert.equal(a.attributes.find((x) => x.name === "addr").vt.kind, "struct");
  assert.deepEqual(a.attributes.find((x) => x.name === "s").vt.values, ["x", "y"]);
});

const one = (body) => tmpTypes({ "modules/m/module.ts": mod("m"), "modules/m/t.ts": `import { ns, Ref } from "../../lib";\n${body}\n` });

test("reads the cardinality of the opposite end from the third parameter of Ref", () => {
  const cat = buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "as", "1..n">; c?: Ref<B, "cs">; }`));
  const b = cat.references.find((r) => r.name === "m:A.b"), c = cat.references.find((r) => r.name === "m:A.c");
  assert.deepEqual([b.target.min, b.target.max], [1, null]);
  assert.deepEqual([c.target.min, c.target.max], [0, null]);
});

test("rejects an unknown cardinality in Ref already in the compiler", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "as", "1..m">; }`)), (e) => e.id === "typecat.compile_error");
});

test("rejects an opposite end that collides with an attribute of the target", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class B { as!: string; }\n@ns("m") export class A { b!: Ref<B, "as">; }`)),
    (e) => e.id === "typecat.name_conflict" && e.params.type === "m:B" && e.params.name === "as");
});

test("rejects two opposite ends with the same name at one target", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "x">; }\n@ns("m") export class C { b!: Ref<B, "x">; }`)),
    (e) => e.id === "typecat.name_conflict");
});

test("rejects an opposite end that collides with a name of a supertype", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class S { x?: string; }\n@ns("m") export class B extends S {}\n@ns("m") export class A { b!: Ref<B, "x">; }`)),
    (e) => e.id === "typecat.name_conflict" && e.params.type === "m:B");
});

test("rejects reserved names as opposite end", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "_id">; }`)), (e) => e.id === "typecat.reserved_name");
});

test("rejects the end names of base:clonedFrom at either end of a module reference", () => {
  for (const src of [
    `@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "clones">; }`,
    `@ns("m") export class B {}\n@ns("m") export class A { b!: Ref<B, "clonedFrom">; }`,
    `@ns("m") export class B {}\n@ns("m") export class A { clonedFrom!: Ref<B, "copies">; }`,
    `@ns("m") export class B {}\n@ns("m") export class A { clones?: Ref<B, "originals">[]; }`,
  ])
    assert.throws(() => buildCatalog(one(src)), (e) => e.id === "reference.reserved_end" && e.params.reference.startsWith("m:A."), src);
  assert.doesNotThrow(() => buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { origin!: Ref<B, "copies">; }`)));
});

test("rejects the removed @card decorator", () => {
  assert.throws(() => buildCatalog(one(`@ns("m") export class B {}\n@ns("m") export class A { @card("1") b!: Ref<B, "as">; }`)), (e) => e.id === "typecat.compile_error");
});

test("allows equal names from unrelated modules, rejects them against the base", () => {
  const files = (baseAttr) => ({
    "base/module.ts": mod("base"), "base/t.ts": `import { ns } from "../lib";\n@ns("base") export class P { ${baseAttr} }\n`,
    "modules/a/module.ts": mod("a"), "modules/a/t.ts": `import { ns, Ref } from "../../lib";\nimport { P } from "../../base/t";\n@ns("a") export class X { p!: Ref<P, "links">; }\n`,
    "modules/b/module.ts": mod("b"), "modules/b/t.ts": `import { ns, Ref } from "../../lib";\nimport { P } from "../../base/t";\n@ns("b") export class Y { p!: Ref<P, "links">; }\n`,
  });
  const cat = buildCatalog(tmpTypes(files("name?: string;")));
  assert.equal(cat.references.filter((r) => r.target.end === "links").length, 2);
  assert.throws(() => buildCatalog(tmpTypes(files("links?: string;"))), (e) => e.id === "typecat.name_conflict");
});

test("text types are searched by grep unless named in @noGrep", () => {
  const dir = tmpTypes({
    "modules/x/module.ts": mod("x"),
    "modules/x/types.ts": `import { ns, hasContent, texts, noGrep } from "../../lib";\n@ns("x") @hasContent() @noGrep("ocr.txt") @texts("text.md:text/markdown", "ocr.txt:text/plain")\nexport class Scan { title!: string; }\n`,
  });
  const cat = buildCatalog(dir);
  assert.deepEqual(cat.textTypes.map((t) => [t.name, t.grep]), [["x:text.md", true], ["x:ocr.txt", false]]);
  const hidden = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, texts } from "../../lib";\n@ns("x") @texts("a:text/plain:noGrep")\nexport class A { t!: string; }\n` });
  assert.throws(() => buildCatalog(hidden), (e) => e.id === "typecat.bad_text");
  const unknown = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, texts, noGrep } from "../../lib";\n@ns("x") @noGrep("b") @texts("a:text/plain")\nexport class A { t!: string; }\n` });
  assert.throws(() => buildCatalog(unknown), (e) => e.id === "typecat.unknown_text");
});

test("@searchable marks attributes with a weight, @noSearch leaves text types out of the search", () => {
  const dir = tmpTypes({
    "modules/x/module.ts": mod("x"),
    "modules/x/types.ts": `import { ns, texts, noSearch, searchable, Int } from "../../lib";\n@ns("x") @noSearch("ocr") @texts("body:text/markdown", "ocr:text/plain")\nexport class Page { @searchable("A") title!: string; @searchable customer?: string; n?: Int; }\n`,
  });
  const cat = buildCatalog(dir);
  const page = cat.types.find((t) => t.name === "x:Page");
  assert.deepEqual(page.attributes.map((a) => [a.name, a.searchable]), [["title", "A"], ["customer", "B"], ["n", undefined]]);
  assert.deepEqual(cat.textTypes.map((t) => [t.name, t.search, t.grep]), [["x:body", undefined, true], ["x:ocr", false, true]]);
  const number = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, searchable, Int } from "../../lib";\n@ns("x")\nexport class A { @searchable n!: Int; }\n` });
  assert.throws(() => buildCatalog(number), (e) => e.id === "typecat.bad_searchable");
  const weight = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, searchable } from "../../lib";\n@ns("x")\nexport class A { @searchable("E" as any) t!: string; }\n` });
  assert.throws(() => buildCatalog(weight), (e) => e.id === "typecat.bad_searchable");
  const unknown = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, texts, noSearch } from "../../lib";\n@ns("x") @noSearch("b") @texts("a:text/plain")\nexport class A { t!: string; }\n` });
  assert.throws(() => buildCatalog(unknown), (e) => e.id === "typecat.unknown_text");
});

// Module repos outside the kernel: i3cm/module.ts with types/, aspects/, i18n/, ui/ below it.
const demoRepo = path.join(here, "fixtures/demo-module");

test("reads a module repo given from outside, with @i3cm aliases", () => {
  const cat = buildCatalog(typesDir, { modules: [demoRepo] });
  const thing = cat.types.find((t) => t.name === "demo:Thing");
  assert.ok(thing, "demo:Thing");
  const owner = cat.references.find((r) => r.name === "demo:Thing.owner");
  assert.equal(owner.target.type, "base:Person");
  const demo = cat.modules.find((m) => m.name === "demo");
  assert.deepEqual(demo.requires, ["base"]);
  assert.ok(demo.i18n.en.includes("demo-Thing-name"));
  assert.equal(demo.aspects[0].name, "demo:things");
  assert.equal(demo.profiles[0].name, "demo:clerk");
  // the modules from outside the kernel's types, for the server's module check
  assert.deepEqual(cat.external, ["demo"]);
  assert.deepEqual(buildCatalog(typesDir).external, []);
  // the i3cm directory itself works as well
  assert.ok(buildCatalog(typesDir, { modules: [path.join(demoRepo, "i3cm")] }).types.some((t) => t.name === "demo:Thing"));
});

test("copies the ui templates of module repos", () => {
  const cat = buildCatalog(typesDir, { modules: [demoRepo] });
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-ui-"));
  assert.deepEqual(copyUi(cat, out), ["demo.html"]);
  assert.ok(fs.readFileSync(path.join(out, "demo.html"), "utf8").includes("demo:Thing"));
});

test("rejects a module that requires a module not in the build", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-mod-"));
  fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
  fs.writeFileSync(path.join(repo, "i3cm/module.ts"), `export const module = { name: "late", requires: ["base", "missing"] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`);
  fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("late") export class A { x!: string; }\n`);
  assert.throws(() => buildCatalog(typesDir, { modules: [repo] }), (e) => e.id === "typecat.unknown_module" && e.params.requires === "missing");
});

test("rejects a module repo without i3cm/module.ts and a module given twice", () => {
  const empty = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-empty-"));
  assert.throws(() => buildCatalog(typesDir, { modules: [empty] }), (e) => e.id === "typecat.module_root");
  const copy = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-copy-"));
  fs.mkdirSync(path.join(copy, "i3cm"));
  fs.copyFileSync(path.join(demoRepo, "i3cm/module.ts"), path.join(copy, "i3cm/module.ts"));
  assert.throws(() => buildCatalog(typesDir, { modules: [demoRepo, copy] }), (e) => e.id === "typecat.duplicate_module");
  // the same repo given twice counts once
  assert.equal(buildCatalog(typesDir, { modules: [demoRepo, demoRepo] }).modules.filter((m) => m.name === "demo").length, 1);
});

test("passes rights paths, view filters and dropType through to the catalog", () => {
  const dir = tmpTypes({
    "modules/x/module.ts": `import type { ProfileDef } from "../../lib";\nexport const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles: ProfileDef[] = [{ name: "lead", rights: [{ sign: "+", art: ["write"], types: ["x:Req"], room: "root", when: "owner = %me" }] }];\n`,
    "modules/x/types.ts": `import { ns, hasContent, Ref } from "../../lib";\n@ns("x") export class Person { name!: string; }\n@ns("x") @hasContent() export class Doc { title!: string; req!: Ref<Req, "docs">; }\n@ns("x") export class Req { title!: string; owner?: Ref<Person, "reqs">; }\n`,
    "modules/x/aspects.ts": `import { aspect } from "../../lib";\nexport const reqs = aspect("reqs", { entry: { type: "x:Req", where: "owner = %me" }, nodes: { "x:Req": { subNodes: { docs: { path: "docs", folder: true, dropType: "x:Doc" } } } } });\n`,
  });
  const cat = buildCatalog(dir);
  const m = cat.modules.find((x) => x.name === "x");
  assert.equal(m.profiles[0].rights[0].when, "owner = %me");
  const a = m.aspects.find((x) => x.name === "x:reqs");
  assert.equal(a.entry.where, "owner = %me");
  assert.equal(a.nodes["x:Req"].subNodes[0].dropType, "x:Doc");
});

const extraRepo = path.join(here, "fixtures/demo-extra");

test("imports types of another module of the run as @i3cm/<module>; consts shared by aspects", () => {
  const cat = buildCatalog(typesDir, { modules: [demoRepo, extraRepo] });
  const tag = cat.types.find((t) => t.name === "extra:Tag");
  assert.ok(tag);
  assert.ok(cat.references.some((r) => r.name === "extra:Tag.thing" && r.target.type === "demo:Thing"));
  const extra = cat.modules.find((m) => m.name === "extra");
  assert.deepEqual(extra.aspects.map((a) => a.name), ["extra:byLabel", "extra:flat"]);
  for (const a of extra.aspects) assert.ok(a.nodes["extra:Tag"].tabs.some((t) => t.label === "thing"));
});

test("reads tabs of group nodes, one record per grouping level", () => {
  const dir = tmpTypes({
    "modules/m/module.ts": mod("m"),
    "modules/m/types.ts": `import { ns } from "../../lib";\n@ns("m") export class A {\n  x!: string;\n  y!: string;\n}\n`,
    "modules/m/aspects.ts": `import { aspect } from "../../lib";\nexport const v = aspect("v", { entry: { type: "m:A", groupBy: ["x", "y"], groupTabs: [{ all: { columns: { y: "y" } }, names: {} }] }, nodes: {} });\n`,
  });
  const cat = buildCatalog(dir);
  const a = cat.modules.find((m) => m.name === "m").aspects[0];
  assert.deepEqual(a.entry.groupTabs, [[{ label: "all", columns: [{ label: "y", path: "y" }] }, { label: "names", columns: [] }]]);
  const bad = tmpTypes({
    "modules/m/module.ts": mod("m"),
    "modules/m/types.ts": `import { ns } from "../../lib";\n@ns("m") export class A {\n  x!: string;\n}\n`,
    "modules/m/aspects.ts": `import { aspect } from "../../lib";\nexport const v = aspect("v", { entry: { type: "m:A", groupBy: ["x"], groupTabs: [{}, {}] }, nodes: {} });\n`,
  });
  assert.throws(() => buildCatalog(bad), (e) => e.id === "aspect.bad_group_tabs");
  // a level that is not a record, and an empty tab name
  for (const tabs of [`["all"]`, `[{ "": {} }]`, `[{ all: "y" }]`]) {
    const wrong = tmpTypes({
      "modules/m/module.ts": mod("m"),
      "modules/m/types.ts": `import { ns } from "../../lib";\n@ns("m") export class A {\n  x!: string;\n}\n`,
      "modules/m/aspects.ts": `import { aspect } from "../../lib";\nexport const v = aspect("v", { entry: { type: "m:A", groupBy: ["x"], groupTabs: ${tabs} as any }, nodes: {} });\n`,
    });
    assert.throws(() => buildCatalog(wrong), (e) => e.id === "aspect.bad_group_tabs", tabs);
  }
});

test("check mode collects all issues with positions instead of stopping at the first", () => {
  const dir = tmpTypes({
    "modules/m/module.ts": mod("m"),
    "modules/m/types.ts": `import { ns, indexed } from "../../lib";\n@ns("m") export class A {\n  @indexed ok!: string;\n  @wrong bad!: string;\n}\n@ns("m") export class B {\n  _reserved!: string;\n  fine!: string;\n}\nfunction wrong(_t: unknown, _k: string) {}\n`,
  });
  const issues = [];
  const cat = buildCatalog(dir, { issues });
  const ids = issues.map((i) => i.error_id).sort();
  assert.deepEqual(ids, ["typecat.reserved_name", "typecat.unknown_decorator"]);
  const deco = issues.find((i) => i.error_id === "typecat.unknown_decorator");
  assert.equal(deco.line, 4);
  assert.ok(deco.file.endsWith("modules/m/types.ts"));
  // the rest of the build goes on: both classes are there, without the faulty attributes
  assert.deepEqual(cat.types.find((t) => t.name === "m:A").attributes.map((a) => a.name), ["ok"]);
  assert.deepEqual(cat.types.find((t) => t.name === "m:B").attributes.map((a) => a.name), ["fine"]);
  assert.equal(cat.positions["type:m:B"].line, 6);
});

test("check mode reports TypeScript diagnostics with file, line and column", () => {
  const dir = tmpTypes({ "modules/m/module.ts": mod("m"), "modules/m/types.ts": `import { ns } from "../../lib";\n@ns("m") export class A {\n  x!: Missing;\n}\n` });
  const issues = [];
  buildCatalog(dir, { issues });
  const ts = issues.find((i) => i.source === "typescript");
  assert.ok(ts, JSON.stringify(issues));
  assert.equal(ts.line, 3);
  assert.equal(ts.column, 7);
});

test("code inside UI template snippets is a warning, not an error", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-ui-"));
  fs.cpSync(demoRepo, repo, { recursive: true });
  const f = path.join(repo, "i3cm/ui/demo.html");
  fs.writeFileSync(f, fs.readFileSync(f, "utf8") + '\n<template data-page="demo"><button onclick="x()">x</button><script>y()</script></template>\n');
  const issues = checkUi(buildCatalog(typesDir, { modules: [repo] }));
  assert.equal(issues.length, 2);
  assert.ok(issues.every((i) => i.severity === "warning" && i.error_id === "ui.inline_code" && i.file === f && path.isAbsolute(i.file) && i.line > 0), "absolute path, as the studio reads it");
  assert.deepEqual(checkUi(buildCatalog(typesDir, { modules: [demoRepo] })), [], "clean fixture has no warnings");
});

test("a carrier belongs to the namespace of its module", () => {
  const ok = tmpTypes({ "modules/x/module.ts": mod("x") + `export const carriers = [ { name: "system", profiles: [] } ];\n`, "modules/x/types.ts": `import { ns } from "../../lib";\n@ns("x")\nexport class A { t!: string; }\n` });
  assert.equal(buildCatalog(ok).modules.find((m) => m.name === "x").carriers[0].name, "x:system");
  const bad = tmpTypes({ "modules/x/module.ts": mod("x") + `export const carriers = [ { name: "y:system", profiles: [] } ];\n`, "modules/x/types.ts": `import { ns } from "../../lib";\n@ns("x")\nexport class A { t!: string; }\n` });
  assert.throws(() => buildCatalog(bad), (e) => e.id === "typecat.foreign_carrier_name");
});

test("@rightsRelevant is ignored with a warning", () => {
  const dir = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, rightsRelevant, Ref } from "../../lib";\n@ns("x")\nexport class A { @rightsRelevant owner?: Ref<A, "ownedAs">; }\n` });
  const issues = [];
  const cat = buildCatalog(dir, { issues });
  const r = cat.references.find((x) => x.name === "x:A.owner");
  assert.ok(r && !("rightsRelevant" in r));
  assert.ok(issues.some((i) => i.severity === "warning" && i.error_id === "ref.rights_relevant_ignored"));
});

test("@mutual makes both ends data; next to @partOf it is implied", () => {
  const dir = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, mutual, partOf, Ref } from "../../lib";\n@ns("x")\nexport class A { @mutual peer?: Ref<A, "peerOf">; plain?: Ref<A, "plainOf">; @mutual @partOf whole?: Ref<A, "parts">; }\n` });
  const issues = [];
  const cat = buildCatalog(dir, { issues });
  assert.equal(cat.references.find((x) => x.name === "x:A.peer").mutual, true);
  assert.ok(!("mutual" in cat.references.find((x) => x.name === "x:A.plain")));
  assert.ok(!("mutual" in cat.references.find((x) => x.name === "x:A.whole")), "partOf carries it already");
  assert.ok(issues.some((i) => i.severity === "warning" && i.error_id === "reference.mutual_implied"));
});

test("warns when a profile may write what its own condition depends on (self service)", () => {
  const types = `import { ns, Ref } from "../../lib";\n@ns("m") export class Team { leader?: string; name!: string; }\n@ns("m") export class Request { status!: string; team?: Ref<Team, "requests">; }\n`;
  const profiles = (selfService) => `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [
    { name: "lead", ${selfService} rights: [ { sign: "+", art: ["read", "write"], types: ["m:Request"], room: "root", when: "team.leader = 'x' and status = 'open'" },
                                    { sign: "+", art: ["write"], types: ["m:Team"], room: "root" } ] },
    { name: "clerk", rights: [ { sign: "+", art: ["write"], types: ["m:Request"], room: "root" } ] },
  ];\n`;
  const cat = buildCatalog(tmpTypes({ "modules/m/module.ts": profiles(""), "modules/m/t.ts": types }));
  const issues = checkSelfService(cat);
  const w = issues.filter((i) => i.error_id === "rights.self_service");
  // lead writes m:Team.leader and m:Request.status/team, which its own condition reads: warnings
  assert.ok(w.some((i) => i.severity === "warning" && i.params.profile === "m:lead" && i.params.type === "m:Team" && i.params.name === "leader"), JSON.stringify(w));
  // clerk writes m:Request.status, which lead's condition reads: a hint only
  assert.ok(w.some((i) => i.severity === "info" && i.params.profile === "m:clerk" && i.params.condition === "m:lead" && i.params.name === "status"), JSON.stringify(w));
  // an administering profile with a reason is silent
  const quiet = checkSelfService(buildCatalog(tmpTypes({ "modules/m/module.ts": profiles(`selfService: "leads hand over teams",`), "modules/m/t.ts": types })));
  assert.ok(!quiet.some((i) => i.params.profile === "m:lead"), JSON.stringify(quiet));
  // a reason of blanks is no reason
  const blank = checkSelfService(buildCatalog(tmpTypes({ "modules/m/module.ts": profiles(`selfService: "  ",`), "modules/m/t.ts": types })));
  assert.ok(blank.some((i) => i.params.profile === "m:lead"), JSON.stringify(blank));
});

test("self service: rights of included profiles, named filters with hyphens, no write through a subtype", () => {
  const types = `import { ns } from "../../lib";\n@ns("m") export class Doc { owner?: string; }\n@ns("m") export class Memo extends Doc { note?: string; }\n`;
  const mod = `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];
export const filters = { "my-docs": { type: "m:Doc", where: "owner = 'x'" } };
export const profiles = [
    { name: "reader", rights: [ { sign: "+", art: ["read"], types: ["m:Doc"], room: "root", when: "@my-docs" } ] },
    { name: "editor", rights: [ { sign: "+", art: ["write"], types: ["m:Doc"], room: "root" } ] },
    { name: "lead", includes: ["m:reader", "m:editor"], rights: [] },
    { name: "memo", rights: [ { sign: "+", art: ["write"], types: ["m:Memo"], room: "root" } ] },
  ];\n`;
  const w = checkSelfService(buildCatalog(tmpTypes({ "modules/m/module.ts": mod, "modules/m/t.ts": types })));
  // the filter is expanded despite the hyphen; lead gets write and the condition by inclusion
  assert.ok(w.some((i) => i.severity === "warning" && i.params.profile === "m:lead" && i.params.name === "owner"), JSON.stringify(w));
  assert.ok(w.some((i) => i.severity === "info" && i.params.profile === "m:editor"), JSON.stringify(w));
  // write on the subtype does not write the supertype's attribute
  assert.ok(!w.some((i) => i.params.profile === "m:memo"), JSON.stringify(w));
});

test("hooks on filters, contents and texts are accepted, malformed hooks refused", () => {
  const base = (hooks) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = [{ name: "h" }];\nexport const filters = { done: { type: "m:A", where: "s = 'done'" } };\nexport const hooks = ${hooks};\n`,
    "modules/m/t.ts": `import { ns, hasContent, texts } from "../../lib";\n@ns("m") @hasContent() @texts("sum:text/plain") export class A { s?: string; }\n`,
  });
  const cat = buildCatalog(base(`[{ filter: "@done", on: "enter", op: "h" }, { type: "m:A", on: "content", op: "h" }, { type: "m:A", on: "text", textType: "m:sum", op: "h" }]`));
  assert.deepEqual(cat.modules.find((m) => m.name === "m").hooks.map((h) => h.phase), ["after", "after", "after"]);
  assert.throws(() => buildCatalog(base(`[{ filter: "@done", on: "enter", phase: "before", op: "h" }]`)), (e) => e.id === "typecat.bad_hook");
  assert.throws(() => buildCatalog(base(`[{ type: "m:A", on: "enter", op: "h" }]`)), (e) => e.id === "typecat.bad_hook");
  assert.throws(() => buildCatalog(base(`[{ type: "m:A", on: "update", textType: "m:sum", op: "h" }]`)), (e) => e.id === "typecat.bad_hook");
});

test("named filters with first: shape checked and normalised, no hooks on them", () => {
  const base = (first, hooks = "[]") => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = [{ name: "h" }];\nexport const filters = { open: { type: "m:A", where: "s = 'open'" }, win: { type: "m:A", where: "@open", first: ${first} } };\nexport const hooks = ${hooks};\n`,
    "modules/m/t.ts": `import { ns } from "../../lib";\n@ns("m") export class A { s?: string; box?: string; rank?: string; }\n`,
  });
  const cat = buildCatalog(base(`{ n: 20, per: "box", order: ["rank  desc", "_createdAt"] }`));
  const f = cat.modules.find((m) => m.name === "m").filters.find((x) => x.name === "m:win");
  assert.deepEqual(f.first, { n: 20, per: ["box"], order: ["rank desc", "_createdAt"] });
  assert.equal(cat.modules.find((m) => m.name === "m").filters.find((x) => x.name === "m:open").first, undefined);
  for (const bad of [`{ n: 0 }`, `{ n: 1001 }`, `{ n: 1.5 }`, `{ n: 1, per: ["box desc"] }`, `{ n: 1, order: ["rank up"] }`, `{ n: 1, per: ["a", "b", "c", "d"] }`, `{ n: 1, by: "box" }`, `{ n: 1, per: ["a.b"] }`])
    assert.throws(() => buildCatalog(base(bad)), (e) => e.id === "filter.bad_first", bad);
  // a hook on the window is refused, one on its base condition is fine
  const issues = [];
  buildCatalog(base(`{ n: 1 }`, `[{ filter: "@win", on: "enter", op: "h" }]`), { issues });
  assert.ok(issues.some((i) => i.error_id === "filter.not_bindable" && i.params.filter === "m:win"), JSON.stringify(issues));
  buildCatalog(base(`{ n: 1 }`, `[{ filter: "@open", on: "enter", op: "h" }]`));
});

test("named filters of open work: openWork passed through, no %me in them or in the filters they use", () => {
  const base = (filters) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const filters = ${filters};\n`,
    "modules/m/t.ts": `import { ns } from "../../lib";\n@ns("m") export class A { s?: string; }\n`,
  });
  const cat = buildCatalog(base(`{ busy: { type: "m:A", where: "s = 'busy' and _createdAt < now()", openWork: true }, open: { type: "m:A", where: "s = 'open'", openWork: false }, mine: { type: "m:A", where: "_createdBy = %me" } }`));
  const fs_ = cat.modules.find((m) => m.name === "m").filters;
  assert.equal(fs_.find((x) => x.name === "m:busy").openWork, true);
  assert.ok(!("openWork" in fs_.find((x) => x.name === "m:open")), "false is left out");
  assert.ok(!("openWork" in fs_.find((x) => x.name === "m:mine")), "%me stays allowed without openWork");
  // %me in the filter itself, through a named filter it uses; '%me' inside a text literal is no %me
  assert.throws(() => buildCatalog(base(`{ w: { type: "m:A", where: "_createdBy = %me", openWork: true } }`)), (e) => e.id === "filter.open_work_me" && e.params.filter === "m:w");
  assert.throws(() => buildCatalog(base(`{ mine: { type: "m:A", where: "_createdBy = %me" }, w: { type: "m:A", where: "@mine and s = 'x'", openWork: true } }`)), (e) => e.id === "filter.open_work_me");
  buildCatalog(base(`{ w: { type: "m:A", where: "s = '%me'", openWork: true } }`));
  assert.throws(() => buildCatalog(base(`{ w: { type: "m:A", where: "s = 'x'", openWork: "yes" } }`)), (e) => e.id === "filter.bad_open_work");
});

test("lifecycle hooks need a semantic version of the module", () => {
  const base = (version) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[]${version} };\nexport const rooms: string[] = [];\nexport const profiles = [{ name: "w", rights: [] }];\nexport const carriers = [{ name: "system", profiles: ["w"] }];\nexport const operations = [{ name: "h" }];\nexport const hooks = [{ on: "upgrade", op: "h" }];\n`,
    "modules/m/t.ts": `import { ns } from "../../lib";\n@ns("m") export class A { s?: string; }\n`,
  });
  assert.equal(buildCatalog(base(`, version: "1.2.0-rc.1"`)).modules.find((m) => m.name === "m").version, "1.2.0-rc.1");
  assert.throws(() => buildCatalog(base("")), (e) => e.id === "typecat.lifecycle_version", "no version");
});

test("mandatory: \"development\" goes into the catalog as the word, with developmentOnly; minKernel as given", () => {
  const cat = (fields) => buildCatalog(tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[]${fields} };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`,
  })).modules.find((m) => m.name === "m");
  const dev = cat(`, mandatory: "development", developmentOnly: true, minKernel: "0.12.1"`);
  assert.equal(dev.mandatory, "development");
  assert.equal(dev.developmentOnly, true);
  assert.equal(dev.minKernel, "0.12.1");
  assert.equal(cat(`, mandatory: true`).mandatory, true);
  assert.equal(cat(`, mandatory: false`).mandatory, false);
  const plain = cat("");
  assert.equal(plain.mandatory, false);
  assert.ok(!("minKernel" in plain), "no minKernel unless the module names one");
  assert.throws(() => cat(`, mandatory: "development"`), (e) => e.id === "typecat.mandatory", "needs developmentOnly");
  assert.throws(() => cat(`, mandatory: "always", developmentOnly: true`), (e) => e.id === "typecat.mandatory");
  assert.equal(cat(`, minKernel: "0.13.0-alpha.2"`).minKernel, "0.13.0-alpha.2", "a pre-release as given");
  assert.equal(cat(`, minKernel: "1.0.0-rc.1.x-y"`).minKernel, "1.0.0-rc.1.x-y");
  for (const bad of [`">=0.12.1"`, `"0.12"`, `"0.12.1-"`, `"0.12.1-rc..1"`, `"0.12.1-01"`, `"0.12.1+build.5"`, `"0.12.1-rc_1"`, `12`])
    assert.throws(() => cat(`, minKernel: ${bad}`), (e) => e.id === "typecat.min_kernel", bad);
  assert.deepEqual(cat(`, kernelFeatures: ["module-transactions", "tenant-time"]`).kernelFeatures, ["module-transactions", "tenant-time"]);
  assert.ok(!("kernelFeatures" in plain), "no kernelFeatures unless the module names some");
  assert.ok(!("kernelFeatures" in cat(`, kernelFeatures: [] as string[]`)), "an empty list is left out");
  for (const bad of [`"module-transactions"`, `["Module"]`, `[1]`, `["a b"]`])
    assert.throws(() => cat(`, kernelFeatures: ${bad}`), (e) => e.id === "typecat.kernel_features", bad);
});

test("hooks on links (with end) and in phase commit; @uniqueIn(\"room\")", () => {
  const base = (hooks, attr = "@uniqueIn(\"room\") s?: string;") => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = [{ name: "h" }];\nexport const hooks = ${hooks};\n`,
    "modules/m/t.ts": `import { ns, Ref, uniqueIn } from "../../lib";\n@ns("m") export class A { ${attr} up?: Ref<A, "down">; }\n`,
  });
  const cat = buildCatalog(base(`[{ type: "m:A", on: "link", end: "up", op: "h" }, { type: "m:A", on: "update", phase: "commit", op: "h" }]`));
  assert.deepEqual(cat.modules.find((m) => m.name === "m").hooks.map((h) => [h.on, h.phase, h.end]), [["link", "after", "up"], ["update", "commit", undefined]]);
  const s = cat.types.find((t) => t.name === "m:A").attributes.find((a) => a.name === "s");
  assert.deepEqual([s.uniqueIn, s.indexed, s.unique], ["room", true, false]);
  assert.throws(() => buildCatalog(base(`[{ type: "m:A", on: "link", op: "h" }]`)), (e) => e.id === "typecat.bad_hook", "a link hook needs an end");
  assert.throws(() => buildCatalog(base(`[{ type: "m:A", on: "update", end: "up", op: "h" }]`)), (e) => e.id === "typecat.bad_hook", "end only on link hooks");
});

// The kernel resolves the end of a link hook by its bare name over the type and every type it can
// share an object with (paths::step); typecat refuses what the kernel would refuse on load.
test("the end of a link hook names one reference end over the type and the types it requires", () => {
  const dir = (hooks) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = [{ name: "guard" }];\nexport const hooks = ${hooks};\n`,
    "modules/m/t.ts": `import { ns, Ref, requires, imprintsOn } from "../../lib";
@ns("m") export class Space { title!: string; }
@ns("m") export class Host { title!: string; room?: Ref<Space, "hosts">; }
@ns("m") @requires(Host) export class Facet { room?: Ref<Space, "facets">; desk?: Ref<Space, "desks">; }
@ns("m") @imprintsOn(Host) export class Stamp { room?: Ref<Space, "stamps">; }
@ns("m") export class Other { title!: string; room?: Ref<Space, "others">; }
`,
  });
  const hook = (type, end, on = "link") => `[{ type: "${type}", on: "${on}", end: "${end}", phase: "before", op: "guard" }]`;
  // facet and host both declare room: the kernel refuses the module on load
  for (const [type, on] of [["m:Facet", "link"], ["m:Facet", "unlink"], ["m:Host", "link"], ["m:Stamp", "link"]])
    assert.throws(() => buildCatalog(dir(hook(type, "room", on))), (e) => e.id === "path.ambiguous" && e.params.type === type && e.params.name === "room"
      && e.params.module === "m" && e.params.op === "guard" && /rename the end/.test(e.hint) && /opposite end/.test(e.hint), `${type} ${on}`);
  // unique ends: the facet's own, an unrelated type's, the opposite end at the target
  for (const [type, end] of [["m:Facet", "desk"], ["m:Other", "room"], ["m:Space", "facets"]])
    assert.ok(buildCatalog(dir(hook(type, end))), `${type}.${end}`);
  assert.throws(() => buildCatalog(dir(hook("m:Facet", "nope"))), (e) => e.id === "path.unknown_step");
  assert.throws(() => buildCatalog(dir(hook("m:Nope", "room"))), (e) => e.id === "hook.unknown_type");
  assert.throws(() => buildCatalog(dir(`[{ type: "m:Nope", on: "update", op: "guard" }]`)), (e) => e.id === "hook.unknown_type");
  // typecat check --server none (module CI) fails with the kernel's error id, at module.ts
  const d = dir(hook("m:Facet", "room"));
  const r = spawnSync(process.execPath, [path.join(here, "../typecat.mjs"), "check", d, "--server", "none"], { encoding: "utf8" });
  assert.equal(r.status, 1, r.stderr);
  const out = JSON.parse(r.stdout);
  const issue = out.issues.find((i) => i.error_id === "path.ambiguous");
  assert.ok(issue, JSON.stringify(out.issues));
  assert.equal(issue.file, path.join(d, "modules/m/module.ts"));
  assert.match(issue.hint, /rename the end/);
  assert.equal(out.catalog, null);
});

test("resolveEnd counts the ends of supertypes, required, brought and imprinted types as the kernel does", async () => {
  const { resolveEnd, checkSteps } = await import("../typecat.mjs");
  const type = (name, more = {}) => ({ name, extends: null, attributes: [], requires: { mode: "any", types: [] }, imprintsOn: [], brings: [], ...more });
  const ref = (name, holder, end, target, back) => ({ name, holder: { type: holder, end, min: 0, max: 1 }, target: { type: target, end: back, min: 0, max: null } });
  const cat = {
    modules: [],
    types: [type("a:R"), type("a:Base"), type("b:Sub", { extends: "a:Base" }), type("a:Host"), type("a:Bag", { brings: ["a:Host"] }), type("a:Free")],
    references: [ref("a:Base.owner", "a:Base", "owner", "a:R", "bases"), ref("b:Sub.owner", "b:Sub", "owner", "a:R", "subs"),
      ref("a:Host.tag", "a:Host", "tag", "a:R", "hosts"), ref("a:Bag.tag", "a:Bag", "tag", "a:R", "bags"), ref("a:Free.tag", "a:Free", "tag", "a:R", "frees")],
  };
  assert.throws(() => resolveEnd(cat, "b:Sub", "owner"), (e) => e.id === "path.ambiguous");
  assert.throws(() => resolveEnd(cat, "a:Base", "owner"), (e) => e.id === "path.ambiguous", "a subtype's end counts at the supertype too");
  assert.throws(() => resolveEnd(cat, "a:Host", "tag"), (e) => e.id === "path.ambiguous", "brings");
  assert.deepEqual(resolveEnd(cat, "a:Free", "tag"), { reference: "a:Free.tag", fromHolder: true, to: "a:R" });
  assert.deepEqual(resolveEnd(cat, "a:R", "frees"), { reference: "a:Free.tag", fromHolder: false, to: "a:Free" });
  assert.throws(() => resolveEnd(cat, "a:Free", "nope"), (e) => e.id === "path.unknown_step");
  // a folder with a dropType steps over one reference end, as the kernel checks it
  const folder = (path, dropType = "a:R") => ({ ...cat, modules: [{ name: "a", hooks: [], aspects: [{ name: "a:v", nodes: { "a:Free": { subNodes: [{ label: "f", path, folder: true, dropType }] } } }] }] });
  assert.deepEqual(checkSteps(folder("tag")), []);
  assert.deepEqual(checkSteps(folder("nope")).map((e) => e.id), ["aspect.bad_drop"]);
  assert.deepEqual(checkSteps(folder("tag", "a:Nope")).map((e) => e.id), ["aspect.bad_drop"]);
});

test("@uniqueIn(\"room\", attr) on a class: unique among the carriers of the type", () => {
  const types = (deco) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`,
    "modules/m/t.ts": `import { ns, uniqueIn } from "../../lib";\n@ns("m") export class A { h?: string; }\n@ns("m") ${deco} export class B extends A { }\n`,
  });
  const cat = buildCatalog(types(`@uniqueIn("room", "h")`));
  assert.deepEqual(cat.types.find((t) => t.name === "m:B").uniqueInRoom, ["h"]);
  assert.equal(cat.types.find((t) => t.name === "m:A").uniqueInRoom, undefined);
  // a scope other than "room": the types refuse it already, typecat as well
  assert.throws(() => buildCatalog(types(`@uniqueIn("tenant" as "room", "h")`)), (e) => e.id === "typecat.bad_unique_in");
});

test("@identifying: with @unique or @uniqueIn, on an attribute or a class", () => {
  const types = (cls, attrs) => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`,
    "modules/m/t.ts": `import { ns, unique, uniqueIn, identifying } from "../../lib";\n@ns("m") export class A { ${attrs} h?: string; }\n@ns("m") ${cls} export class B extends A { }\n`,
  });
  const cat = buildCatalog(types(`@uniqueIn("room", "h") @identifying("h")`, `@unique @identifying id?: string; @uniqueIn("room") @identifying k?: string; @unique free?: string;`));
  const a = cat.types.find((t) => t.name === "m:A").attributes;
  assert.deepEqual(a.map((x) => [x.name, x.identifying]), [["id", true], ["k", true], ["free", undefined], ["h", undefined]]);
  assert.deepEqual(cat.types.find((t) => t.name === "m:B").identifying, ["h"]);
  assert.throws(() => buildCatalog(types(``, `@identifying id?: string;`)), (e) => e.id === "typecat.bad_identifying", "without @unique");
  assert.throws(() => buildCatalog(types(`@identifying("h")`, ``)), (e) => e.id === "typecat.bad_identifying", "the class names no @uniqueIn");
});

test("check mode runs the server's catalog check and reports its errors", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-srv-"));
  const fake = (out, code) => {
    const p = path.join(dir, `srv-${code}.sh`);
    fs.writeFileSync(p, `#!/bin/sh\necho '${out}'\nexit ${code}\n`, { mode: 0o755 });
    return p;
  };
  assert.deepEqual(serverCheck({ modules: [] }, fake('{"ok": true}', 0)), []);
  const issues = serverCheck({ modules: [] }, fake('{"ok": false, "error_id": "profile.foreign_room", "description": "x", "params": {"room": "r"}}', 1));
  assert.deepEqual(issues.map((i) => [i.severity, i.source, i.error_id]), [["error", "server", "profile.foreign_room"]]);
  const skipped = serverCheck({ modules: [] }, path.join(dir, "no-such-server"));
  assert.deepEqual(skipped.map((i) => [i.severity, i.error_id]), [["warning", "typecat.server_check_skipped"]]);
});

test("check mode runs the server's module check on the parts of the modules given", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-srv-"));
  const script = (body) => {
    const p = path.join(dir, `srv-${Math.random().toString(36).slice(2)}.sh`);
    fs.writeFileSync(p, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    return p;
  };
  const cat = { format: 1, modules: [{ name: "base" }, { name: "m", requires: [] }], types: [{ name: "base:Room" }, { name: "m:A" }],
    references: [{ name: "m:r" }], textTypes: [] };
  Object.defineProperty(cat, "external", { value: ["m"], enumerable: false });
  // the parts: the kernel's catalog without the module, the module's part on its own
  const { base, parts } = splitCatalog(cat, ["m"]);
  assert.deepEqual(base.modules.map((m) => m.name), ["base"]);
  assert.deepEqual(base.types.map((t) => t.name), ["base:Room"]);
  assert.deepEqual(parts.map((p) => [p.modules[0].name, p.types.map((t) => t.name), p.references.map((r) => r.name)]), [["m", ["m:A"], ["m:r"]]]);
  // the call: --catalog <kernel part> module check --no-bundled <m.json>; its errors become issues
  const args = path.join(dir, "args");
  const report = JSON.stringify({ ok: false, errors: [{ module: "m", error_id: "module.kernel_too_old", description: "x" }] });
  const issues = serverCheck(cat, script(`echo "$@" > ${args}\ncat <<'EOF'\n${report}\nEOF\nexit 1`));
  assert.deepEqual(issues.map((i) => [i.source, i.error_id, i.params.module]), [["server", "module.kernel_too_old", "m"]]);
  assert.match(fs.readFileSync(args, "utf8"), /^--catalog \S+kernel-catalog\.json module check --no-bundled \S+\/m\.json$/m);
  // a server without `module check` (exit 2, no report): the whole catalog's check
  const old = script(`if [ "$3" = module ]; then echo "error: unrecognized subcommand" >&2; exit 2; fi\necho '{"ok": false, "error_id": "aspect.unknown_name", "description": "y"}'\nexit 1`);
  assert.deepEqual(serverCheck(cat, old).map((i) => i.error_id), ["aspect.unknown_name"]);
  // any other failure without a report is no reason to fall back to the weaker check
  const broken = script(`if [ "$3" = module ]; then echo "cannot read x" >&2; exit 2; fi\necho '{"ok": true}'`);
  assert.deepEqual(serverCheck(cat, broken).map((i) => i.error_id), ["typecat.server_check_failed"]);
});

// ---- browser code of modules (i3cm/ui/**/*.ts) ----
import { compileUi, checkUiCode } from "../ui.mjs";
const uiRepo = path.join(here, "fixtures/test-module");

test("module browser code: translated per file, relative .ts imports become .js, entry in the catalog", () => {
  const cat = buildCatalog(typesDir, { modules: [uiRepo] });
  assert.equal(cat.modules.find((m) => m.name === "test").ui, "test.js");
  assert.equal(cat.modules.find((m) => m.name === "base").ui, undefined);
  const { files, issues } = compileUi("test", path.join(uiRepo, "i3cm/ui"));
  assert.deepEqual(issues, []);
  assert.deepEqual(files.map(([f]) => f), ["hello.js", "test.js"]);
  const entry = files.find(([f]) => f === "test.js")[1].toString();
  assert.ok(entry.includes('from "./hello.js"') && !entry.includes(".ts\""));
  assert.ok(!files.find(([f]) => f === "hello.js")[1].toString().includes(": void"), "types are gone");
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uicode-"));
  assert.deepEqual(copyUi(cat, out), ["test.html", "test/hello.js", "test/test.js"]);
  assert.deepEqual(checkUiCode(cat), []);
});

test("module browser code: tag outside the namespace, foreign import and syntax error are reported", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uibad-"));
  fs.writeFileSync(path.join(dir, "test.ts"), 'import x from "lodash";\nimport { el } from "@i3cm/ui";\nimport "./ok.ts";\ncustomElements.define("hello-world", class extends HTMLElement {});\nwindow.customElements.define("test-fine", class extends HTMLElement {});\n');
  fs.writeFileSync(path.join(dir, "ok.ts"), "export const a = 1;\n");
  fs.writeFileSync(path.join(dir, "broken.ts"), "export const = ;\n");
  const { issues } = compileUi("test", dir);
  const ids = issues.map((i) => `${i.error_id} ${path.relative(dir, i.file)}:${i.line}`).sort();
  assert.deepEqual(ids, ["ui.compile_error broken.ts:1", "ui.import test.ts:1", "ui.tag_name test.ts:4"]);
  assert.equal(issues.find((i) => i.error_id === "ui.tag_name").params.tag, "hello-world");
  // file names are absolute (the studio turns them into <module>:i3cm/ui/…)
  assert.ok(issues.every((i) => path.isAbsolute(i.file)));
});

test("module browser code: own imports must exist, carry their extension and stay inside; only specifiers are rewritten", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uiimp-"));
  fs.mkdirSync(path.join(dir, "sub"));
  fs.writeFileSync(path.join(dir, "test.js"), 'import "./missing.ts";\nimport "./helper";\nimport "../../lib/client.js";\nimport { b } from "./sub/b.mjs";\nexport const s = "./sub/b.mjs";\nexport const c = b;\n');
  fs.writeFileSync(path.join(dir, "sub/b.mjs"), "export const b = 2;\n");
  const { issues, files } = compileUi("test", dir);
  const ids = issues.map((i) => `${i.error_id} ${i.line}`).sort();
  assert.deepEqual(ids, ["ui.import 1", "ui.import 2", "ui.import 3"]);
  const out = files.find(([f]) => f === "test.js")[1].toString();
  assert.ok(out.includes('from "./sub/b.js"'), out);
  assert.ok(out.includes('"./sub/b.mjs"'), "a plain string stays as it is");
  assert.ok(files.some(([f]) => f === "sub/b.js"));
});

test("module browser code: more than 5 MiB is ui.too_large", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uibig-"));
  fs.writeFileSync(path.join(dir, "test.js"), `export const big = "${"x".repeat(5 * 1024 * 1024 + 10)}";\n`);
  assert.deepEqual(compileUi("test", dir).issues.map((i) => i.error_id), ["ui.too_large"]);
});

test("pack puts the translated browser code under ui/<name>/ with SHA256SUMS, never the .ts sources there", () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uipack-"));
  pack({ typesDir, repo: uiRepo, version: "0.1.0", out });
  const tgz = zlib.gunzipSync(fs.readFileSync(path.join(out, "test-0.1.0.tar.gz")));
  const names = [];
  for (let o = 0; o + 512 <= tgz.length; ) {
    const name = tgz.subarray(o, o + 100).toString().replace(/\0.*$/s, "");
    if (!name) break;
    const size = parseInt(tgz.subarray(o + 124, o + 136).toString().replace(/\0.*$/s, "").trim() || "0", 8);
    names.push(name);
    o += 512 + Math.ceil(size / 512) * 512;
  }
  for (const n of ["ui/test.html", "ui/test/test.js", "ui/test/hello.js", "i18n/de.ftl", "SHA256SUMS"]) assert.ok(names.includes(n), n);
  assert.ok(!names.some((n) => n.startsWith("ui/") && n.endsWith(".ts")), "no TypeScript under ui/");
});

test("refuses detours to a guardian profile: includes, carriers, a second module base", () => {
  const mk = (moduleTs) => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-guard2-"));
    fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
    fs.writeFileSync(path.join(repo, "i3cm/module.ts"), moduleTs);
    fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("boss") export class A { x!: string; }\n`);
    return repo;
  };
  const head = `export const module = { name: "boss", requires: ["base"] };\nexport const rooms: string[] = [];\n`;
  const inc = mk(head + `export const profiles = [{ name: "a", includes: ["boss:b"], rights: [] }, { name: "b", includes: ["base:admin"], rights: [] }];\n`);
  assert.throws(() => buildCatalog(typesDir, { modules: [inc] }), (e) => e.id === "profile.guardian_not_allowed" && e.params.module === "boss");
  const carrier = mk(head + `export const profiles = [];\nexport const carriers = [{ name: "agent", profiles: ["base:admin"] }];\n`);
  assert.throws(() => buildCatalog(typesDir, { modules: [carrier] }), (e) => e.id === "profile.guardian_not_allowed" && e.params.carrier === "boss:agent");
  const plain = mk(head + `export const profiles = [{ name: "r", includes: [], rights: [] }];\n`);
  assert.ok(buildCatalog(typesDir, { modules: [plain] }).modules.some((m) => m.name === "boss"));
});

test("refuses a guardian profile outside the module base, also with mandatory: true", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-guard-"));
  fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
  fs.writeFileSync(path.join(repo, "i3cm/module.ts"), `export const module = { name: "boss", requires: ["base"], mandatory: true };\nexport const rooms: string[] = [];\nexport const profiles = [{ name: "all", guardian: true, rights: [] }];\n`);
  fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("boss") export class A { x!: string; }\n`);
  assert.throws(() => buildCatalog(typesDir, { modules: [repo] }), (e) => e.id === "profile.guardian_not_allowed" && e.params.module === "boss");
  // base keeps its guardian
  assert.ok(buildCatalog(typesDir).modules.find((m) => m.name === "base").profiles.some((p) => p.guardian));
});

test("operations for hooks only: kept in the catalog, need a hook, never scheduled, no data source", () => {
  const base = (ops, hooks, schedules = "[]") => tmpTypes({
    "modules/m/module.ts": `export const module = { name: "m", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = ${ops};\nexport const hooks = ${hooks};\nexport const schedules = ${schedules};\n`,
    "modules/m/t.ts": `import { ns } from "../../lib";\n@ns("m") export class A { s?: string; }\n`,
  });
  const cat = buildCatalog(base(`[{ name: "h", hookOnly: true }, { name: "g" }]`, `[{ type: "m:A", on: "update", op: "h" }]`));
  const ops = cat.modules.find((m) => m.name === "m").operations;
  assert.deepEqual(ops.map((o) => [o.name, o.hookOnly ?? false]), [["h", true], ["g", false]]);
  assert.throws(() => buildCatalog(base(`[{ name: "h", hookOnly: true }]`, `[]`)), (e) => e.id === "typecat.hook_only_unused");
  assert.throws(() => buildCatalog(base(`[{ name: "h", hookOnly: true }]`, `[{ type: "m:A", on: "update", op: "h" }]`, `[{ op: "h", rrule: "FREQ=DAILY" }]`)), (e) => e.id === "typecat.hook_only_schedule");
  assert.throws(() => buildCatalog(base(`[{ name: "h", hookOnly: true, dataSource: true }]`, `[{ type: "m:A", on: "update", op: "h" }]`)), (e) => e.id === "typecat.hook_only_data_source");
});

test("operations only a request starts: kept in the catalog, never hooks or schedules; panes need them and one reference to an agent", () => {
  const base = (ops, { hooks = "[]", schedules = "[]", pane = "", attr = `agent?: Ref<AgentAccount, "panes">;` } = {}) => tmpTypes({
    "base/module.ts": mod("base"),
    "base/t.ts": `import { ns } from "../lib";\n@ns("base") export class Account { login?: string; }\n@ns("base") export class AgentAccount extends Account {}\n@ns("base") export class DroneAccount extends AgentAccount {}\n`,
    "modules/m/module.ts": `export const module = { name: "m", requires: ["base"] };\nexport const rooms: string[] = [];\nexport const profiles = [];\nexport const operations = ${ops};\nexport const hooks = ${hooks};\nexport const schedules = ${schedules};\n${pane}`,
    "modules/m/t.ts": `import { ns, Ref } from "../../lib";\nimport { AgentAccount, DroneAccount } from "../../base/t";\n@ns("m") export class P { ${attr} }\n@ns("m") export class Other { s?: string; }\n`,
  });
  const ops = `[{ name: "s", directOnly: true }, { name: "k", humanOnly: true }, { name: "plain" }]`;
  const pane = (p) => `export const pane = ${p};\n`;
  const cat = buildCatalog(base(ops, { pane: pane(`{ type: "P", show: "s", keys: "k" }`) }));
  const m = cat.modules.find((x) => x.name === "m");
  assert.deepEqual(m.operations.map((o) => [o.name, o.directOnly ?? false, o.humanOnly ?? false]), [["s", true, false], ["k", false, true], ["plain", false, false]]);
  const secret = buildCatalog(base(`[{ name: "code", secretResult: true }, { name: "plain", secretResult: false }]`)).modules.find((x) => x.name === "m");
  assert.deepEqual(secret.operations.map((o) => [o.name, o.secretResult ?? false]), [["code", true], ["plain", false]]);
  assert.ok(!("secretResult" in secret.operations[1]), "secretResult only when set");
  // an answer never kept answers a request: no data source, no hook-only operation, no pane operation
  assert.throws(() => buildCatalog(base(`[{ name: "code", secretResult: true, dataSource: true }]`)), (e) => e.id === "typecat.secret_result");
  assert.throws(() => buildCatalog(base(`[{ name: "code", secretResult: true, hookOnly: true }]`, { hooks: `[{ type: "m:P", on: "update", op: "code" }]` })), (e) => e.id === "typecat.secret_result");
  assert.throws(() => buildCatalog(base(`[{ name: "s", directOnly: true }, { name: "k", directOnly: true, secretResult: true }]`, { pane: pane(`{ type: "m:P", show: "s", keys: "k" }`) })), (e) => e.id === "typecat.secret_result");
  assert.deepEqual(m.pane, { type: "m:P", show: "s", keys: "k" });
  assert.ok(!("pane" in buildCatalog(base(ops)).modules.find((x) => x.name === "m")), "no pane unless declared");
  assert.throws(() => buildCatalog(base(`[{ name: "s", directOnly: true, hookOnly: true }]`, { hooks: `[{ type: "m:P", on: "update", op: "s" }]` })), (e) => e.id === "typecat.direct_only_hook");
  assert.throws(() => buildCatalog(base(ops, { hooks: `[{ type: "m:P", on: "update", op: "k" }]` })), (e) => e.id === "typecat.direct_only_hook");
  assert.throws(() => buildCatalog(base(ops, { schedules: `[{ op: "s", rrule: "FREQ=DAILY" }]` })), (e) => e.id === "typecat.direct_only_schedule");
  // the operations behind a pane are directOnly
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "m:P", show: "s", keys: "plain" }`) })), (e) => e.id === "pane.not_direct");
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "m:P", show: "s", keys: "nope" }`) })), (e) => e.id === "pane.unknown_operation");
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "base:AgentAccount", show: "s", keys: "k" }`) })), (e) => e.id === "pane.bad_type");
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "m:P", show: "s" }`) })), (e) => e.id === "pane.bad_type");
  // exactly one reference to an agent account (a subtype counts)
  assert.ok(buildCatalog(base(ops, { pane: pane(`{ type: "m:P", show: "s", keys: "k" }`), attr: `drone?: Ref<DroneAccount, "dronePanes">;` })));
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "m:Other", show: "s", keys: "k" }`) })), (e) => e.id === "pane.agent_ref");
  assert.throws(() => buildCatalog(base(ops, { pane: pane(`{ type: "m:P", show: "s", keys: "k" }`), attr: `a?: Ref<AgentAccount, "panesA">; b?: Ref<DroneAccount, "panesB">;` })), (e) => e.id === "pane.agent_ref");
});

test("a module a run depends on is read from its package or registry entry, checked against its checksums", () => {
  const sampleRepo = path.resolve(here, "../../../tests/modules/sample");
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-pkg-"));
  const entry = pack({ typesDir, repo: sampleRepo, version: "1.2.3", out });
  const pkgFile = path.join(out, entry.file);
  const fromRepo = buildCatalog(typesDir, { modules: [sampleRepo] });
  const names = (c) => c.types.map((t) => t.name).filter((n) => n.startsWith("sample:")).sort();
  // a module that needs sample, built against the published package only
  const dep = tmpTypes({});
  fs.mkdirSync(path.join(dep, "dep/i3cm"), { recursive: true });
  fs.writeFileSync(path.join(dep, "dep/i3cm/module.ts"), `export const module = { name: "dep", requires: ["sample"] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`);
  for (const m of [pkgFile, path.join(out, "sample-1.2.3.json")]) {
    const cat = buildCatalog(typesDir, { modules: [m, path.join(dep, "dep")] });
    assert.deepEqual(names(cat), names(fromRepo), m);
    assert.ok(cat.modules.some((x) => x.name === "dep") && cat.modules.some((x) => x.name === "sample"));
  }
  // a registry entry naming another checksum, a package changed after packing: refused
  const reg = JSON.parse(fs.readFileSync(path.join(out, "sample-1.2.3.json"), "utf8"));
  fs.writeFileSync(path.join(out, "wrong.json"), JSON.stringify({ ...reg, sha256: "0".repeat(64) }));
  assert.throws(() => buildCatalog(typesDir, { modules: [path.join(out, "wrong.json")] }), (e) => e.id === "typecat.package_checksum");
  const files = untar(zlib.gunzipSync(fs.readFileSync(pkgFile)));
  const tampered = files.map(([n, d]) => [n, n === "src/module.ts" ? Buffer.concat([d, Buffer.from("// changed\n")]) : d]);
  const tarOf = (entries) => {
    const blocks = [];
    for (const [name, data] of entries) {
      const h = Buffer.alloc(512, 0);
      h.write(name, 0, 100, "utf8"); h.write("0000644\0", 100); h.write("0000000\0", 108); h.write("0000000\0", 116);
      h.write(data.length.toString(8).padStart(11, "0") + "\0", 124); h.write("00000000000\0", 136); h.write("        ", 148); h.write("0", 156); h.write("ustar\0", 257);
      let sum = 0; for (const b of h) sum += b; h.write(sum.toString(8).padStart(6, "0") + "\0 ", 148);
      blocks.push(h, data, Buffer.alloc((512 - (data.length % 512)) % 512, 0));
    }
    blocks.push(Buffer.alloc(1024, 0));
    return Buffer.concat(blocks);
  };
  const bad = path.join(out, "sample-bad.tar.gz");
  fs.writeFileSync(bad, zlib.gzipSync(tarOf(tampered)));
  assert.throws(() => buildCatalog(typesDir, { modules: [bad] }), (e) => e.id === "typecat.package_checksum");
});

test("the WIT interfaces pack into one reproducible package per kernel version", () => {
  const repo = path.resolve(here, "../../..");
  const a = packWit({ repo, out: fs.mkdtempSync(path.join(os.tmpdir(), "wit-a-")) });
  const bDir = fs.mkdtempSync(path.join(os.tmpdir(), "wit-b-"));
  const b = packWit({ repo, out: bDir });
  assert.equal(a.sha256, b.sha256, "the same sources give the same bytes");
  assert.match(a.file, /^i3cm-wit-.+\.tar\.gz$/);
  assert.ok(a.packages.some((p) => p.startsWith("i3cm:module@")) && a.packages.some((p) => p.startsWith("i3cm:worker@")), a.packages.join(","));
  const files = new Map(untar(zlib.gunzipSync(fs.readFileSync(path.join(bDir, b.file)))).map(([n, d]) => [n, d]));
  assert.deepEqual(files.get("wit/module.wit"), fs.readFileSync(path.join(repo, "wit/module.wit")));
  assert.ok(files.get("PACKAGES").toString().includes("wit/module.wit") && files.has("SHA256SUMS"));
  assert.equal(fs.readFileSync(path.join(bDir, `${b.file}.sha256`), "utf8"), `${b.sha256}  ${b.file}\n`);
});

// ---- object protection: derived texts, freezing, parts ----

test("@derivedTexts marks text types as derived; every text type names `derived`", () => {
  const dir = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts":
    `import { ns, texts, derivedTexts } from "../../lib";\n@ns("x") @texts("txt", "md")\nexport class Mail {}\n@ns("x") @derivedTexts("md")\nexport class Signed extends Mail {}\n` });
  const cat = buildCatalog(dir);
  assert.equal(cat.textTypes.find((t) => t.name === "x:txt").derived, false);
  assert.equal(cat.textTypes.find((t) => t.name === "x:md").derived, true, "declared by a subtype for its supertype's text");
  const bad = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, texts, derivedTexts } from "../../lib";\n@ns("x") @texts("txt") @derivedTexts("ocr")\nexport class Mail {}\n` });
  const issues = [];
  buildCatalog(bad, { issues });
  assert.ok(issues.some((i) => i.severity === "error" && i.error_id === "text.derived_unknown" && i.params.text === "ocr"), JSON.stringify(issues));
  assert.throws(() => buildCatalog(bad), (e) => e.id === "text.derived_unknown");
  // a subtype in another module does not decide about the text type of its supertype's module
  const foreign = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, texts } from "../../lib";
@ns("x") @texts("md")
export class Mail {}
`,
    "modules/y/module.ts": `export const module = { name: "y", requires: ["x"] as string[] };
export const rooms: string[] = [];
export const profiles = [];
`,
    "modules/y/types.ts": `import { ns, derivedTexts } from "../../lib";
import { Mail } from "../x/types";
@ns("y") @derivedTexts("md")
export class Signed extends Mail {}
` });
  const fi = [];
  const fc = buildCatalog(foreign, { issues: fi });
  assert.ok(fi.some((i) => i.error_id === "text.derived_unknown" && i.params.class === "y:Signed"), JSON.stringify(fi));
  assert.equal(fc.textTypes.find((t) => t.name === "x:md").derived, false);
});

test("@autoFreeze and @noFreeze: flags in the catalog and the checks", () => {
  const ok = tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, autoFreeze, noFreeze } from "../../lib";\n@ns("x") @autoFreeze export class Receipt {}\n@ns("x") @noFreeze export class Draft {}\n` });
  const cat = buildCatalog(ok);
  assert.equal(cat.types.find((t) => t.name === "x:Receipt").autoFreeze, true);
  assert.equal(cat.types.find((t) => t.name === "x:Draft").noFreeze, true);
  assert.ok(!("autoFreeze" in cat.types.find((t) => t.name === "x:Draft")));
  const base = buildCatalog(typesDir);
  for (const n of ["base:Room", "base:Carrier", "base:GroupMembership", "base:DroneConfig"]) assert.equal(base.types.find((t) => t.name === n).noFreeze, true, n);
  const errs = (src) => {
    const issues = [];
    buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, autoFreeze, noFreeze, requires, partOf, Ref } from "../../lib";\n@ns("x") export class Doc {}\n${src}` }), { issues });
    return issues.filter((i) => i.severity === "error").map((i) => i.error_id);
  };
  assert.deepEqual(errs(`@ns("x") @autoFreeze @requires(Doc) export class Stamp {}\n`), ["autofreeze.attachable"]);
  assert.deepEqual(errs(`@ns("x") @autoFreeze @noFreeze export class Both {}\n`), ["freeze.conflict"]);
  assert.deepEqual(errs(`@ns("x") @noFreeze export class A {}\n@ns("x") @autoFreeze export class B extends A {}\n`), ["freeze.conflict"], "one line of inheritance");
  // work still to do: a facet or a part may carry @noFreeze (it keeps the object open while it hangs)
  assert.deepEqual(errs(`@ns("x") @noFreeze @requires(Doc) export class Note {}\n`), []);
  assert.deepEqual(errs(`@ns("x") @noFreeze export class Page { @partOf doc!: Ref<Doc, "pages">; }\n`), []);
  const warns = (src) => {
    const issues = [];
    buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, autoFreeze, noFreeze, requires, imprintsOn } from "../../lib";\n@ns("x") export class Doc {}\n${src}` }), { issues });
    return issues.filter((i) => i.error_id === "nofreeze.on_autofreeze").map((i) => i.params);
  };
  assert.deepEqual(warns(`@ns("x") @autoFreeze export class Receipt {}\n@ns("x") @noFreeze @requires(Receipt) export class Job {}\n`), [{ type: "x:Job", hosts: "x:Receipt" }]);
  assert.deepEqual(warns(`@ns("x") @autoFreeze export class Scan extends Doc {}\n@ns("x") @noFreeze @imprintsOn(Doc) export class Job {}\n`), [{ type: "x:Job", hosts: "x:Scan" }], "through a subtype of the host");
  assert.deepEqual(warns(`@ns("x") @noFreeze @requires(Doc) export class Job {}\n`), [], "no @autoFreeze host");
});

test("@weak: into the catalog, not on a part or a required end", () => {
  const head = `import { ns, weak, mutual, partOf, min, Ref } from "../../lib";\n@ns("x") export class Doc { title?: string; }\n`;
  const build = (src) => {
    const issues = [];
    const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": head + src }), { issues });
    return { cat, issues, errs: issues.filter((i) => i.severity === "error").map((i) => i.error_id) };
  };
  const ok = build(`@ns("x") export class Note { @weak about?: Ref<Doc, "notes">; @weak seen!: Ref<Doc, "seenBy">[]; plain?: Ref<Doc, "plain">; @weak @mutual pair?: Ref<Doc, "pairs", "0..n">; }\n`);
  assert.deepEqual(ok.errs, [], JSON.stringify(ok.issues));
  const ref = (n) => ok.cat.references.find((r) => r.name === n);
  assert.equal(ref("x:Note.about").weak, true);
  assert.equal(ref("x:Note.seen").weak, true);
  assert.equal(ref("x:Note.pair").weak, true);
  assert.ok(!("weak" in ref("x:Note.plain")), "left out when not set");
  assert.deepEqual(build(`@ns("x") export class Page { @weak @partOf doc!: Ref<Doc, "pages">; }\n`).errs, ["weak.part_of"]);
  assert.deepEqual(build(`@ns("x") export class Must { @weak doc!: Ref<Doc, "musts">; }\n`).errs, ["weak.required"]);
  assert.deepEqual(build(`@ns("x") export class Many { @weak @min(1) docs!: Ref<Doc, "manys">[]; }\n`).errs, ["weak.required"]);
  assert.deepEqual(build(`@ns("x") export class Both { @weak @mutual doc?: Ref<Doc, "boths", "1">; }\n`).errs, ["weak.required"], "the other end of a mutual one");
});

test("@partOf: one whole, never a list of references", () => {
  const head = `import { ns, partOf, Ref } from "../../lib";\n@ns("x") export class Doc { title?: string; }\n@ns("x") export class Box { title?: string; }\n`;
  const errs = (src) => {
    const issues = [];
    buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": head + src }), { issues });
    return issues.filter((i) => i.severity === "error").map((i) => i.error_id);
  };
  assert.deepEqual(errs(`@ns("x") export class Page { @partOf docs!: Ref<Doc, "pages">[]; }\n`), ["reference.part_of_list"]);
  assert.deepEqual(errs(`@ns("x") export class Page { @partOf doc?: Ref<Doc, "pages">; @partOf box?: Ref<Box, "pages">; }\n`), [], "several single part references stay allowed");
});

test("@noClone, @keepOnClone and @notClonable: where they go, conflicts, into the catalog", () => {
  const head = `import { ns, noClone, keepOnClone, notClonable, noFreeze, requires, partOf, unique, uniqueIn, Ref } from "../../lib";\n@ns("x") export class Doc { title?: string; }\n`;
  const build = (src) => {
    const issues = [];
    const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": head + src }), { issues });
    return { cat, issues, errs: issues.filter((i) => i.severity === "error").map((i) => i.error_id) };
  };
  const ok = build(`@ns("x") @noClone @requires(Doc) export class Job { step?: string; }
@ns("x") @keepOnClone @requires(Doc) export class Mark { n?: string; }
@ns("x") @notClonable export class Ticket { @noClone counter?: string; @noClone owner?: Ref<Doc, "ownedTickets">; }
@ns("x") export class Sub extends Ticket {}
`);
  assert.deepEqual(ok.errs, [], JSON.stringify(ok.issues));
  const ty = (n) => ok.cat.types.find((t) => t.name === n);
  assert.equal(ty("x:Job").noClone, true);
  assert.equal(ty("x:Mark").keepOnClone, true);
  assert.equal(ty("x:Ticket").notClonable, true);
  assert.ok(!("notClonable" in ty("x:Sub")), "inherited in the kernel, not repeated in the catalog");
  assert.ok(!("noClone" in ty("x:Doc")), "left out when not set");
  assert.equal(ty("x:Ticket").attributes.find((a) => a.name === "counter").noClone, true);
  assert.equal(ok.cat.references.find((r) => r.name === "x:Ticket.owner").noClone, true);
  assert.ok(!("noClone" in ty("x:Doc").attributes[0]));
  // on a type that is no facet as well (decided per object by the kernel); @keepOnClone only on a facet
  const alone = build(`@ns("x") @noClone export class Alone {}\n`);
  assert.deepEqual(alone.errs, []);
  assert.equal(alone.cat.types.find((t) => t.name === "x:Alone").noClone, true);
  assert.deepEqual(build(`@ns("x") @keepOnClone export class Alone {}\n`).errs, ["keepOnClone.not_facet"]);
  // conflicts in one line of inheritance
  assert.deepEqual(build(`@ns("x") @noClone @keepOnClone @requires(Doc) export class Both {}\n`).errs, ["clone.conflict"]);
  assert.deepEqual(build(`@ns("x") @noClone @requires(Doc) export class A {}\n@ns("x") @keepOnClone export class B extends A {}\n`).errs, ["clone.conflict"], "inherited");
  assert.deepEqual(build(`@ns("x") @notClonable @keepOnClone @requires(Doc) export class C {}\n`).errs, ["clone.conflict"]);
  assert.deepEqual(build(`@ns("x") @noFreeze @keepOnClone @requires(Doc) export class W {}\n`).errs, ["clone.conflict"], "not lifted at @noFreeze");
  // not at a part reference; a warning at a required attribute
  assert.deepEqual(build(`@ns("x") export class Page { @noClone @partOf doc!: Ref<Doc, "pages">; }\n`).errs, ["noClone.part_of"]);
  const req = build(`@ns("x") export class Num { @noClone no!: string; }\n`);
  assert.deepEqual(req.errs, []);
  assert.deepEqual(req.issues.filter((i) => i.error_id === "noClone.required").map((i) => i.params), [{ type: "x:Num", attribute: "no" }]);
  // a required unique value on a part: a clone of the whole leaves it empty (not so on a part
  // that is never cloned, an optional value, or an object that is no part)
  const parts = build(`@ns("x") export class Page { @partOf doc!: Ref<Doc, "pages">; @unique no!: string; @uniqueIn("room") code!: string; @unique opt?: string; }
@ns("x") export class SubPage extends Page { @unique more!: string; }
@ns("x") @notClonable export class Seal { @partOf doc!: Ref<Doc, "seals">; @unique no!: string; }
@ns("x") export class Loose { @unique no!: string; }
`);
  assert.deepEqual(parts.errs, [], JSON.stringify(parts.issues));
  assert.deepEqual(parts.issues.filter((i) => i.error_id === "unique.required_part").map((i) => i.params),
    [{ type: "x:Page", attribute: "no" }, { type: "x:Page", attribute: "code" }, { type: "x:SubPage", attribute: "more" }]);
});

test("@movesWithHost only on a facet, into the catalog, with a warning that it has no effect", () => {
  const src = `import { ns, requires, imprintsOn, movesWithHost } from "../../lib";
@ns("x") export class Task { subject!: string; }
@ns("x") @requires(Task) @movesWithHost export class Step { phase?: string; }
@ns("x") @imprintsOn(Task) @movesWithHost export class Mark { flag?: string; }
@ns("x") @requires(Task) export class Plain { n?: string; }
`;
  const issues = [];
  const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": src }), { issues });
  assert.ok(!issues.some((i) => i.severity === "error"), JSON.stringify(issues));
  assert.deepEqual(cat.types.filter((t) => t.movesWithHost).map((t) => t.name).sort(), ["x:Mark", "x:Step"]);
  assert.ok(!("movesWithHost" in cat.types.find((t) => t.name === "x:Plain")), "left out when not set");
  assert.deepEqual(issues.filter((i) => i.error_id === "movesWithHost.no_effect").map((i) => [i.severity, i.params.type]).sort(),
    [["warning", "x:Mark"], ["warning", "x:Step"]]);
  const bad = [];
  buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, movesWithHost } from "../../lib";\n@ns("x") @movesWithHost export class Alone {}\n` }), { issues: bad });
  assert.deepEqual(bad.filter((i) => i.severity === "error").map((i) => i.error_id), ["movesWithHost.not_facet"], JSON.stringify(bad));
});

test("@autoFreeze on a structural type of the base is refused", () => {
  const dir = tmpTypes({ "base/module.ts": mod("base"), "base/rooms.ts": fs.readFileSync(path.join(typesDir, "base/rooms.ts"), "utf8"),
    "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, autoFreeze } from "../../lib";\nimport { Room } from "../../base/rooms";\n@ns("x") @autoFreeze export class Vault extends Room {}\n` });
  const issues = [];
  buildCatalog(dir, { issues });
  assert.ok(issues.some((i) => i.error_id === "freeze.conflict" && i.params.type === "x:Vault"), JSON.stringify(issues));
});

test("parts always take the rights of their whole; chains deeper than four levels are refused", () => {
  const src = `import { ns, partOf, inheritsRights, Ref } from "../../lib";\n@ns("x") export class W {}\n` +
    `@ns("x") export class P { @partOf w!: Ref<W, "ps">; }\n@ns("x") export class Q { @partOf @inheritsRights w!: Ref<W, "qs">; }\n` +
    `@ns("x") export class Sub { @partOf parent?: Ref<Sub, "children">; }\n`;
  const issues = [];
  const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": src }), { issues });
  for (const r of ["x:P.w", "x:Q.w", "x:Sub.parent"]) assert.equal(cat.references.find((x) => x.name === r).inheritRights, true, r);
  // the parts the widening reaches are marked for the module sync's `partsWidened`
  assert.deepEqual(cat.references.filter((x) => x.rightsWidened).map((x) => x.name).sort(), ["x:P.w", "x:Sub.parent"]);
  assert.ok(issues.some((i) => i.severity === "warning" && i.error_id === "partOf.rights_widened" && i.params.type === "x:P"));
  assert.ok(issues.some((i) => i.severity === "info" && i.error_id === "inheritsRights.redundant" && i.params.type === "x:Q"));
  assert.ok(!issues.some((i) => i.severity === "error"), "a type that is a part of itself is no chain too deep: " + JSON.stringify(issues));
  const chain = `import { ns, partOf, Ref } from "../../lib";\n@ns("x") export class L0 {}\n` +
    [1, 2, 3, 4, 5].map((n) => `@ns("x") export class L${n} { @partOf up!: Ref<L${n - 1}, "downs">; }\n`).join("");
  const deep = [];
  buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": chain }), { issues: deep });
  assert.deepEqual(deep.filter((i) => i.error_id === "partOf.too_deep").map((i) => i.params.type), ["x:L5"], JSON.stringify(deep));
  const four = [];
  buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": chain.split("\n").slice(0, -2).join("\n") + "\n" }), { issues: four });
  assert.ok(!four.some((i) => i.error_id === "partOf.too_deep"), "four levels are fine");
});

test("an attribute of a facet named like one of its host warns name.shadows_host", () => {
  const src = `import { ns, requires, imprintsOn } from "../../lib";
@ns("x") export class Item { status!: string; }
@ns("x") export class Task extends Item { subject!: string; }
@ns("x") @requires(Task) export class Step { status?: string; phase?: string; }
@ns("x") @imprintsOn(Task) export class Mark { subject?: string; }
@ns("x") @requires(Task) export class Clean { phase?: string; }
`;
  const issues = [];
  buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": src }), { issues });
  const hits = issues.filter((i) => i.error_id === "name.shadows_host");
  assert.ok(hits.every((i) => i.severity === "warning"), JSON.stringify(hits));
  assert.deepEqual(hits.map((i) => `${i.params.type}.${i.params.attribute}>${i.params.hidden}`).sort(),
    ["x:Mark.subject>x:Task.subject", "x:Step.status>x:Item.status"], "the host's supertypes count too: " + JSON.stringify(issues));
  assert.ok(!issues.some((i) => i.severity === "error"), JSON.stringify(issues));
});

test("a part of any object takes no rights", () => {
  const src = `import { ns, partOf, AnyObject, Ref } from "../../lib";
@ns("x") export class Note { @partOf about!: Ref<AnyObject, "notes">; }
`;
  const issues = [];
  const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": src }), { issues });
  const r = cat.references.find((x) => x.name === "x:Note.about");
  assert.equal(r.partOf, true);
  assert.ok(!r.inheritRights && !r.rightsWidened, "no type of a whole to take rights from: " + JSON.stringify(r));
  assert.ok(!issues.some((i) => i.error_id === "partOf.rights_widened"), JSON.stringify(issues));
});

test("hooks on freeze run before or at commit", () => {
  const m = (phase) => `export const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n` +
    `export const operations = [{ name: "check" }];\nexport const hooks = [{ type: "x:Doc", on: "freeze", phase: "${phase}", op: "check" }];\n`;
  const types = `import { ns } from "../../lib";\n@ns("x") export class Doc {}\n`;
  for (const phase of ["before", "commit"]) buildCatalog(tmpTypes({ "modules/x/module.ts": m(phase), "modules/x/types.ts": types }));
  assert.throws(() => buildCatalog(tmpTypes({ "modules/x/module.ts": m("after"), "modules/x/types.ts": types })), (e) => e.id === "typecat.bad_hook");
});

test("transaction hooks name a type, kinds of change or none, and need a carrier", () => {
  const m = (on, carriers = true) => `export const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [{ name: "r", rights: [] }];\n` +
    (carriers ? `export const carriers = [{ name: "system", profiles: ["r"] }];\n` : "") +
    `export const operations = [{ name: "check" }];\nexport const hooks = [{ type: "x:Doc", phase: "transaction"${on === undefined ? "" : `, on: ${JSON.stringify(on)}`}, op: "check" }];\n`;
  const types = `import { ns } from "../../lib";\n@ns("x") export class Doc { t?: string; }\n`;
  for (const on of [undefined, "part", "freeze", ["create", "part"]]) {
    const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": m(on), "modules/x/types.ts": types }));
    const h = cat.modules.find((x) => x.name === "x").hooks[0];
    assert.equal(h.phase, "transaction");
    assert.deepEqual(h.on, on);
  }
  assert.throws(() => buildCatalog(tmpTypes({ "modules/x/module.ts": m(["create", "enter"]), "modules/x/types.ts": types })), (e) => e.id === "typecat.bad_hook");
  assert.throws(() => buildCatalog(tmpTypes({ "modules/x/module.ts": m("part", false), "modules/x/types.ts": types })), (e) => e.id === "typecat.transaction_hook_carrier");
});

test("hooks on hide and unhide name a type, in any phase", () => {
  const m = (on, phase, extra = "") => `export const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n` +
    `export const operations = [{ name: "check" }];\nexport const hooks = [{ type: "x:Doc", on: "${on}", phase: "${phase}", op: "check"${extra} }];\n`;
  const types = `import { ns } from "../../lib";\n@ns("x") export class Doc { t?: string; }\n`;
  for (const on of ["hide", "unhide", "attach", "detach"])
    for (const phase of ["before", "after", "commit"]) {
      const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": m(on, phase), "modules/x/types.ts": types }));
      const h = cat.modules.find((x) => x.name === "x").hooks[0];
      assert.equal(h.on, on);
      assert.equal(h.phase, phase);
    }
  assert.throws(() => buildCatalog(tmpTypes({ "modules/x/module.ts": m("hide", "after", ', textType: "x:note"'), "modules/x/types.ts": types })), (e) => e.id === "typecat.bad_hook");
});

test("the right kind hide: in profiles, and pages may require it", () => {
  const head = `import type { ProfileDef } from "../../lib";\nexport const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = ["xroom"];\n` +
    `export const profiles: ProfileDef[] = [{ name: "spamReviewer", rights: [{ sign: "+", art: ["read", "hide"], types: ["x:Doc"], room: "root" }] }];\n`;
  const types = `import { ns } from "../../lib";\n@ns("x") export class Doc { t!: string; }\n`;
  const html = `<template data-page="x">main</template>\n`;
  const cat = buildCatalog(tmpTypes({
    "modules/x/module.ts": head + `export const pages = [{ name: "main", level: "work", title: "Review", icon: "review.svg", requires: { may: { art: "hide", type: "x:Doc", room: "xroom" } } }];\n`,
    "modules/x/types.ts": types, "modules/x/ui/x.html": html, "modules/x/ui/icons/review.svg": SVG(),
  }));
  const m = cat.modules.find((x) => x.name === "x");
  assert.deepEqual(m.profiles[0].rights[0].art, ["read", "hide"]);
  assert.equal(m.pages[0].requires.may.art, "hide");
});

test("room paths need a declared parent; park.types names own or required types", () => {
  const mkRepo = (moduleTs) => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-park-"));
    fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
    fs.writeFileSync(path.join(repo, "i3cm/module.ts"), moduleTs);
    fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("boss") export class A { x!: string; }\n`);
    return repo;
  };
  const head = (requires) => `export const module = { name: "boss", requires: ${JSON.stringify(requires)} };\nexport const profiles = [];\n`;
  const ok = buildCatalog(typesDir, { modules: [mkRepo(head(["base"]) + `export const rooms = ["desk", "desk/old", "park/drafts"];\nexport const park = { types: ["boss:A", "base:Person"] };\n`)] });
  const boss = ok.modules.find((m) => m.name === "boss");
  assert.deepEqual(boss.rooms, ["desk", "desk/old", "park/drafts"]);
  assert.deepEqual(boss.park, { types: ["boss:A", "base:Person"] });
  assert.throws(() => buildCatalog(typesDir, { modules: [mkRepo(head(["base"]) + `export const rooms = ["desk/old"];\n`)] }), (e) => e.id === "rooms.bad_path" && e.params.room === "desk/old");
  assert.throws(() => buildCatalog(typesDir, { modules: [mkRepo(head([]) + `export const rooms: string[] = [];\nexport const park = { types: ["base:Person"] };\n`)] }), (e) => e.id === "park.bad_type" && e.params.type === "base:Person");
  assert.throws(() => buildCatalog(typesDir, { modules: [mkRepo(head(["base"]) + `export const rooms: string[] = [];\nexport const park = { types: ["boss:Nope"] };\n`)] }), (e) => e.id === "park.bad_type");
});

test("pages: declared in module.ts, checked, with their templates", () => {
  const head = `export const module = { name: "x", requires: [] as string[] };\nexport const rooms: string[] = ["xroom"];\n` +
    `export const profiles = [{ name: "reader", rights: [{ sign: "+", art: ["read"], types: ["x:Doc"], room: "root" }] }];\n`;
  const types = `import { ns } from "../../lib";\n@ns("x") export class Doc { t!: string; }\n`;
  const html = `<template data-page="x">main</template>\n<template data-page="x" data-name="setup">setup</template>\n<template data-page="x" data-name="prefs">prefs</template>\n`;
  const build = (pages, files = {}) => buildCatalog(tmpTypes({
    "modules/x/module.ts": head + `export const pages = ${JSON.stringify(pages)};\n`, "modules/x/types.ts": types,
    "modules/x/ui/x.html": html, "modules/x/i18n/en.ftl": "x-page-setup = Setup\n", "modules/x/ui/icons/work.svg": SVG(), ...files,
  }));
  const ok = [
    { name: "main", level: "work", title: "Work", icon: "work.svg" },
    { name: "prefs", level: "self", title: "Preferences" },
    { name: "setup", level: "moduleadmin", title: "Setup", titleKey: "x-page-setup", requires: { profiles: ["reader"], may: { art: "write", type: "x:Doc", room: "xroom" } } },
    { name: "health", level: "operator", title: "Health" },
  ];
  const m = build(ok).modules.find((x) => x.name === "x");
  assert.deepEqual(m.pages[2], { name: "setup", level: "moduleadmin", title: "Setup", titleKey: "x-page-setup", requires: { profiles: ["x:reader"], may: { art: "write", type: "x:Doc", room: "xroom" } } });
  assert.deepEqual(m.pages[3], { name: "health", level: "operator", title: "Health" }, "an operator page needs no template");
  assert.deepEqual(m.pages[0], { name: "main", level: "work", title: "Work", icon: "work.svg" }, "the icon is carried");
  assert.equal(buildCatalog(typesDir).modules.find((x) => x.name === "base").pages, undefined, "a module without pages carries no key");
  // work pages get an icon unless the icon is what the case is about
  const withIcon = (pages, id) => id === "page.no_icon" ? pages : pages.map((p) => p.level === "work" && !("icon" in p) ? { ...p, icon: "work.svg" } : p);
  const fails = (pages, id, files) => assert.throws(() => build(withIcon(pages, id), files), (e) => e.id === id, `${id}: ${JSON.stringify(pages)}`);
  for (const name of ["Main", "1x", "a_b", "devices", "admin", "invite-agent"]) fails([{ name, level: "work", title: "T" }], "page.name");
  fails([{ name: "main", level: "work", title: "A" }, { name: "main", level: "self", title: "B" }], "page.name");
  fails([{ name: "main", level: "boss", title: "T" }], "page.unknown_level");
  fails([{ name: "main", level: "work", title: "" }], "page.title_missing");
  fails([{ name: "main", level: "work", title: "T", titleKey: "x-page-none" }], "page.title_missing");
  fails([{ name: "health", level: "operator", title: "T", requires: { tenantAdmin: true } }], "page.operator_requires");
  fails([{ name: "main", level: "work", title: "T", requires: { profiles: ["nobody"] } }], "page.requires_unknown");
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "read", type: "x:None", room: "root" } } }], "page.requires_unknown");
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "look", type: "x:Doc", room: "root" } } }], "page.requires_unknown");
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "read", type: "x:Doc", room: "elsewhere" } } }], "page.foreign_room");
  // one art, not `*` (rights are loaded art by art); no field beyond art, type and room
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "*", type: "x:Doc", room: "root" } } }], "page.bad_art");
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "read", type: "x:Doc", room: "root", rooms: ["xroom"] } } }], "page.requires_unknown");
  fails([{ name: "main", level: "work", title: "T", requires: { profiles: ["reader"], tenantadmin: true } }], "page.requires_unknown");
  // profiles and types of the module, of base or of a module the page's module requires
  const other = { "modules/y/module.ts": `export const module = { name: "y", requires: [] as string[] };\nexport const rooms: string[] = [];\n` +
    `export const profiles = [{ name: "clerk", rights: [{ sign: "+", art: ["read"], types: ["y:Card"], room: "root" }] }];\n`,
    "modules/y/types.ts": `import { ns } from "../../lib";\n@ns("y") export class Card { t!: string; }\n` };
  fails([{ name: "main", level: "work", title: "T", requires: { profiles: ["y:clerk"] } }], "page.not_required", other);
  fails([{ name: "main", level: "work", title: "T", requires: { may: { art: "read", type: "y:Card", room: "root" } } }], "page.not_required", other);
  for (const requires of [{}, { profiles: [] }, { tenantAdmin: false }])
    fails([{ name: "main", level: "work", title: "T", requires }], "page.requires_empty");
  fails([{ name: "main", level: "work", title: "T", icon: "work.svg", badge: "x" }], "page.unknown_field");
  // a work page needs an icon, and an icon is a checked file of the module's ui/icons/
  fails([{ name: "main", level: "work", title: "T" }], "page.no_icon");
  fails([{ name: "main", level: "work", title: "T", icon: "none.svg" }], "icon.missing");
  fails([{ name: "prefs", level: "self", title: "T", icon: 3 }], "icon.missing");
  assert.equal(build([{ name: "prefs", level: "self", title: "T", icon: "work.svg" }]).modules.find((x) => x.name === "x").pages[0].icon, "work.svg", "other levels may carry one");
  fails([{ name: "other", level: "work", title: "T" }], "page.no_template");
  fails([{ name: "main", level: "work", title: "T" }], "page.no_template", { "modules/x/ui/x.html": `<template data-page="y">other module</template>\n` });
  // a template the pages do not declare is a warning
  const issues = checkUi(build([{ name: "main", level: "work", title: "Work", icon: "work.svg" }, { name: "setup", level: "moduleadmin", title: "Setup" }]));
  assert.deepEqual(issues.map((i) => [i.error_id, i.severity, i.params.page, i.line]), [["page.undeclared_template", "warning", "prefs", 3]]);
  // work pages without main: a warning; declared pages keep their order
  const noMain = build([{ name: "setup", level: "work", title: "Setup", icon: "work.svg" }, { name: "prefs", level: "work", title: "Prefs", icon: "work.svg" }]);
  assert.deepEqual(noMain.modules.find((x) => x.name === "x").pages.map((p) => p.name), ["setup", "prefs"]);
  assert.deepEqual(checkUi(noMain).map((i) => [i.error_id, i.severity]), [["page.no_main", "warning"]]);
});

test("settings, configuration, color start and profile assign", () => {
  const head = (extra = "") => `export const module = { name: "x", requires: ["base"] as string[] };\nexport const rooms: string[] = ["xroom"];\n` +
    `export const profiles = [{ name: "clerk", assign: "person", rights: [] }, { name: "bot", assign: "account", rights: [] }];\n` + extra;
  const types = `import { ns, Ref } from "../../lib";\nimport { PersonSettings, ModuleConfig } from "../../base";\n` +
    `@ns("x") export class Settings extends PersonSettings { notify?: boolean; }\n@ns("x") export class Config extends ModuleConfig { greeting?: string; }\n`;
  const build = (moduleTs, typesTs = types) => buildCatalog(tmpTypes({
    "base/module.ts": fs.readFileSync(path.join(typesDir, "base/module.ts"), "utf8"),
    "base/index.ts": fs.readFileSync(path.join(typesDir, "base/index.ts"), "utf8"),
    "base/parties.ts": fs.readFileSync(path.join(typesDir, "base/parties.ts"), "utf8"),
    "base/rooms.ts": fs.readFileSync(path.join(typesDir, "base/rooms.ts"), "utf8"),
    "base/rights.ts": fs.readFileSync(path.join(typesDir, "base/rights.ts"), "utf8"),
    "base/settings.ts": fs.readFileSync(path.join(typesDir, "base/settings.ts"), "utf8"),
    "base/registry.ts": fs.readFileSync(path.join(typesDir, "base/registry.ts"), "utf8"),
    "base/hosts.ts": fs.readFileSync(path.join(typesDir, "base/hosts.ts"), "utf8"),
    "base/credentials.ts": fs.readFileSync(path.join(typesDir, "base/credentials.ts"), "utf8"),
    "base/backup.ts": fs.readFileSync(path.join(typesDir, "base/backup.ts"), "utf8"),
    "base/generators.ts": fs.readFileSync(path.join(typesDir, "base/generators.ts"), "utf8"),
    "base/failures.ts": fs.readFileSync(path.join(typesDir, "base/failures.ts"), "utf8"),
    "base/saveconflicts.ts": fs.readFileSync(path.join(typesDir, "base/saveconflicts.ts"), "utf8"),
    "modules/x/module.ts": moduleTs, "modules/x/types.ts": typesTs,
    // the base's types name its icons
    ...Object.fromEntries(fs.readdirSync(path.join(typesDir, "base/ui/icons")).map((f) => [`base/ui/icons/${f}`, fs.readFileSync(path.join(typesDir, "base/ui/icons", f), "utf8")])),
  }));
  const cat = build(head(`export const color = { start: 7 };\n`));
  const x = cat.modules.find((m) => m.name === "x");
  assert.deepEqual(x.color, { start: 7 });
  assert.deepEqual(x.profiles.map((p) => [p.name, p.assign]), [["x:clerk", "person"], ["x:bot", "account"]]);
  const base = cat.modules.find((m) => m.name === "base");
  assert.equal(base.color, undefined, "no color: no key (the start is 0)");
  assert.equal(base.profiles.find((p) => p.name === "base:self").assign, "data");
  for (const n of ["base:PersonSettings", "base:ModuleConfig"]) {
    const t = cat.types.find((t) => t.name === n);
    assert.equal(t.abstract, true, n);
    assert.equal(t.noFreeze, true, n);
  }
  const scheme = cat.references.find((r) => r.name === "base:ModuleConfig.colorScheme");
  assert.deepEqual([scheme.target.type, scheme.holder.max], ["*", 1]);
  assert.equal(cat.references.find((r) => r.name === "base:PersonSettings.person").target.type, "base:PersonAccount");
  const fails = (moduleTs, id, typesTs) => assert.throws(() => build(moduleTs, typesTs), (e) => e.id === id, id);
  for (const c of [`{ start: 1.5 }`, `{ start: "7" }`, `{ begin: 7 }`, `{ start: 7, end: 9 }`, `[7]`])
    fails(head(`export const color = ${c};\n`), "color.bad_start");
  // a negative number is no literal to typecat
  fails(head(`export const color = { start: -1 };\n`), "typecat.literal_expected");
  fails(head().replace(`assign: "account"`, `assign: "robot"`), "profile.bad_assign");
  fails(head().replace(`assign: "account", rights: []`, `assign: "account", rights: [], includes: ["base:self"]`), "profile.reserved");
  fails(head(`export const carriers = [{ name: "system", profiles: ["base:self"] }];\n`), "profile.reserved");
  fails(head(), "settings.multiple", types + `@ns("x") export class More extends Settings { more?: string; }\n`);
  fails(head(), "settings.multiple", types + `@ns("x") export class Other extends PersonSettings { other?: string; }\n`);
  fails(head(), "config.multiple", types + `@ns("x") export class Config2 extends ModuleConfig { other?: string; }\n`);
  // settings are neither brought by nor imprinted on another type
  const imp = `import { ns, brings, imprintsOn } from "../../lib";\nimport { PersonSettings } from "../../base";\n`;
  fails(head(), "type.settings_implied", imp + `@ns("x") export class Settings extends PersonSettings { notify?: boolean; }\n@ns("x") @brings(Settings) export class Doc { t?: string; }\n`);
  fails(head(), "type.settings_implied", imp + `@ns("x") export class Doc { t?: string; }\n@ns("x") @imprintsOn(Doc) export class Settings extends PersonSettings { notify?: boolean; }\n`);
});

test("placement rules and assurances: data ends on rooms, one step, a fallback", async () => {
  const { checkPlacementWarnings } = await import("../typecat.mjs");
  const mkRepo = (rules) => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-rules-"));
    fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
    fs.writeFileSync(path.join(repo, "i3cm/module.ts"),
      `export const module = { name: "pr", requires: ["base"] };\nexport const rooms = ["pr", "pr/archive"];\n` +
      `export const profiles = [{ name: "guest", rights: [{ sign: "+", art: ["read"], types: ["pr:Doc", "pr:Project"] }] }, { name: "worker", rights: [{ sign: "+", art: ["place"], types: ["pr:Project"], room: "pr" }] }];\n` +
      `export const carriers = [{ name: "pr-carrier", profiles: ["worker"] }];\n` + rules);
    fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"),
      `import { ns, requires, Ref } from "@i3cm/lib";\nimport { Room, Carrier, Account, Group } from "@i3cm/base";\n` +
      `@ns("pr") export class Project { status?: string; room?: Ref<Room, "prProjects">; contracts?: Ref<Room, "prContracts">; parent?: Ref<Project, "children">; }\n` +
      `@ns("pr") export class Doc { project?: Ref<Project, "docs">; }\n` +
      `@ns("pr") export class Task { assignees?: Ref<Carrier, "prTasks">[]; }\n` +
      `@ns("pr") @requires(Account, Group) export class Tray { taskRoom?: Ref<Room, "prTrays">; }\n`);
    return repo;
  };
  const build = (p, a = []) => buildCatalog(typesDir, { modules: [mkRepo(`export const placements = ${JSON.stringify(p)};\nexport const assurances = ${JSON.stringify(a)};\n`)] });
  const fails = (p, a, id, field) => assert.throws(() => build(p, a), (e) => e.id === id && (field === undefined || e.params.field === field), `${id} ${JSON.stringify(p)} ${JSON.stringify(a)}`);
  const cat = build(
    [{ name: "archive", type: "pr:Project", on: "status", is: ["archived"], action: "reparent", room: "room", target: "@pr/archive", fallback: "@pr" },
     { name: "docs", type: "pr:Doc", on: "project", action: "place", target: "project.room", fallback: "@pr" }],
    [{ name: "inside", per: "pr:Project", room: "room", requires: "contracts" }]);
  const m = cat.modules.find((x) => x.name === "pr");
  assert.equal(m.placements.length, 2);
  assert.equal(m.assurances.length, 1);
  assert.equal(buildCatalog(typesDir).modules.find((x) => x.name === "base").placements, undefined, "a module without rules carries no key");
  // a lookup end (the room's side, the project's children) in target, room and leave
  fails([{ name: "x", type: "pr:Project", on: "status", action: "place", target: "children", fallback: "@pr" }], [], "placement.bad_target", "target");
  fails([{ name: "x", type: "pr:Project", on: "status", action: "reparent", room: "children", target: "@pr/archive", fallback: "@pr" }], [], "placement.bad_target", "room");
  fails([{ name: "x", type: "pr:Project", on: "status", action: "place", target: "room", leave: "children", fallback: "@pr" }], [], "placement.bad_target", "leave");
  fails([{ name: "x", type: "pr:Doc", on: "project", action: "place", target: "project.parent.room", fallback: "@pr" }], [], "placement.bad_target", "target");
  // the second step may name an end of a type of the module attached to the object reached
  assert.equal(build([{ name: "tasks", type: "pr:Task", on: "assignees", action: "place", target: "assignees.taskRoom", fallback: "@pr" }]).modules.find((x) => x.name === "pr").placements.length, 1);
  fails([{ name: "x", type: "pr:Task", on: "assignees", action: "place", target: "assignees.nothing", fallback: "@pr" }], [], "placement.bad_target", "target");
  fails([{ name: "x", type: "pr:Task", on: "assignees", action: "place", target: "assignees.room", fallback: "@pr" }], [], "placement.bad_target", "target");
  fails([{ name: "x", type: "pr:Project", on: "status", action: "place", target: "@park", fallback: "@pr" }], [], "placement.bad_target");
  fails([{ name: "x", type: "pr:Project", on: "children", action: "place", target: "room", fallback: "@pr" }], [], "placement.trigger_not_datum");
  fails([{ name: "x", type: "pr:Project", on: "status", action: "place", target: "room" }], [], "placement.no_fallback");
  fails([], [{ name: "a", per: "pr:Project", room: "children", requires: "contracts" }], "assurance.bad_reference");
  fails([], [{ name: "a", per: "pr:Project", room: "room", profile: "worker", excludes: "contracts" }], "assurance.broken_by_profile");
  fails([{ name: "x", type: "pr:Project", on: "status", action: "place", target: "contracts", fallback: "@pr" }], [{ name: "a", per: "pr:Project", room: "room", profile: "guest", excludes: "contracts" }], "assurance.broken_by_rule");
  // warnings: no carrier may place documents
  const w = checkPlacementWarnings(cat);
  assert.ok(w.some((i) => i.error_id === "placement.no_carrier_right" && i.params.rule === "pr:docs"), JSON.stringify(w));
});

// ---- bundling published packages into the image (deploy/modules.lock.json) ----
import { bundle, readLock, urlOf } from "../bundle.mjs";

/** A throwaway ed25519 key pair: the private key (PEM) for pack, a key file (hex) for bundle. */
async function bundleKey(dir, name = "key") {
  const crypto = await import("node:crypto");
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  const hex = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  const file = path.join(dir, `${name}.pub`);
  fs.writeFileSync(file, `# test key\n${hex}\n`);
  return { pem: privateKey.export({ format: "pem", type: "pkcs8" }), file };
}

test("bundle: the locked package is checked and unpacked into the layout the server loads", async () => {
  const cache = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-bcache-"));
  const key = await bundleKey(cache);
  pack({ typesDir, repo: uiRepo, version: "0.1.0", out: cache, keyPem: key.pem });
  const gz = fs.readFileSync(path.join(cache, "test-0.1.0.tar.gz"));
  const sha = (await import("node:crypto")).createHash("sha256").update(gz).digest("hex");
  const lockFile = path.join(cache, "lock.json");
  const write = (entries) => fs.writeFileSync(lockFile, JSON.stringify(entries));
  write([{ name: "test", version: "0.1.0", sha256: sha }]);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-bout-"));
  assert.deepEqual(await bundle(lockFile, out, cache, key.file), ["test 0.1.0"]);
  const files = (d, rel = "") => fs.readdirSync(path.join(d, rel), { withFileTypes: true }).flatMap((e) => e.isDirectory() ? files(d, `${rel}${e.name}/`) : [`${rel}${e.name}`]).sort();
  const got = files(out);
  for (const f of ["test.json", "ui/test.html", "ui/test/test.js", "ui/test/hello.js", "src/test/i3cm/module.ts"]) assert.ok(got.includes(f), `${f} in ${got}`);
  assert.ok(!got.some((f) => f.startsWith("i18n/") || f === "SHA256SUMS"), `${got}`);
  const part = JSON.parse(fs.readFileSync(path.join(out, "test.json"), "utf8"));
  assert.deepEqual(part.modules.map((m) => m.name), ["test"]);
  assert.equal(part.modules[0].version, "0.1.0", "pack names the package's version in module.json");
  // the same lock gives the same files
  const again = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-bout-"));
  await bundle(lockFile, again, cache, key.file);
  for (const f of got) assert.deepEqual(fs.readFileSync(path.join(again, f)), fs.readFileSync(path.join(out, f)), f);
  // a module of the same name already in the output directory (kept in the repository) stops it
  await assert.rejects(bundle(lockFile, out, cache, key.file), /already in the output directory/);
  // a wrong checksum stops it, and nothing is written
  write([{ name: "test", version: "0.1.0", sha256: "0".repeat(64) }]);
  const none = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-bout-"));
  await assert.rejects(bundle(lockFile, none, cache, key.file), /SHA-256/);
  assert.deepEqual(fs.readdirSync(none), []);
  // the right checksum with a signature by a key that is not trusted stops it
  write([{ name: "test", version: "0.1.0", sha256: sha }]);
  const other = await bundleKey(cache, "other");
  await assert.rejects(bundle(lockFile, none, cache, other.file), /signature is not one of a trusted key/);
  // a signature that does not match the package (another package's) stops it
  const sigFile = path.join(cache, "test-0.1.0.tar.gz.sig");
  const goodSig = fs.readFileSync(sigFile);
  const crypto = await import("node:crypto");
  fs.writeFileSync(sigFile, crypto.sign(null, Buffer.from("1".repeat(64), "hex"), crypto.createPrivateKey(key.pem)).toString("hex") + "\n");
  await assert.rejects(bundle(lockFile, none, cache, key.file), /signature is not one of a trusted key/);
  fs.writeFileSync(sigFile, "not hex\n");
  await assert.rejects(bundle(lockFile, none, cache, key.file), /signature is not one of a trusted key/);
  assert.deepEqual(fs.readdirSync(none), []);
  fs.writeFileSync(sigFile, goodSig);
  // a package under another module's name
  fs.copyFileSync(path.join(cache, "test-0.1.0.tar.gz"), path.join(cache, "other-0.1.0.tar.gz"));
  fs.copyFileSync(sigFile, path.join(cache, "other-0.1.0.tar.gz.sig"));
  write([{ name: "other", version: "0.1.0", sha256: sha }]);
  await assert.rejects(bundle(lockFile, none, cache, key.file), /holds the module test, not other/);
  // an empty lock bundles nothing
  write([]);
  assert.deepEqual(await bundle(lockFile, none, cache, key.file), []);
});

test("bundle: the lock file names each module once with version and SHA-256; a url only below i3cm-org", () => {
  const ok = { name: "dms", version: "0.4.3", sha256: "a".repeat(64) };
  assert.deepEqual(readLock(JSON.stringify([ok])), [ok]);
  assert.equal(urlOf(ok), "https://github.com/i3cm-org/i3cm-dms/releases/download/v0.4.3/dms-0.4.3.tar.gz");
  const moved = { ...ok, url: "https://github.com/i3cm-org/i3cm-documents/releases/download/v0.4.3/dms-0.4.3.tar.gz" };
  assert.deepEqual(readLock(JSON.stringify([moved])), [moved]);
  assert.equal(urlOf(moved), moved.url);
  for (const [bad, why] of [
    [{}, /array/],
    [[{ ...ok, name: "base" }], /never base/],
    [[{ ...ok, version: "1.0" }], /version/],
    [[{ ...ok, sha256: "A".repeat(64) }], /sha256/],
    [[{ ...ok, url: "http://github.com/i3cm-org/x/dms-0.4.3.tar.gz" }], /below https:\/\/github.com\/i3cm-org\//],
    [[{ ...ok, url: "https://github.com/someone/r/releases/download/v0.4.3/dms-0.4.3.tar.gz" }], /below/],
    [[{ ...ok, url: "https://github.com/i3cm-org.evil.example/dms-0.4.3.tar.gz" }], /below/],
    [[{ ...ok, url: "https://github.com/i3cm-org/../someone/dms-0.4.3.tar.gz" }], /below/],
    [[{ ...ok, extra: 1 }], /unknown fields/],
    [[ok, ok], /named twice/],
  ]) assert.throws(() => readLock(JSON.stringify(bad)), why);
});

test("bundle: the key file of the repository is the one the server builds in", async () => {
  const { readKeys } = await import("../bundle.mjs");
  const here = path.dirname(fileURLToPath(import.meta.url));
  const keys = readKeys(fs.readFileSync(path.join(here, "../../../deploy/keys/i3cm-org.pub"), "utf8"));
  assert.equal(keys.length, 1);
  assert.match(keys[0], /^[0-9a-f]{64}$/);
  assert.throws(() => readKeys("# none\n"), /no key/);
  assert.throws(() => readKeys("abc\n"), /not a hex ed25519/);
});

test("module browser code: the tool page helpers and the frame's editor, diagram and issue list are typed", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uitool-"));
  fs.writeFileSync(path.join(dir, "test.ts"), `import { I3cmElement, el, packages, fromCheckApi, positionOf, modeOf, languageOf, referenceSnippet } from "@i3cm/ui";
import type { Issue, Package } from "@i3cm/ui";
class TestBench extends I3cmElement {
  override update(): void {
    const editor = document.createElement("base-code-editor");
    const path = "aspects/list.ts";
    editor.setAttribute("mode", modeOf(path));
    editor.setAttribute("language", languageOf(path));
    editor.style.setProperty("--ce-bg", "lightyellow");
    editor.value = "export class A {}";
    editor.markers = [{ line: 1, severity: "error", message: "x" }];
    if (editor.dirty) editor.markSaved();
    editor.reveal(1, 2);
    editor.insert(referenceSnippet("Target", "owner", "items"));
    const at: { line: number; column: number } = editor.caret();
    const diagram = document.createElement("base-diagram");
    diagram.catalog = { modules: [], types: [] };
    diagram.show("test:A");
    diagram.expand("test:A", "referenced");
    void diagram.pick().then((name: string | null) => name && diagram.hide(name));
    const list = document.createElement("base-issue-list");
    const issues: Issue[] = [fromCheckApi({ severity: "error", error_id: "x.y", file: "test:i3cm/types/a.ts", line: 3 }, "test")];
    list.issues = issues;
    list.note = "";
    const p = positionOf({ "type:test:A": { file: "test:i3cm/types/a.ts", line: 3 } }, "type", "test:A", "test");
    const mods: Package[] = packages({ modules: [], types: [] }, "test");
    this.replaceChildren(el("div", {}, editor, diagram, list), String(at.line + (p?.line ?? 0) + mods.length));
  }
}
customElements.define("test-bench", TestBench);
`);
  const { issues } = compileUi("test", dir);
  assert.deepEqual(issues, []);
  // a wrong use is reported
  fs.writeFileSync(path.join(dir, "test.ts"), `import { modeOf } from "@i3cm/ui";\nconst m: "view" = modeOf("ui/x.ts");\ndocument.createElement("base-code-editor").markers = [{ line: "1" }];\nexport { m };\n`);
  assert.deepEqual(compileUi("test", dir).issues.map((i) => [i.error_id, i.line]), [["ui.compile_error", 2], ["ui.compile_error", 3]]);
});

test("module browser code: the search slot helpers and <base-search-slot> are typed", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-uislot-"));
  fs.writeFileSync(path.join(dir, "test.ts"), `import { I3cmElement, el, slotParams, withSlot, listSearch, aborted } from "@i3cm/ui";
import type { Api } from "@i3cm/ui";
class TestPicker extends I3cmElement {
  override update(): void {
    const api: Api = (p, init) => fetch(p, init);
    const params: { q?: string; prefix?: "true" } = slotParams("gar", { prefix: true, min: 2 });
    const path: string = withSlot("/v1/types/test:A/objects?limit=50", "gar");
    const slot = document.createElement("base-search-slot");
    slot.setAttribute("label", "Search in A");
    slot.t = (k: string) => k;
    slot.min = 2;
    slot.delay = 150;
    slot.search = (text: string, signal: AbortSignal) => api(withSlot(path, text), { signal })
      .then((r) => r.json())
      .then((items: unknown[]) => ({ items, more: false }));
    slot.addEventListener("results", () => slot.report({ n: 1, more: false }));
    void listSearch(api).then((yes: boolean) => { slot.hidden = !yes; }, (e: unknown) => { if (!aborted(e)) throw e; });
    slot.value = params.q ?? "";
    slot.focus();
    const texts = (k: string) => k;
    document.createElement("base-diagram").t = texts;
    document.createElement("base-issue-list").t = null;
    document.createElement("base-code-editor").t = texts;
    document.createElement("base-source-workbench").t = texts;
    this.replaceChildren(el("div", {}, slot));
  }
}
customElements.define("test-picker", TestPicker);
`);
  assert.deepEqual(compileUi("test", dir).issues, []);
  fs.writeFileSync(path.join(dir, "test.ts"), `import { withSlot } from "@i3cm/ui";\nconst n: number = withSlot("/x", "y");\ndocument.createElement("base-search-slot").min = "2";\nexport { n };\n`);
  assert.deepEqual(compileUi("test", dir).issues.map((i) => [i.error_id, i.line]), [["ui.compile_error", 2], ["ui.compile_error", 3]]);
});

test("pack: module.json names the package's version, else the one module.ts declares", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-pver-"));
  fs.cpSync(uiRepo, repo, { recursive: true });
  const ts = path.join(repo, "i3cm/module.ts");
  fs.writeFileSync(ts, fs.readFileSync(ts, "utf8").replace('name: "test",', 'name: "test", version: "0.2.0",'));
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-pverout-"));
  pack({ typesDir, repo, out });
  assert.ok(fs.existsSync(path.join(out, "test-0.2.0.tar.gz")), "without --version the declared one");
  const partOf = (file) => JSON.parse(new Map(untar(zlib.gunzipSync(fs.readFileSync(path.join(out, file))))).get("module.json").toString("utf8"));
  assert.equal(partOf("test-0.2.0.tar.gz").modules[0].version, "0.2.0");
  // another --version: file name, registry entry and module.json name it, with a warning
  const e = pack({ typesDir, repo, version: "0.3.0", out });
  assert.equal(partOf("test-0.3.0.tar.gz").modules[0].version, "0.3.0", "the kernel reads the version from module.json");
  assert.equal(e.version, "0.3.0");
  assert.deepEqual(e.warnings.map((w) => [w.error_id, w.params.declared, w.params.version]), [["pack.version_differs", "0.2.0", "0.3.0"]]);
  // the same version: no warning
  assert.deepEqual(pack({ typesDir, repo, version: "0.2.0", out }).warnings, []);
});

// ---- default views and icons ----
import { checkSvg, readIcons } from "../icons.mjs";
const SVG = (body = '<path d="M1 1h2"/>') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor">${body}</svg>\n`;
const dvModule = (n, extra = "") => `export const module = { name: "${n}", requires: [] as string[] ${extra} };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`;
// a module m with a type A (enum status), its subtype B, icons a.svg and b.svg, an aspect m:list over A
function dvTypes({ deco = `@defaultView({ icon: "a.svg", iconRule: { attr: "status", map: { open: "b.svg" } }, views: ["m:list"] })`, en = "m-A-name = { $title }\nm-A--view-description = **{ $title }**\n", de = null, files = {}, aspect = "" } = {}) {
  return tmpTypes({
    "modules/m/module.ts": dvModule("m"),
    "modules/m/t.ts": `import { ns, defaultView, iconWeight, aspect, Enum } from "../../lib";\n` +
      `${deco}\n@ns("m") export class A { title!: string; status?: Enum<"open" | "done">; count?: string; }\n` +
      `@ns("m") export class B extends A {}\n` +
      `export const list = aspect("list", { entry: { type: "m:A" }, nodes: {}${aspect} });\n`,
    "modules/m/i18n/en.ftl": en,
    ...(de ? { "modules/m/i18n/de.ftl": de } : {}),
    "modules/m/ui/icons/a.svg": SVG(),
    "modules/m/ui/icons/b.svg": SVG(),
    ...files,
  });
}
const issuesOf = (dir) => { const issues = []; buildCatalog(dir, { issues }); return issues.filter((i) => i.source === "typecat"); };
const ids = (dir) => issuesOf(dir).filter((i) => i.severity === "error").map((i) => i.error_id);

test("@defaultView and @iconWeight go into the catalog; the module's icons with it; subtypes carry no copy", () => {
  const dir = dvTypes({ deco: `@defaultView({ icon: "a.svg", iconRule: { attr: "status", map: { open: "b.svg" } }, views: ["m:list"] }) @iconWeight(700)`, aspect: `, icons: { "m:B": "b.svg" }` });
  const cat = buildCatalog(dir);
  const a = cat.types.find((t) => t.name === "m:A");
  assert.deepEqual(a.defaultView, { icon: "a.svg", iconRule: { attr: "status", map: { open: "b.svg" } }, views: ["m:list"] });
  assert.equal(a.iconWeight, 700);
  const b = cat.types.find((t) => t.name === "m:B");
  assert.equal(b.defaultView, undefined, "inherited at run time, not copied");
  const m = cat.modules.find((x) => x.name === "m");
  assert.deepEqual(Object.keys(m.icons), ["a.svg", "b.svg"]);
  assert.ok(m.icons["a.svg"].startsWith("<svg"));
  assert.deepEqual(m.aspects[0].icons, { "m:B": "b.svg" });
  // the shipped base: its listed types carry default views and icons, DroneConfig none
  const base = buildCatalog(typesDir);
  for (const t of ["base:Room", "base:Person", "base:Company", "base:Group", "base:PersonAccount", "base:AgentAccount", "base:DroneAccount", "base:GroupMembership"])
    assert.ok(base.types.find((x) => x.name === t).defaultView, t);
  assert.equal(base.types.find((x) => x.name === "base:DroneConfig").defaultView, undefined);
  assert.ok(Object.keys(base.modules.find((x) => x.name === "base").icons).includes("person.svg"));
});

test("icons: a missing file, script, handlers, outside references and foreign files are refused; colours warn", () => {
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "nope.svg" })` })), ["icon.missing"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ views: [] } as any)` })), ["icon.missing"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", iconRule: { attr: "status", map: { done: "gone.svg" } } })` })), ["icon.missing"]);
  assert.deepEqual(ids(dvTypes({ aspect: `, icons: { "m:A": "gone.svg" }` })), ["icon.missing"]);
  // a file with an error is left out of the catalog, and the type naming it misses its icon
  assert.deepEqual(ids(dvTypes({ files: { "modules/m/ui/icons/a.svg": SVG('<script>alert(1)</script>') } })), ["icon.element", "icon.missing"]);
  assert.deepEqual(ids(dvTypes({ files: { "modules/m/ui/icons/c.svg": SVG('<foreignObject/>'), "modules/m/ui/icons/notes.txt": "x" } })).sort(), ["icon.element", "icon.not_svg"]);
  // a link in ui/icons/ is refused, even to a valid icon
  {
    const outside = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "icon-link-")), "x.svg");
    fs.writeFileSync(outside, SVG());
    const { icons, issues } = readIcons(null);
    assert.deepEqual([icons, issues], [{}, []]);
    const ui = fs.mkdtempSync(path.join(os.tmpdir(), "icon-ui-"));
    fs.mkdirSync(path.join(ui, "icons"));
    fs.symlinkSync(outside, path.join(ui, "icons", "x.svg"));
    const r = readIcons(ui);
    assert.deepEqual([Object.keys(r.icons), r.issues.map((i) => i.error_id)], [[], ["icon.not_svg"]]);
  }
  const one = (body) => checkSvg(SVG(body)).map((i) => [i.severity, i.error_id]);
  assert.deepEqual(one('<path onload="x()" d="M0 0"/>'), [["error", "icon.attribute"]]);
  assert.deepEqual(one('<path style="fill:red" d="M0 0"/>'), [["error", "icon.attribute"]]);
  assert.deepEqual(one('<use href="https://example.org/a.svg#x"/>'), [["error", "icon.external"]]);
  assert.deepEqual(one('<rect fill="url(https://example.org/x)" width="1" height="1"/>'), [["error", "icon.external"]]);
  assert.deepEqual(one('<use href="#x"/><rect fill="url(#g)" width="1" height="1"/>'), []);
  // entities are decoded before the check: a hidden url() is refused, in any attribute
  assert.deepEqual(one('<rect fill="u&#114;l(https://example.org/x)" width="1" height="1"/>'), [["error", "icon.external"]]);
  assert.deepEqual(one('<rect mask="&#x75;rl(//example.org/x)" width="1" height="1"/>'), [["error", "icon.external"]]);
  assert.deepEqual(one('<use href="&#x23;x"/><title>A &amp; B</title>'), []);
  assert.deepEqual(one('<rect fill="&nbsp;" width="1" height="1"/>'), [["error", "icon.element"]]);
  assert.deepEqual(checkSvg('<svg xmlns="http://www.w3.org/1999/xhtml"/>').map((i) => i.error_id), ["icon.external"]);
  assert.deepEqual(one('<rect fill="#ff0000" width="1" height="1"/>'), [["warning", "icon.color"]]);
  assert.deepEqual(one('<image href="#x"/>'), [["error", "icon.element"]]);
  assert.deepEqual(checkSvg('<!DOCTYPE svg [<!ENTITY x "y">]><svg/>').map((i) => i.error_id), ["icon.element"]);
  assert.deepEqual(checkSvg('<html><svg/></html>').map((i) => i.error_id), ["icon.element"]);
  assert.deepEqual(checkSvg('<svg><g></svg>').map((i) => i.error_id), ["icon.element"]);
  assert.deepEqual(checkSvg(`<svg>${"<!-- x -->".repeat(4000)}</svg>`).map((i) => i.error_id), ["icon.too_large"]);
  assert.deepEqual(checkSvg('<?xml version="1.0"?>\n<!-- icon -->\n<svg xmlns="http://www.w3.org/2000/svg"><title>A</title></svg>'), []);
  // in check mode a colour is a warning, the build goes on
  const warned = issuesOf(dvTypes({ files: { "modules/m/ui/icons/a.svg": SVG('<rect fill="red" width="1" height="1"/>') } }));
  assert.deepEqual(warned.map((i) => [i.severity, i.error_id]), [["warning", "icon.color"]]);
});

test("default views against the build: iconRule, views, texts and weight are checked", () => {
  assert.deepEqual(ids(dvTypes()), []);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", iconRule: { attr: "title", map: {} } })` })), ["defaultView.icon_rule"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", iconRule: { attr: "status", map: { closed: "b.svg" } } })` })), ["defaultView.icon_rule"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", views: ["m:nope"] })` })), ["defaultView.view_unknown"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", views: ["m:list", "m:list"] })` })), ["defaultView.view_duplicate"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", views: [] }) @iconWeight(1001)` })), ["defaultView.icon_weight"]);
  assert.deepEqual(ids(dvTypes({ deco: `@defaultView({ icon: "a.svg", views: [] }) @iconWeight(-1)` })), ["defaultView.icon_weight"]);
  // the description is missing where the language names the type
  assert.deepEqual(ids(dvTypes({ en: "m-A-name = { $title }\n" })), ["defaultView.text_missing"]);
  assert.deepEqual(ids(dvTypes({ de: "m-A-name = { $title }\n" })), ["defaultView.text_missing"]);
  // a subtype naming itself in a language finds the description of its supertype there
  assert.deepEqual(ids(dvTypes({ en: "m-A-name = { $title }\nm-B-name = B\nm-A--view-description = A\n" })), []);
  // a view of another module: only of a module in requires, and only over the type or a supertype
  const two = (requires, entry) => tmpTypes({
    "modules/o/module.ts": dvModule("o"),
    "modules/o/t.ts": `import { ns, aspect } from "../../lib";\n@ns("o") export class X {}\nexport const other = aspect("other", { entry: { type: "${entry}" }, nodes: {} });\n`,
    "modules/m/module.ts": `export const module = { name: "m", requires: ${JSON.stringify(requires)} };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`,
    "modules/m/t.ts": `import { ns, defaultView } from "../../lib";\n@defaultView({ icon: "a.svg", views: ["o:other"] })\n@ns("m") export class A {}\n`,
    "modules/m/ui/icons/a.svg": SVG(),
  });
  assert.deepEqual(ids(two([], "m:A")), ["defaultView.view_unknown"]);
  assert.deepEqual(ids(two(["o"], "m:A")), []);
  assert.deepEqual(ids(two(["o"], "o:X")), ["defaultView.view_type"]);
});

test("a view provider is a data-source operation of the module that declares the type", () => {
  const withOps = (deco, ops) => tmpTypes({
    "modules/m/module.ts": dvModule("m") + `export const operations = ${ops};\n`,
    "modules/m/t.ts": `import { ns, defaultView } from "../../lib";\n${deco}\n@ns("m") export class A { title!: string; }\n@ns("m") export class B extends A {}\n`,
    "modules/m/i18n/en.ftl": "m-A-name = { $title }\nm-A--view-description = *{ $title }*\n",
    "modules/m/ui/icons/a.svg": SVG(),
  });
  const source = `[{ name: "describe", dataSource: true }, { name: "write" }]`;
  const dir = withOps(`@defaultView({ icon: "a.svg", provider: "describe" })`, source);
  assert.deepEqual(ids(dir), []);
  const cat = buildCatalog(dir);
  assert.equal(cat.types.find((x) => x.name === "m:A").defaultView.provider, "m:describe", "kept qualified");
  assert.equal(cat.types.find((x) => x.name === "m:B").defaultView, undefined, "inherited at run time");
  assert.deepEqual(ids(withOps(`@defaultView({ icon: "a.svg", provider: "m:describe" })`, source)), []);
  assert.deepEqual(ids(withOps(`@defaultView({ icon: "a.svg", provider: "nope" })`, source)), ["defaultView.provider_unknown"]);
  assert.deepEqual(ids(withOps(`@defaultView({ icon: "a.svg", provider: "o:describe" })`, source)), ["defaultView.provider_unknown"]);
  assert.deepEqual(ids(withOps(`@defaultView({ icon: "a.svg", provider: "write" })`, source)), ["defaultView.provider_not_data_source"]);
  assert.throws(() => buildCatalog(withOps(`@defaultView({ icon: "a.svg", provider: 7 } as any)`, source)), /defaultView.bad_definition|provider/);
});

test("pack carries the checked icons under ui/<name>/icons/ and refuses other files there", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-iconpack-"));
  const put = (rel, text) => { fs.mkdirSync(path.dirname(path.join(repo, rel)), { recursive: true }); fs.writeFileSync(path.join(repo, rel), text); };
  put("i3cm/module.ts", `export const module = { name: "ic", requires: ["base"] };\nexport const rooms: string[] = [];\nexport const profiles = [];\n`);
  put("i3cm/types/t.ts", `import { ns, defaultView } from "@i3cm/lib";\n@defaultView({ icon: "ic.svg" })\n@ns("ic") export class T { title!: string; }\n`);
  put("i3cm/i18n/en.ftl", "ic-T-name = { $title }\nic-T--view-description = *{ $title }*\n");
  put("i3cm/ui/icons/ic.svg", SVG());
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-iconpack-out-"));
  pack({ typesDir, repo, version: "0.1.0", out });
  const files = new Map(untar(zlib.gunzipSync(fs.readFileSync(path.join(out, "ic-0.1.0.tar.gz")))));
  const names = [...files.keys()];
  assert.ok(names.includes("ui/ic/icons/ic.svg"), names.join(" "));
  const part = JSON.parse(files.get("module.json").toString());
  assert.ok(part.modules[0].icons["ic.svg"].startsWith("<svg"));
  put("i3cm/ui/icons/readme.md", "x");
  assert.throws(() => pack({ typesDir, repo, version: "0.1.1", out }), (e) => e.id === "icon.not_svg");
});

test("pack.foreign_dependency: git dependencies other than the kernel repository, pinned, are named", () => {
  const ids = (toml) => foreignDependencies(toml).map((w) => `${w.params.dependency}:${w.line}`);
  const K = "https://github.com/i3cm-org/i3cm-base";
  // pinned to a commit or a tag, with or without .git: nothing to say; registry and path dependencies neither
  assert.deepEqual(ids(`[package]\nname = "x"\n\n[dependencies]\nserde = "1"\nlocal = { path = "../l" }\na = { git = "${K}", rev = "1f2d77c4738bd562c55932a87b058c06fe97f3ff" }\nb = { git = "${K}.git", tag = "v0.12.2", features = ["html"] }\nc = { git = "${K}/", rev = "1f2d77c" }\n`), []);
  // another host or repository, SSH, a branch, nothing pinned, a rev that is no commit id
  const bad = ids([
    "[dependencies]",
    `mdplain = { git = "ssh://git@github.com/someone/private.git", rev = "1f2d77c" }  # private`,
    `other = { git = "https://github.com/i3cm-org/i3cm-mail", tag = "v1" }`,
    `branch = { git = "${K}", branch = "main" }`,
    `bare = { git = "${K}" }`,
    `named = { git = "${K}", rev = "main" }`,
    `scp = { git = "git@github.com:i3cm-org/i3cm-base.git", rev = "1f2d77c" }`,
  ].join("\n"));
  assert.deepEqual(bad, ["mdplain:2", "other:3", "branch:4", "bare:5", "named:6", "scp:7"]);
  const why = foreignDependencies(`[dependencies]\nbranch = { git = "${K}", branch = "main" }\n`, "ops/logic/Cargo.toml")[0];
  assert.equal(why.error_id, "pack.foreign_dependency");
  assert.equal(why.severity, "warning");
  assert.match(why.description, /^ops\/logic\/Cargo\.toml:2: dependency branch: follows the branch main/);
  assert.ok(why.hint.includes(K));
  // every table that takes dependencies, in every spelling TOML allows
  const forms = ids([
    "[dev-dependencies]",
    `d1 = { git = "https://x.org/a" }`,
    "[build-dependencies]",
    `d2 = { git = 'https://x.org/b' }`,
    "[workspace.dependencies]",
    `d3 = { git = "https://x.org/c", rev = "abcdef1" }`,
    `[target.'cfg(target_os = "wasi")'.dependencies]`,
    `d4 = { "git" = "https://x.org/d" }`,
    "[target.wasm32-wasip2.dev-dependencies]",
    `d5.git = "https://x.org/e"`,
    "[dependencies.d6]",
    `rev = "abcdef1"`,
    `git = "https://x.org/f"  # a table of its own`,
    `[patch."${K}"]`,
    `d7 = { git = "https://x.org/g" }`,
    `["replace"]`,
    `"d8:1.0.0" = { git = "https://x.org/h" }`,
    "[[bin]]",
    `name = "x"`,
    `git = "https://x.org/not-a-dependency"`,
    "[package.metadata.x]",
    `y = { git = "https://x.org/not-a-dependency-either" }`,
    `z = """`,
    `[dependencies]`,
    `w = { git = "https://x.org/in-a-string" }`,
    `"""`,
  ].join("\n"));
  assert.deepEqual(forms.sort(), ["d1:2", "d2:4", "d3:6", "d4:8", "d5:10", "d6:13", "d7:15", "d8:1.0.0:17"]);
  // dotted and inline forms at the top
  assert.deepEqual(ids(`dependencies.a.git = "https://x.org/a"\npatch.crates-io.b.git = "https://x.org/b"\n[package]\nname = "p"\n`), ["a:1", "b:2"]);
  assert.deepEqual(ids(`dependencies = { c = { git = "https://x.org/c" } }\n`), ["c:1"]);
  // braces, brackets and # in strings and arrays do not hide what follows
  assert.deepEqual(ids(`[package]\ndescription = "uses { and #"\n[package.metadata.m]\nx = [\n  ["a", "b"],\n]\n[dependencies]\n# old = { git = "https://x.org/old" }\nz = { git = "https://x.org/z#b" }\n`), ["z:9"]);
  // a cargo configuration: patches and git sources
  assert.deepEqual(ids(`[patch.crates-io]\nm = { git = "ssh://git@github.com/someone/private.git" }\n[source.mine]\ngit = "https://x.org/s"\n[source.vendored]\ndirectory = "vendor"\n`), ["m:2", "mine:4"]);
  // a file that is no TOML says so
  const broken = foreignDependencies(`[dependencies\na = 1\n`);
  assert.equal(broken.length, 1);
  assert.match(broken[0].description, /not read as TOML/);
});

test("pack warns about foreign git dependencies of ops/ and packs all the same", () => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-ops-"));
  fs.cpSync(path.resolve(here, "../../../tests/modules/sample"), repo, { recursive: true });
  const put = (rel, text) => { fs.mkdirSync(path.dirname(path.join(repo, rel)), { recursive: true }); fs.writeFileSync(path.join(repo, rel), text); };
  put("ops/Cargo.toml", `[workspace]\nmembers = ["logic", "component"]\n\n[workspace.dependencies]\ni3cm-text = { git = "https://github.com/i3cm-org/i3cm-base.git", tag = "v0.12.2" }\n`);
  put("ops/component/Cargo.toml", `[package]\nname = "c"\n\n[dependencies]\ni3cm-text = { workspace = true }\n`);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-ops-out-"));
  assert.deepEqual(pack({ typesDir, repo, version: "0.1.0", out }).warnings, []);
  // a member that reaches a private repository; the build output of ops/ is not read
  put("ops/logic/Cargo.toml", `[package]\nname = "l"\n\n[dependencies]\nmdplain = { git = "ssh://git@github.com/someone/private.git" }\n`);
  put("ops/target/release/build/x/Cargo.toml", `[dependencies]\ny = { git = "https://x.org/y" }\n`);
  const e = pack({ typesDir, repo, version: "0.1.1", out });
  assert.deepEqual(e.warnings.map((w) => [w.error_id, w.file, w.line, w.params.dependency]), [["pack.foreign_dependency", "ops/logic/Cargo.toml", 5, "mdplain"]]);
  assert.ok(fs.existsSync(path.join(out, e.file)), "packed all the same");
  assert.equal(JSON.parse(fs.readFileSync(path.join(out, "sample-0.1.1.json"), "utf8")).warnings, undefined, "not in the registry entry");
  // the command line: the warning on stderr, the result (with its warnings) on stdout, exit 0
  const r = spawnSync(process.execPath, [path.resolve(here, "../pack.mjs"), typesDir, repo, "--version", "0.1.2", "--out", out], { encoding: "utf8", env: { ...process.env, I3CM_SIGNING_KEY: "", GITHUB_ACTIONS: "" } });
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stderr, /pack: warning pack\.foreign_dependency: ops\/logic\/Cargo\.toml:5: dependency mdplain: git ssh:\/\/git@github\.com\/someone\/private\.git is not https:\/\/github\.com\/i3cm-org\/i3cm-base/);
  assert.equal(JSON.parse(r.stdout).warnings.length, 1);
  // also read: cargo configurations under ops/ and at the top, the repo's own workspace manifest,
  // a Cargo.toml linked from within the repo; not a link that leaves it
  fs.rmSync(path.join(repo, "ops/logic/Cargo.toml"));
  put("ops/.cargo/config.toml", `[patch.crates-io]\np = { git = "https://x.org/p" }\n`);
  put(".cargo/config.toml", `[source.s]\ngit = "https://x.org/s"\n`);
  put("Cargo.toml", `[workspace]\nmembers = ["ops/component"]\n[workspace.dependencies]\nw = { git = "https://x.org/w" }\n`);
  put("shared/Cargo.toml", `[dependencies]\nl = { git = "https://x.org/l" }\n`);
  fs.mkdirSync(path.join(repo, "ops/linked"));
  fs.symlinkSync(path.join(repo, "shared/Cargo.toml"), path.join(repo, "ops/linked/Cargo.toml"));
  const outside = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-ops-outside-"));
  fs.writeFileSync(path.join(outside, "Cargo.toml"), `[dependencies]\no = { git = "https://x.org/o" }\n`);
  fs.symlinkSync(outside, path.join(repo, "ops/elsewhere"));
  const all = pack({ typesDir, repo, version: "0.1.3", out }).warnings.map((w) => `${w.file}:${w.params.dependency}`).sort();
  assert.deepEqual(all, [".cargo/config.toml:s", "Cargo.toml:w", "ops/.cargo/config.toml:p", "ops/linked/Cargo.toml:l"]);
});

test("an operation that acts as a granting carrier and is not humanOnly is warned about", async () => {
  const { checkGrantsWithoutHuman } = await import("../typecat.mjs");
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-grants-"));
  fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
  fs.writeFileSync(path.join(repo, "i3cm/module.ts"),
    `export const module = { name: "gr", requires: ["base"] };\n` +
    `export const profiles = [{ name: "granter", rights: [{ sign: "+", art: ["grant"], types: ["base:Assignment"] }] }, { name: "deputy", includes: ["gr:granter"], rights: [] }, { name: "plain", rights: [{ sign: "+", art: ["read"], types: ["gr:Doc"] }] }];\n` +
    `export const carriers = [{ name: "boss", profiles: ["deputy"] }, { name: "clerk", profiles: ["plain"] }];\n` +
    `export const operations = [{ name: "promote", impersonates: ["boss"] }, { name: "safe", impersonates: ["boss"], humanOnly: true }, { name: "file", impersonates: ["clerk"] }, { name: "own" }];\n`);
  fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("gr") export class Doc { title?: string; }\n`);
  const cat = buildCatalog(typesDir, { modules: [repo] });
  const w = checkGrantsWithoutHuman(cat);
  assert.deepEqual(w.map((i) => [i.error_id, i.severity, i.params.operation]), [["operation.grants_without_human", "warning", "promote"]], JSON.stringify(w));
  assert.deepEqual(checkGrantsWithoutHuman(buildCatalog(typesDir)), [], "base and the bundled types are clean");
});

test("an operation for hooks only is not warned about; one a hook runs without hookOnly is, with the fix", async () => {
  const { checkGrantsWithoutHuman } = await import("../typecat.mjs");
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-grants-hook-"));
  fs.mkdirSync(path.join(repo, "i3cm/types"), { recursive: true });
  fs.writeFileSync(path.join(repo, "i3cm/module.ts"),
    `export const module = { name: "gh", requires: ["base"] };\n` +
    `export const profiles = [{ name: "granter", rights: [{ sign: "+", art: ["grant"], types: ["base:Assignment"] }] }];\n` +
    `export const carriers = [{ name: "boss", profiles: ["granter"] }];\n` +
    `export const operations = [{ name: "staff", impersonates: ["boss"], hookOnly: true }, { name: "both", impersonates: ["boss"] }, { name: "nightly", impersonates: ["boss"] }];\n` +
    `export const hooks = [{ type: "gh:Doc", on: "create", op: "staff" }, { type: "gh:Doc", on: "update", op: "both" }];\n` +
    `export const schedules = [{ op: "nightly", rrule: "FREQ=DAILY" }];\n`);
  fs.writeFileSync(path.join(repo, "i3cm/types/a.ts"), `import { ns } from "@i3cm/lib";\n@ns("gh") export class Doc { title?: string; }\n`);
  const w = checkGrantsWithoutHuman(buildCatalog(typesDir, { modules: [repo] }));
  assert.deepEqual(w.map((i) => i.params.operation), ["both", "nightly"], JSON.stringify(w));
  assert.ok(w.every((i) => i.severity === "warning"), JSON.stringify(w));
  assert.match(w[0].description, /mark it hookOnly/);
  assert.match(w[1].description, /neither humanOnly nor hookOnly: let the schedule run an operation that acts as a carrier without grant/);
});

test("@retries: processing types and their generated failure types", () => {
  const src = `import { ns, requires, retries, failureContext } from "../../lib";
@ns("x") export class Doc { title?: string; }
@ns("x") @requires(Doc) @retries(5) @failureContext("unpack") export class Unpack {}
@ns("x") @requires(Doc) @retries() export class Render {}
`;
  const issues = [];
  const cat = buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": src }), { issues });
  assert.ok(!issues.some((i) => i.severity === "error" && i.error_id.startsWith("failure.")), JSON.stringify(issues));
  const unpack = cat.types.find((t) => t.name === "x:Unpack");
  assert.equal(unpack.retries, 5);
  assert.equal(unpack.failureType, "x:UnpackFailure");
  assert.equal(unpack.failureContext, "x:unpack");
  const render = cat.types.find((t) => t.name === "x:Render");
  assert.equal(render.retries, 3, "default 3");
  assert.equal(render.failureContext, "x:Render", "without a context: the processing type");
  const f = cat.types.find((t) => t.name === "x:UnpackFailure");
  assert.equal(f.extends, "base:Failure");
  assert.deepEqual(f.requires, { mode: "any", types: ["x:Unpack"] });
  assert.equal(f.failureOf, "x:Unpack");
  assert.ok(!("retries" in cat.types.find((t) => t.name === "x:Doc")));
  const base = buildCatalog(typesDir);
  const bf = base.types.find((t) => t.name === "base:Failure");
  assert.equal(bf.noFreeze, true);
  assert.equal(bf.abstract, true);
  assert.ok(base.types.find((t) => t.name === "base:FailureLog"));
  const errs = (s) => {
    const is = [];
    buildCatalog(tmpTypes({ "modules/x/module.ts": mod("x"), "modules/x/types.ts": `import { ns, retries, failureContext } from "../../lib";\n${s}` }), { issues: is });
    return is.filter((i) => i.severity === "error" && i.error_id.startsWith("failure.")).map((i) => i.error_id);
  };
  assert.deepEqual(errs(`@ns("x") @retries(21) export class A {}\n`), ["failure.bad_retries"]);
  assert.deepEqual(errs(`@ns("x") @retries(0) export class A {}\n`), ["failure.bad_retries"]);
  assert.deepEqual(errs(`@ns("x") @failureContext("c") export class A {}\n`), ["failure.context_without_retries"]);
  assert.deepEqual(errs(`@ns("x") @retries(2) export class A {}\n@ns("x") export class AFailure {}\n`), ["failure.name_taken"]);
});

/** A module repo with room kinds: `files` replace or add files of the repo. */
function kindRepo(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-kinds-"));
  const all = {
    "i3cm/module.ts": `import type { ProfileDef, RoomKindDef, HookDef } from "@i3cm/lib";
export const module = { name: "mb", requires: ["base"] };
export const rooms: string[] = [];
export const profiles: ProfileDef[] = [
  { name: "owner", rights: [{ sign: "+", art: ["read", "write"], types: ["mb:Mailbox"] }] },
  { name: "reader", rights: [{ sign: "+", art: ["read"], types: ["mb:Mailbox"] }] },
];
export const operations = [{ name: "pickClerk" }];
export const hooks: HookDef[] = [{ kind: "mailbox", on: "seat", phase: "after", op: "pickClerk" }];
export const roomKinds: RoomKindDef[] = [{
  name: "mailbox", title: { en: "Mailbox" }, serves: { type: "Mailbox", via: "room" },
  seats: [
    { name: "owner", title: { en: "Owner" }, profiles: ["owner"], single: true, fill: "grant" },
    { name: "clerk", title: { en: "Clerk" }, profiles: ["reader"], fill: "operation", operation: "pickClerk" },
  ],
}];
`,
    "i3cm/types/mail.ts": `import { ns, seat, Ref } from "@i3cm/lib";
import { Room, Account, Carrier } from "@i3cm/base";
@ns("mb") export class Mailbox {
  title!: string;
  room?: Ref<Room, "mailboxes">;
  @seat("mailbox", "owner") owner?: Ref<Account, "ownedMailboxes">;
  @seat("mailbox", ["owner", "clerk"]) staff?: Ref<Carrier, "staffedMailboxes">[];
}
`,
    ...files,
  };
  for (const [name, content] of Object.entries(all)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    fs.writeFileSync(path.join(dir, name), content);
  }
  return dir;
}

test("reads room kinds, seat hooks and @seat; qualifies names", () => {
  const cat = buildCatalog(typesDir, { modules: [kindRepo()] });
  const m = cat.modules.find((x) => x.name === "mb");
  const k = m.roomKinds[0];
  assert.equal(k.name, "mailbox");
  assert.deepEqual(k.serves, { type: "mb:Mailbox", via: "room" });
  assert.deepEqual(k.seats[0].profiles, ["mb:owner"]);
  assert.equal(k.seats[1].operation, "pickClerk");
  const h = m.hooks.find((x) => x.on === "seat");
  assert.equal(h.kind, "mb:mailbox");
  const owner = cat.references.find((r) => r.name === "mb:Mailbox.owner");
  assert.deepEqual(owner.seat, { kind: "mb:mailbox", seats: ["owner"] });
  const staff = cat.references.find((r) => r.name === "mb:Mailbox.staff");
  assert.deepEqual(staff.seat, { kind: "mb:mailbox", seats: ["owner", "clerk"] });
  assert.ok(cat.types.find((t) => t.name === "base:Room").attributes.some((a) => a.name === "kind"));
  assert.ok(cat.types.find((t) => t.name === "base:Group").attributes.some((a) => a.name === "seat"));
});

test("refuses bad room kinds and @seat", () => {
  const fails = (files, id) => {
    let e;
    try {
      buildCatalog(typesDir, { modules: [kindRepo(files)] });
    } catch (x) {
      e = x;
    }
    assert.ok(e, `expected ${id}`);
    assert.equal(e.id ?? e.error_id ?? e.errorId, id, String(e));
  };
  const base = fs.readFileSync(path.join(kindRepo(), "i3cm/module.ts"), "utf8");
  fails({ "i3cm/module.ts": base.replace(`name: "owner", title`, `name: "own:er", title`) }, "roomKinds.bad_definition");
  fails({ "i3cm/module.ts": base.replace(`profiles: ["owner"]`, `profiles: ["base:admin"]`) }, "seat.foreign_profile");
  fails({ "i3cm/module.ts": base.replace(`op: "pickClerk" }];`, `op: "nothing" }];`) }, "typecat.unknown_operation");
  const types = fs.readFileSync(path.join(kindRepo(), "i3cm/types/mail.ts"), "utf8");
  fails({ "i3cm/types/mail.ts": types.replace(`@seat("mailbox", "owner")`, `@seat("mailbox", "nobody")`) }, "seat.bad_derived");
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { locate, blankComments, lineColumn, offsetOf, baseName, base64Text, contentOp } from "../lib/sources.js";
import { highlight, highlightTs, languageOf, escapeHtml } from "../lib/highlight.js";

const files = [
  { path: "types/loan.ts", text: 'import { ns } from "@i3cm/lib";\n\n@ns("lend")\nexport class Loan {\n  due?: LocalDate;\n}\n' },
  { path: "aspects/loans.ts", text: 'export const loans = aspect("loans", {\n  entry: { type: "lend:Loan" },\n});\n' },
  { path: "module.ts", text: 'export const rooms: string[] = ["lend"];\nexport const profiles = [\n  { name: "clerk", rights: [] },\n];\n' },
];

test("locating declarations", () => {
  assert.deepEqual(locate(files, "type", "lend:Loan"), { file: "types/loan.ts", line: 4, column: 8 });
  assert.deepEqual(locate(files, "aspect", "lend:loans"), { file: "aspects/loans.ts", line: 1, column: 22 });
  assert.deepEqual(locate(files, "profile", "lend:clerk"), { file: "module.ts", line: 3, column: 5 });
  assert.deepEqual(locate(files, "room", "lend"), { file: "module.ts", line: 1, column: 34 });
  assert.equal(locate(files, "type", "lend:Missing"), null);
});

test("locating module code in module.ts", () => {
  const text = [
    'export const profiles: ProfileDef[] = [ { name: "check", rights: [] } ];',      // 1: same name, other list
    'export const carriers: CarrierDef[] = [ { name: "system", profiles: [] } ];',   // 2
    "export const operations: OperationDef[] = [",                                   // 3
    '  { name: "remind" },',                                                         // 4
    '  { name: "check" },',                                                          // 5
    "];",
    "export const hooks: HookDef[] = [",                                             // 7
    '  { type: "lend:Loan", on: "create", phase: "before", op: "check" },',          // 8
    '{ type: "lend:Loan", on: "update", op: "check" },',                            // 9
    "];",
    'export const schedules: ScheduleDef[] = [ { op: "remind", rrule: "FREQ=DAILY" } ];', // 10
    "export const filters: Record<string, FilterDef> = {",                           // 11
    "  late: { type: \"lend:Loan\", where: \"due < today()\" },",                // 12
    '  "open": { type: "lend:Loan", where: "returned = false" },',                   // 13
    "};",
  ].join("\n");
  const code = [{ path: "types/loan.ts", text: "export const x = 1;" }, { path: "module.ts", text }];
  assert.deepEqual(locate(code, "operation", "check"), { file: "module.ts", line: 5, column: 5 });
  assert.deepEqual(locate(code, "carrier", "lend:system"), { file: "module.ts", line: 2, column: 43 });
  assert.deepEqual(locate(code, "hook", "check"), { file: "module.ts", line: 8, column: 55 });
  assert.deepEqual(locate(code, "hook", "check", 1), { file: "module.ts", line: 9, column: 36 });
  assert.equal(locate(code, "hook", "check", 2), null);
  assert.deepEqual(locate(code, "schedule", "remind"), { file: "module.ts", line: 11, column: 45 });
  assert.deepEqual(locate(code, "filter", "lend:late"), { file: "module.ts", line: 13, column: 3 });
  assert.deepEqual(locate(code, "filter", "lend:open"), { file: "module.ts", line: 14, column: 3 });
  assert.equal(locate(code, "operation", "missing"), null);
  assert.equal(locate(code, "hook", "remind"), null);
  // the list may be in several files: each file is searched within its own list
  const two = [
    { path: "module.ts", text: 'export const operations = [ { name: "a" } ];\nexport const hooks = [];\n' },
    { path: "more/module.ts", text: '// other\nexport const operations = [\n  { name: "b" },\n];\n' },
  ];
  assert.deepEqual(locate(two, "operation", "b"), { file: "more/module.ts", line: 3, column: 5 });
  assert.deepEqual(locate(two, "operation", "a"), { file: "module.ts", line: 1, column: 31 });
});

test("comments do not count, and entries are counted across files", () => {
  assert.equal(blankComments('a // x "y"\nb /* c\nd */ e "//no" \'/*\''), 'a         \nb     \n     e "//no" \'/*\'');
  const files = [
    { path: "module.ts", text: 'export const hooks = [\n  // { op: "check" },\n  { op: "check" },\n];\n' },
    { path: "extra/module.ts", text: 'export const hooks = [ /* { op: "check" } */ { op: "check" } ];\n' },
  ];
  assert.deepEqual(locate(files, "hook", "check", 0), { file: "module.ts", line: 3, column: 5 });
  assert.deepEqual(locate(files, "hook", "check", 1), { file: "extra/module.ts", line: 1, column: 48 });
  assert.equal(locate(files, "hook", "check", 2), null);
});

test("offsets, lines and columns", () => {
  const t = "ab\ncde\nf";
  assert.deepEqual(lineColumn(t, 4), { line: 2, column: 2 });
  assert.equal(offsetOf(t, 2, 2), 4);
  assert.equal(offsetOf(t, 9, 1), t.length);
  assert.equal(baseName("types/loan.ts"), "loan.ts");
});

test("highlighting escapes and marks tokens", () => {
  const h = highlightTs('@ns("x") class A { n!: Ref<B, "e">; } // <c>');
  assert.match(h, /<span class="tk-decorator">@ns<\/span>/);
  assert.match(h, /<span class="tk-keyword">class<\/span>/);
  assert.match(h, /<span class="tk-type">Ref<\/span>/);
  assert.match(h, /<span class="tk-comment">\/\/ &lt;c&gt;<\/span>/);
  assert.equal(highlight("<b>", "plain"), "&lt;b&gt;");
  assert.equal(languageOf("ui/x.html"), "html");
  assert.equal(languageOf("README"), "plain");
  assert.equal(escapeHtml('"&'), "&quot;&amp;");
  // highlighting never changes the text
  const src = 'const s = `a${b}`; /* x */ 12.5 "u\\"v"';
  assert.equal(highlightTs(src).replace(/<[^>]+>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&amp;/g, "&"), src);
});

test("HTML highlighting keeps the text", () => {
  const src = '<template data-aspect="x"><!-- c --><span data-attr="a"></span></template>';
  const h = highlight(src, "html");
  assert.equal(h.replace(/<[^>]+>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&amp;/g, "&"), src);
});

test("content operation with UTF-8 text", () => {
  assert.equal(base64Text("Größe"), Buffer.from("Größe", "utf8").toString("base64"));
  assert.deepEqual(contentOp("f", "types/a.ts", "x"), { op: "content", id: "f", mediaType: "text/plain", filename: "a.ts", base64: "eA==" });
  const big = "ä".repeat(100000);
  assert.equal(Buffer.from(base64Text(big), "base64").toString("utf8"), big);
});

test("a new module's name is checked and quoted safely", async () => {
  const { moduleNameOk, moduleTs } = await import("../lib/sources.js");
  for (const ok of ["lend", "my_club", "a-b", "Tasks2"]) assert.ok(moduleNameOk(ok), ok);
  for (const bad of ["", "1x", "a b", 'x"; alert(1); "', "../x", "a".repeat(65)]) assert.ok(!moduleNameOk(bad), bad);
  const ts = moduleTs("lend");
  assert.match(ts, /export const module = \{ name: "lend", requires: \["base"\] \};/);
  assert.match(ts, /export const rooms: string\[\] = \["lend"\];/);
});

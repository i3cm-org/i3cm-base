// Browser code of a module (i3cm/ui/**/*.ts and *.js): each file is translated on its own into an
// ES module (no bundling); relative imports of .ts files are rewritten to .js. Checks:
// - ui.compile_error  the file does not parse
// - ui.import         an import other than "@i3cm/ui" or an existing own file (relative path with
//                     its extension, inside the module's ui directory)
// - ui.too_large      more than 5 MiB of translated code
// - ui.tag_name       customElements.define with a tag name outside the module's namespace (<ns>-…)
// The entry of a module is ui/<ns>.ts (or .js); the frame imports modules/<ns>/<ns>.js.
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const CODE = /\.(ts|js|mjs)$/;
const UI_TYPES = new URL("./ui-types/i3cm-ui.d.ts", import.meta.url).pathname;
const MAX_UI_BYTES = 5 * 1024 * 1024;
const skip = (f) => f.endsWith(".d.ts") || /\.test\.(ts|js|mjs)$/.test(f);

/** All code files below dir, relative paths, sorted. */
function codeFiles(dir, rel = "") {
  const out = [];
  for (const e of fs.readdirSync(path.join(dir, rel), { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    if (e.name.startsWith(".") || e.name === "node_modules") continue;
    const r = rel ? `${rel}/${e.name}` : e.name;
    if (e.isDirectory()) out.push(...codeFiles(dir, r));
    else if (CODE.test(e.name) && !skip(e.name)) out.push(r);
  }
  return out;
}

/** The entry file name of a module's browser code ("<ns>.js"), or null without one. */
export function uiEntry(ns, dir) {
  return ["ts", "js", "mjs"].some((x) => fs.existsSync(path.join(dir, `${ns}.${x}`))) ? `${ns}.js` : null;
}

/** Translate and check the browser code of module `ns` in `dir` (its i3cm/ui directory).
 *  Returns { files: [[relPath, Buffer]] (relative to ui/<ns>/), issues }. */
export function compileUi(ns, dir) {
  const files = [], issues = [];
  const issue = (error_id, description, file, line, params = {}) =>
    issues.push({ severity: "error", source: "typecat", error_id, description, params: { module: ns, ...params }, file: path.join(dir, file), line });
  // types: the TypeScript files against the DOM and the declarations of @i3cm/ui
  const tsFiles = codeFiles(dir).filter((f) => f.endsWith(".ts")).map((f) => path.join(dir, f));
  if (tsFiles.length) {
    const program = ts.createProgram(tsFiles, {
      target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
      lib: ["lib.es2022.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"], allowImportingTsExtensions: true, noEmit: true,
      strict: true, skipLibCheck: true, types: [], paths: { "@i3cm/ui": [UI_TYPES] },
    });
    for (const d of ts.getPreEmitDiagnostics(program)) {
      if (!d.file || !d.file.fileName.startsWith(dir)) continue;
      // unresolved imports are reported as ui.import below (foreign, missing or outside)
      if (d.code === 2307) continue;
      issue("ui.compile_error", `does not compile: ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`, path.relative(dir, d.file.fileName), d.file.getLineAndCharacterOfPosition(d.start ?? 0).line + 1, { code: `ts.${d.code}` });
    }
  }
  for (const rel of codeFiles(dir)) {
    const text = fs.readFileSync(path.join(dir, rel), "utf8");
    const isTs = rel.endsWith(".ts");
    const sf = ts.createSourceFile(rel, text, ts.ScriptTarget.ES2022, true, isTs ? ts.ScriptKind.TS : ts.ScriptKind.JS);
    const lineOf = (n) => sf.getLineAndCharacterOfPosition(n.getStart(sf)).line + 1;
    if (!isTs) for (const d of sf.parseDiagnostics ?? [])
      issue("ui.compile_error", `does not compile: ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`, rel, sf.getLineAndCharacterOfPosition(d.start ?? 0).line + 1);
    // specifier literals to rewrite in the source, by position (never other strings)
    const edits = [];
    const checkSpec = (spec, node, lit) => {
      if (spec === "@i3cm/ui") return;
      if (spec.startsWith("./") || spec.startsWith("../")) {
        const target = path.posix.normalize(path.posix.join(path.posix.dirname(rel), spec));
        if (target.startsWith("../") || target === "..") {
          issue("ui.import", `import of "${spec}" leaves the module's ui directory: module code imports its own files only`, rel, lineOf(node), { import: spec });
        } else if (!/\.(ts|js|mjs)$/.test(spec)) {
          issue("ui.import", `import of "${spec}" without its extension: the browser loads exactly this path (write "${spec}.ts" or "${spec}.js")`, rel, lineOf(node), { import: spec });
        } else if (!fs.existsSync(path.join(dir, target))) {
          issue("ui.import", `import of "${spec}": no such file in the module's ui directory`, rel, lineOf(node), { import: spec });
        } else if (/\.(ts|mjs)$/.test(spec) && lit) {
          edits.push([lit.getStart(sf) + 1, lit.getEnd() - 1, spec.replace(/\.(ts|mjs)$/, ".js")]);
        }
        return;
      }
      issue("ui.import", `import of "${spec}": module code may import "@i3cm/ui" and its own files (relative paths) only`, rel, lineOf(node), { import: spec });
    };
    const visit = (n) => {
      if ((ts.isImportDeclaration(n) || ts.isExportDeclaration(n)) && n.moduleSpecifier && ts.isStringLiteral(n.moduleSpecifier))
        checkSpec(n.moduleSpecifier.text, n, n.moduleSpecifier);
      if (ts.isCallExpression(n) && n.expression.kind === ts.SyntaxKind.ImportKeyword) {
        const a = n.arguments[0];
        if (a && ts.isStringLiteralLike(a)) checkSpec(a.text, n, a);
        else issue("ui.import", "import() with a computed name: module code may import \"@i3cm/ui\" and its own files only", rel, lineOf(n));
      }
      if (ts.isCallExpression(n) && ts.isPropertyAccessExpression(n.expression) && n.expression.name.text === "define" &&
          /(^|\.)customElements$/.test(n.expression.expression.getText(sf))) {
        const a = n.arguments[0];
        const tag = a && ts.isStringLiteralLike(a) ? a.text : null;
        if (tag === null) issue("ui.tag_name", `customElements.define with a computed tag name; tags of module ${ns} are literal and start with "${ns}-"`, rel, lineOf(n));
        else if (!tag.startsWith(`${ns}-`)) issue("ui.tag_name", `tag <${tag}> is outside the namespace of module ${ns}; tag names start with "${ns}-"`, rel, lineOf(n), { tag });
      }
      ts.forEachChild(n, visit);
    };
    visit(sf);
    let src = text;
    for (const [from, to, rep] of edits.sort((a, b) => b[0] - a[0])) src = src.slice(0, from) + rep + src.slice(to);
    const js = isTs
      ? ts.transpileModule(src, { fileName: rel, compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, useDefineForClassFields: true, verbatimModuleSyntax: false } }).outputText
      : src;
    files.push([rel.replace(/\.(ts|mjs)$/, ".js"), Buffer.from(js)]);
  }
  const total = files.reduce((n, [, b]) => n + b.length, 0);
  if (total > MAX_UI_BYTES) issue("ui.too_large", `the translated browser code of module ${ns} has ${total} bytes; at most ${MAX_UI_BYTES} (5 MiB)`, ".", 1, { bytes: String(total), limit: "5 MiB" });
  return { files, issues };
}

/** The checks of compileUi for every module of a catalog with a ui directory. */
export function checkUiCode(catalog) {
  const issues = [];
  for (const [ns, dir] of catalog.uiDirs ?? []) issues.push(...compileUi(ns, dir).issues);
  return issues;
}

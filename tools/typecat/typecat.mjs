#!/usr/bin/env node
// typecat: reads i3cm type definitions (TypeScript) and writes catalog.json.
// Usage: typecat <typesDir> [--module <repo>]... [--out catalog.json] [--ui-out <dir>]
//        typecat check <typesDir> [--module <repo>]... [--server <i3cm-server>]   all issues with positions as JSON (exit 1 on an error);
//          also runs the server's own checks (`i3cm-server module check` on the parts of the modules given with --module,
//          else `i3cm-server catalog check`; binary from --server, I3CM_SERVER or PATH; `--server none` leaves it out)
//   --module (repeatable) or I3CM_MODULES (colon-separated): module repos outside the kernel, laid out
//   as <repo>/i3cm/module.ts, i3cm/types/, i3cm/aspects/, i3cm/i18n/, i3cm/ui/. Their sources import
//   the kernel through "@i3cm/lib" and "@i3cm/base".
import ts from "typescript";
import { compileUi, checkUiCode, uiEntry } from "./ui.mjs";
import { isPublished, unpackModule } from "./deps.mjs";
import { readIcons } from "./icons.mjs";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { spawnSync } from "node:child_process";

export const FORMAT = 1;

// The kinds of change a hook in phase `transaction` can ask for (`on`).
export const TRANSACTION_KINDS = ["create", "update", "delete", "attach", "detach", "link", "unlink", "content", "text", "freeze", "part"];

// `mandatory` of a module: true (every tenant), false, or "development" (every development
// tenant, nowhere else; needs developmentOnly: true so that other tenants cannot activate it)
function mandatoryOf(v) {
  if (v.mandatory === undefined || v.mandatory === null || v.mandatory === false) return false;
  if (v.mandatory === true) return true;
  if (v.mandatory !== "development")
    throw new CatError("typecat.mandatory", 'module.mandatory is true, false or "development"', { module: v.name, mandatory: JSON.stringify(v.mandatory) });
  if (v.developmentOnly !== true)
    throw new CatError("typecat.mandatory", 'a module with mandatory: "development" declares developmentOnly: true as well', { module: v.name });
  return "development";
}

// `minKernel` of a module: the smallest kernel version it runs on, MAJOR.MINOR.PATCH, optionally
// with a SemVer pre-release ("0.13.0-alpha.2"); no build metadata
const MIN_KERNEL = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-(0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(\.(0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*)?$/;
function minKernelOf(v) {
  if (typeof v.minKernel !== "string" || !MIN_KERNEL.test(v.minKernel))
    throw new CatError("typecat.min_kernel", 'module.minKernel is a kernel version as MAJOR.MINOR.PATCH, optionally with a pre-release, like "0.12.1" or "0.13.0-alpha.2"', { module: v.name, minKernel: JSON.stringify(v.minKernel) });
  return v.minKernel;
}

// `kernelFeatures` of a module: names of features the kernel lists in GET /v1/version
function kernelFeaturesOf(v) {
  const f = v.kernelFeatures;
  if (!Array.isArray(f) || !f.every((x) => typeof x === "string" && /^[a-z0-9]+(-[a-z0-9]+)*$/.test(x)))
    throw new CatError("typecat.kernel_features", 'module.kernelFeatures is a list of kernel feature names as GET /v1/version lists them, like ["module-transactions"]', { module: v.name, kernelFeatures: JSON.stringify(f) });
  return [...new Set(f)];
}

class CatError extends Error {
  constructor(id, description, params = {}, hint = null) { super(description); this.id = id; this.params = params; if (hint) this.hint = hint; }
}

// `first: { n, per?, order? }` of a named filter: the shape here, names and kinds of the keys when
// the kernel loads the catalog. A key is a name; an order key may end in ` asc` or ` desc`. `per`
// and `order` also take a single string.
function firstOf(module, filter, f) {
  const bad = (msg, extra = {}) => new CatError("filter.bad_first", msg, { module, filter, ...extra });
  if (typeof f !== "object" || f === null || Array.isArray(f)) throw bad("first is { n, per?, order? }");
  for (const k of Object.keys(f)) if (!["n", "per", "order"].includes(k)) throw bad("first takes only n, per and order", { key: k });
  if (!Number.isInteger(f.n) || f.n < 1 || f.n > 1000) throw bad("first.n is a whole number from 1 to 1000", { n: JSON.stringify(f.n) });
  const keys = (v, ordered) => {
    const list = v === undefined ? [] : typeof v === "string" ? [v] : v;
    if (!Array.isArray(list) || list.length > 3 || list.some((x) => typeof x !== "string"))
      throw bad("first.per and first.order are a name or a list of at most 3 names");
    for (const x of list)
      if (!(ordered ? /^[A-Za-z_][\w]*(\s+(asc|desc))?$/ : /^[A-Za-z_][\w]*$/).test(x.trim()))
        throw bad(ordered ? "an order key is a name, optionally followed by asc or desc" : "a group key is a name alone", { key: x });
    return list.map((x) => x.trim().replace(/\s+/g, " "));
  };
  const out = { n: f.n };
  const per = keys(f.per, false);
  const order = keys(f.order, true);
  if (per.length) out.per = per;
  if (order.length) out.order = order;
  return out;
}

// Where a node sits: absolute file, 1-based line and column.
function posOf(node) {
  if (!node || !node.getSourceFile) return null;
  const sf = node.getSourceFile();
  const lc = sf.getLineAndCharacterOfPosition(node.getStart(sf));
  return { file: sf.fileName, line: lc.line + 1, column: lc.character + 1 };
}

// Run fn; in collecting mode (opts.issues is an array) a CatError becomes an issue at node and
// the build goes on with the next declaration, otherwise it is thrown.
function guarded(issues, node, fn, fallbackFile) {
  try { return fn(); } catch (e) {
    if (!(e instanceof CatError) || !issues) throw e;
    const p = posOf(node) ?? (fallbackFile ? { file: fallbackFile, line: 1, column: 1 } : {});
    issues.push({ severity: "error", source: "typecat", error_id: e.id, description: e.message, params: e.params, ...(e.hint ? { hint: e.hint } : {}), ...p });
    return undefined;
  }
}

function decoratorsOf(node) {
  const ds = ts.canHaveDecorators(node) ? ts.getDecorators(node) ?? [] : [];
  return ds.map((d) => {
    const e = d.expression;
    if (ts.isIdentifier(e)) return { name: e.text, args: [] };
    if (ts.isCallExpression(e) && ts.isIdentifier(e.expression)) return { name: e.expression.text, args: [...e.arguments] };
    return { name: "?", args: [] };
  });
}

function literalStrings(node) {
  // "a" | "b" | "c"  or  "a"
  if (ts.isLiteralTypeNode(node) && ts.isStringLiteral(node.literal)) return [node.literal.text];
  if (ts.isUnionTypeNode(node)) return node.types.flatMap(literalStrings);
  throw new CatError("typecat.literal_expected", "string literal type expected", { text: node.getText() });
}

function cardOf(text) {
  switch (text) {
    case "1": return { min: 1, max: 1 };
    case "0..1": return { min: 0, max: 1 };
    case "1..n": return { min: 1, max: null };
    case "0..n": return { min: 0, max: null };
    default: throw new CatError("typecat.bad_cardinality", "unknown cardinality", { card: text });
  }
}

// Convert a literal initializer (object/array/string/number/boolean) to JSON.
// `consts`: module-level consts of the same file (name -> initializer), so that a literal held in a
// const can be referenced, e.g. one node definition shared by several aspects. Static only.
function literalJson(node, consts = new Map(), seen = new Set()) {
  if (ts.isAsExpression(node) || ts.isSatisfiesExpression?.(node)) return literalJson(node.expression, consts, seen);
  if (ts.isIdentifier(node) && consts.has(node.text)) {
    if (seen.has(node.text)) throw new CatError("typecat.literal_cycle", "const refers to itself", { name: node.text });
    return literalJson(consts.get(node.text), consts, new Set([...seen, node.text]));
  }
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return node.text;
  if (ts.isNumericLiteral(node)) return Number(node.text);
  if (node.kind === ts.SyntaxKind.TrueKeyword) return true;
  if (node.kind === ts.SyntaxKind.FalseKeyword) return false;
  if (ts.isArrayLiteralExpression(node)) return node.elements.map((e) => literalJson(e, consts, seen));
  if (ts.isObjectLiteralExpression(node)) {
    const o = {};
    for (const p of node.properties) {
      if (ts.isSpreadAssignment(p)) { Object.assign(o, literalJson(p.expression, consts, seen)); continue; }
      if (ts.isShorthandPropertyAssignment(p)) { o[p.name.text] = literalJson(p.name, consts, seen); continue; }
      if (!ts.isPropertyAssignment(p)) throw new CatError("typecat.literal_expected", "plain property expected", { text: p.getText() });
      o[p.name.getText().replace(/^["']|["']$/g, "")] = literalJson(p.initializer, consts, seen);
    }
    return o;
  }
  throw new CatError("typecat.literal_expected", "literal value expected", { text: node.getText() });
}

// A module root given from outside: the repo (with i3cm/module.ts), the i3cm directory itself, or
// the module's published package (`<name>-<version>.tar.gz`) or its registry entry (`.json`),
// whose sources are unpacked after checking their checksums (deps.mjs).
export function moduleRoot(p) {
  if (isPublished(p)) {
    try { return unpackModule(p); } catch (e) { throw e.id ? new CatError(e.id, e.message, e.params) : e; }
  }
  const abs = path.resolve(p);
  for (const d of [path.join(abs, "i3cm"), abs]) if (fs.existsSync(path.join(d, "module.ts"))) return d;
  throw new CatError("typecat.module_root", "no i3cm/module.ts in module repo", { path: abs });
}

function tsFilesUnder(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    if (e.name === "node_modules" || e.name.startsWith(".")) continue;
    const f = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...tsFilesUnder(f));
    else if (e.name.endsWith(".ts") && !e.name.endsWith(".d.ts")) out.push(f);
  }
  return out;
}

export function modulesFromEnv() {
  return (process.env.I3CM_MODULES ?? "").split(":").filter(Boolean);
}

export function buildCatalog(typesDir, opts = {}) {
  typesDir = path.resolve(typesDir);
  const extRoots = [...new Set((opts.modules ?? []).map(moduleRoot))];
  const cfgPath = path.join(typesDir, "tsconfig.json");
  const cfg = ts.readConfigFile(cfgPath, ts.sys.readFile);
  if (cfg.error) throw new CatError("typecat.tsconfig", ts.flattenDiagnosticMessageText(cfg.error.messageText, "\n"));
  const parsed = ts.parseJsonConfigFileContent(cfg.config, ts.sys, typesDir);
  // Stable import aliases for module sources: the type library and the types of the base.
  const paths = { ...(parsed.options.paths ?? {}), "@i3cm/lib": [path.join(typesDir, "lib/index.ts")] };
  if (fs.existsSync(path.join(typesDir, "base/index.ts"))) paths["@i3cm/base"] = [path.join(typesDir, "base/index.ts")];
  // "@i3cm/<module>" for every module of the run that has an index.ts (in i3cm/ or i3cm/types/)
  for (const root of [...extRoots, ...fs.readdirSync(typesDir, { withFileTypes: true }).filter((e) => e.isDirectory()).map((e) => path.join(typesDir, e.name))]) {
    const mt = path.join(root, "module.ts");
    if (!fs.existsSync(mt)) continue;
    const name = /name\s*:\s*["']([\w-]+)["']/.exec(fs.readFileSync(mt, "utf8"))?.[1];
    const index = [path.join(root, "index.ts"), path.join(root, "types/index.ts")].find((f) => fs.existsSync(f));
    if (name && index && !paths[`@i3cm/${name}`]) paths[`@i3cm/${name}`] = [index];
  }
  // browser code (i3cm/ui/) is checked on its own, against the DOM and @i3cm/ui (ui.mjs)
  const files = [...parsed.fileNames, ...extRoots.flatMap((r) => tsFilesUnder(r).filter((f) => !f.startsWith(path.join(r, "ui") + path.sep)))];
  const program = ts.createProgram(files, { ...parsed.options, paths });
  const diags = ts.getPreEmitDiagnostics(program);
  const issues = opts.issues;
  const positions = {};
  if (diags.length && issues) {
    for (const d of diags) {
      const p = d.file ? d.file.getLineAndCharacterOfPosition(d.start) : null;
      issues.push({ severity: d.category === ts.DiagnosticCategory.Error ? "error" : "warning", source: "typescript",
        error_id: `ts.${d.code}`, description: ts.flattenDiagnosticMessageText(d.messageText, "\n"), params: {},
        ...(d.file ? { file: d.file.fileName, line: p.line + 1, column: p.character + 1 } : {}) });
    }
  } else if (diags.length) {
    const msgs = diags.map((d) => {
      const where = d.file ? `${d.file.fileName}:${d.file.getLineAndCharacterOfPosition(d.start).line + 1}` : "";
      return `${where} ${ts.flattenDiagnosticMessageText(d.messageText, "\n")}`;
    });
    throw new CatError("typecat.compile_error", "TypeScript reported errors", { errors: msgs });
  }
  const checker = program.getTypeChecker();

  // module directories: those containing module.ts
  const moduleDirs = [];
  for (const sf of program.getSourceFiles()) {
    if (sf.isDeclarationFile) continue;
    if (path.basename(sf.fileName) === "module.ts") moduleDirs.push(path.dirname(sf.fileName));
  }

  const nsOfClass = (decl) => {
    const d = decoratorsOf(decl).find((x) => x.name === "ns");
    return d && ts.isStringLiteral(d.args[0]) ? d.args[0].text : null;
  };
  const classFullName = (exprOrType) => {
    let sym = checker.getSymbolAtLocation(exprOrType);
    if (!sym) throw new CatError("typecat.unknown_type", "unknown type", { text: exprOrType.getText() });
    if (sym.flags & ts.SymbolFlags.Alias) sym = checker.getAliasedSymbol(sym);
    const decl = sym.declarations?.find(ts.isClassDeclaration);
    if (!decl) throw new CatError("typecat.unknown_type", "not a class", { text: exprOrType.getText() });
    if (decl.name?.text === "AnyObject") return "*";
    const n = nsOfClass(decl);
    if (!n) throw new CatError("typecat.missing_ns", "class without @ns", { class: decl.name?.text });
    return `${n}:${decl.name.text}`;
  };

  const types = [];
  const references = [];
  const textTypes = [];
  const modules = [];
  const moduleOf = new Map(); // type or reference name -> module name
  const derivedOf = new Map(); // type name -> text names its @derivedTexts gives (checked once all types are known)
  const refPos = new Map(); // reference name -> position (for the checks across types)

  // A source file belongs to the nearest enclosing module directory (files may sit in subdirectories,
  // as in a module repo's i3cm/types/ and i3cm/aspects/).
  const ownerOf = (f) => {
    let best = null;
    for (const d of moduleDirs) if ((f === d || f.startsWith(d + path.sep)) && (!best || d.length > best.length)) best = d;
    return best;
  };
  const uiDirs = new Map(); // module name -> ui directory
  const moduleFiles = new Map(); // module name -> its module.ts
  for (const dir of moduleDirs) {
    const files = program.getSourceFiles().filter((sf) => !sf.isDeclarationFile && ownerOf(path.dirname(sf.fileName)) === dir);
    const mod = { name: null, requires: [], rooms: [], profiles: [], i18n: {}, aspects: [], operations: [], hooks: [], schedules: [], carriers: [], filters: [], mandatory: false, developmentOnly: false, pages: [] };
    const ownTypes = [], ownRefs = [];
    for (const sf of files) {
      if (path.basename(sf.fileName) === "module.ts") {
        for (const st of sf.statements) {
          if (!ts.isVariableStatement(st)) continue;
          for (const d of st.declarationList.declarations) {
            const v = d.initializer ? literalJson(d.initializer) : null;
            if (d.name.getText() === "module") { mod.name = v.name; mod.requires = v.requires ?? []; mod.mandatory = mandatoryOf(v); mod.developmentOnly = !!v.developmentOnly; if (v.minKernel != null) mod.minKernel = minKernelOf(v); if (v.kernelFeatures != null) { const f = kernelFeaturesOf(v); if (f.length) mod.kernelFeatures = f; } if (v.version != null) { if (typeof v.version !== "string" || !/^\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?$/.test(v.version)) throw new Error(`module.version must be a version like "1.2.0": ${JSON.stringify(v.version)}`); mod.version = v.version; } }
            if (d.name.getText() === "rooms") mod.rooms = v;
            if (d.name.getText() === "profiles") mod.profiles = v;
            if (d.name.getText() === "operations") mod.operations = v;
            if (d.name.getText() === "hooks") mod.hooks = v;
            if (d.name.getText() === "schedules") mod.schedules = v;
            if (d.name.getText() === "carriers") mod.carriers = v;
            if (d.name.getText() === "filters") mod.filters = v;
            if (d.name.getText() === "park") mod.park = v;
            if (d.name.getText() === "pages") mod.pages = v;
            if (d.name.getText() === "color") mod.color = v;
            if (d.name.getText() === "pane") mod.pane = v;
            if (d.name.getText() === "placements") mod.placements = v;
            if (d.name.getText() === "assurances") mod.assurances = v;
            if (d.name.getText() === "folderTypes") mod.folderTypes = v;
            if (d.name.getText() === "roomKinds") mod.roomKinds = v;
          }
        }
        continue;
      }
      const consts = new Map();
      for (const st of sf.statements)
        if (ts.isVariableStatement(st))
          for (const d of st.declarationList.declarations)
            if (d.initializer && ts.isIdentifier(d.name) && !ts.isCallExpression(d.initializer)) consts.set(d.name.text, d.initializer);
      for (const st of sf.statements) {
        if (ts.isVariableStatement(st)) {
          for (const d of st.declarationList.declarations) {
            const init = d.initializer;
            if (init && ts.isCallExpression(init) && ts.isIdentifier(init.expression) && init.expression.text === "aspect") {
              guarded(issues, d, () => {
                const a = aspectOf(literalJson(init.arguments[0], consts), literalJson(init.arguments[1], consts));
                mod.aspects.push(a);
                positions[`aspect:${a.name}`] = posOf(d);
              });
            }
          }
          continue;
        }
        if (!ts.isClassDeclaration(st) || !st.name) continue;
        guarded(issues, st, () => {
          const ns = nsOfClass(st);
          if (!ns) return;
          const full = `${ns}:${st.name.text}`;
          const t = { name: full, ns, local: st.name.text, abstract: false, extends: null, attributes: [],
            requires: { mode: "any", types: [] }, imprintsOn: [], brings: [], content: null, textTypes: [] };
          const ownTexts = [], noGrep = [], noSearch = [];
          for (const d of decoratorsOf(st)) {
            const typeArgs = () => d.args.map((a) => classFullName(a));
            switch (d.name) {
              case "ns": break;
              case "abstractType": t.abstract = true; break;
              case "requires": t.requires = { mode: "any", types: typeArgs() }; break;
              case "requiresAll": t.requires = { mode: "all", types: typeArgs() }; break;
              case "imprintsOn": t.imprintsOn = typeArgs(); break;
              case "brings": t.brings = typeArgs(); break;
              case "hasContent": t.content = { mediaType: d.args[0] ? d.args[0].text : null }; break;
              case "texts":
                for (const a of d.args) {
                  const parts = a.text.split(":");
                  if (parts.length > 2)
                    throw new CatError("typecat.bad_text", "a text type is \"name:mediaType\"", { class: full, text: a.text });
                  const [name, media] = parts;
                  const tt = { name: `${ns}:${name}`, mediaType: media ?? "text/plain", owner: full, grep: true, derived: false };
                  t.textTypes.push(tt.name); textTypes.push(tt); ownTexts.push(tt);
                }
                break;
              case "noGrep": noGrep.push(...d.args.map((a) => a.text)); break;
              case "noSearch": noSearch.push(...d.args.map((a) => a.text)); break;
              case "derivedTexts": derivedOf.set(full, [...(derivedOf.get(full) ?? []), ...d.args.map((a) => a.text)]); break;
              case "defaultView": t.defaultView = defaultViewOf(full, d.args, consts); break;
              case "iconWeight": {
                const txt = d.args.length === 1 ? d.args[0].getText() : "";
                const n = /^-?\d+$/.test(txt) ? Number(txt) : NaN;
                if (!Number.isInteger(n) || n < 0 || n > 1000)
                  throw new CatError("defaultView.icon_weight", "@iconWeight takes a whole number from 0 to 1000", { class: full, weight: d.args[0]?.getText() ?? null });
                t.iconWeight = n;
                break;
              }
              case "autoFreeze": t.autoFreeze = true; break;
              case "noFreeze": t.noFreeze = true; break;
              case "noClone": t.noClone = true; break;
              case "keepOnClone": t.keepOnClone = true; break;
              case "notClonable": t.notClonable = true; break;
              case "retries": {
                // a processing type: the kernel counts failed attempts and attaches its failure type
                const txt = d.args.length === 1 ? d.args[0].getText() : d.args.length === 0 ? "3" : "";
                const n = /^\d+$/.test(txt) ? Number(txt) : NaN;
                if (!Number.isInteger(n) || n < 1 || n > 20)
                  throw new CatError("failure.bad_retries", "@retries takes a whole number of attempts from 1 to 20", { class: full, retries: d.args[0]?.getText() ?? null });
                t.retries = n;
                break;
              }
              case "failureContext": {
                const a = d.args[0];
                if (d.args.length !== 1 || !ts.isStringLiteral(a) || !/^[A-Za-z][A-Za-z0-9_-]{0,63}$/.test(a.text))
                  throw new CatError("failure.bad_context", "@failureContext takes one name (letters, digits, _ and -, at most 64)", { class: full });
                t.failureContext = `${ns}:${a.text}`;
                break;
              }
              case "movesWithHost": t.movesWithHost = true; break;
              case "uniqueIn": {
                // on the class: an attribute (own or inherited) unique per room among the objects
                // that carry this type, not among all objects of the type that declares it
                const [scope, attr] = d.args.map((a) => a.text);
                if (scope !== "room" || !attr || d.args.length !== 2 || !d.args.every((a) => ts.isStringLiteral(a)))
                  throw new CatError("typecat.bad_unique_in", "@uniqueIn on a class takes the scope \"room\" and an attribute name", { class: full });
                (t.uniqueInRoom ??= []).push(attr);
                break;
              }
              case "identifying":
                // on the class: attributes of its @uniqueIn("room", attr) that stay taken while
                // an object holding the value is deleted (checked after all decorators)
                if (!d.args.length || !d.args.every((a) => ts.isStringLiteral(a)))
                  throw new CatError("typecat.bad_identifying", "@identifying on a class takes the names of attributes of its @uniqueIn", { class: full });
                (t.identifying ??= []).push(...d.args.map((a) => a.text));
                break;
              default: throw new CatError("typecat.unknown_decorator", "unknown class decorator", { class: full, decorator: d.name });
            }
          }
          for (const a of t.identifying ?? [])
            if (!(t.uniqueInRoom ?? []).includes(a))
              throw new CatError("typecat.bad_identifying", "@identifying on a class names an attribute of its @uniqueIn(\"room\", attr)", { class: full, attribute: a });
          for (const n of noGrep) {
            const tt = ownTexts.find((x) => x.name === `${ns}:${n}`);
            if (!tt) throw new CatError("typecat.unknown_text", "@noGrep names a text type the class does not declare", { class: full, text: n });
            tt.grep = false;
          }
          for (const n of noSearch) {
            const tt = ownTexts.find((x) => x.name === `${ns}:${n}`);
            if (!tt) throw new CatError("typecat.unknown_text", "@noSearch names a text type the class does not declare", { class: full, text: n });
            tt.search = false;
          }
          const ext = st.heritageClauses?.find((h) => h.token === ts.SyntaxKind.ExtendsKeyword);
          if (ext) t.extends = classFullName(ext.types[0].expression);

          for (const m of st.members) {
            if (!ts.isPropertyDeclaration(m) || !m.type) continue;
            guarded(issues, m, () => {
            const name = m.name.getText();
            const optional = !!m.questionToken;
            const decos = decoratorsOf(m);
            const has = (n) => decos.some((d) => d.name === n);
            let tn = m.type, list = false;
            if (ts.isArrayTypeNode(tn)) { list = true; tn = tn.elementType; }
            if (ts.isTypeReferenceNode(tn) && tn.typeName.getText() === "Ref") {
              const [target, end, back] = tn.typeArguments ?? [];
              if (!target || !end) throw new CatError("typecat.ref_args", "Ref<T, End> needs two arguments", { type: full, attribute: name });
              for (const d of decos) {
                if (!["partOf", "inheritsRights", "mutual", "ordered", "rightsRelevant", "min", "noClone", "weak", "seat"].includes(d.name))
                  throw new CatError("typecat.unknown_decorator", "decorator not allowed on reference", { type: full, attribute: name, decorator: d.name });
              }
              // a part is cloned with its whole or not at all: its link to the whole always comes along
              // an object is a part of at most one whole: a part reference names one whole
              if (list && has("partOf"))
                throw new CatError("reference.part_of_list", "@partOf on a list of references: an object is a part of one whole", { type: full, attribute: name });
              if (has("noClone") && has("partOf"))
                throw new CatError("noClone.part_of", "@noClone on a @partOf reference: a cloned part always hangs at the clone of its whole", { type: full, attribute: name });
              if (has("rightsRelevant") && issues) {
                // no longer needed: a reference is rights-relevant when a profile's rights path runs over it
                issues.push({ severity: "warning", source: "typecat", error_id: "ref.rights_relevant_ignored",
                  description: "@rightsRelevant is ignored: rights paths may run over any reference", params: { type: full, attribute: name }, ...(posOf(m) ?? {}) });
              }
              if (has("mutual") && has("partOf") && issues) {
                // a part and its whole are data of each other anyway
                issues.push({ severity: "warning", source: "typecat", error_id: "reference.mutual_implied",
                  description: "@mutual is implied by @partOf: both ends of a part reference are data", params: { type: full, attribute: name }, ...(posOf(m) ?? {}) });
              }
              if (has("inheritsRights") && !has("partOf"))
                throw new CatError("typecat.inherits_without_part", "@inheritsRights needs @partOf: only a part takes the rights of its whole", { type: full, attribute: name });
              // a part of any object takes no rights: there is no type of a whole to take them from
              const anyWhole = classFullName(target.typeName ?? target) === "*";
              if (has("partOf") && !anyWhole && issues) {
                if (has("inheritsRights"))
                  issues.push({ severity: "info", source: "typecat", error_id: "inheritsRights.redundant",
                    description: "@inheritsRights is redundant: a part always takes the rights on its whole", params: { type: full, attribute: name }, ...(posOf(m) ?? {}) });
                else
                  // rights on the whole reach the part from kernel 0.12 on, deleting and freezing included
                  issues.push({ severity: "warning", source: "typecat", error_id: "partOf.rights_widened",
                    description: "whoever has a right on the whole now has it on the part as well (read, write, delete, freeze, derive, history)", params: { type: full, attribute: name }, ...(posOf(m) ?? {}) });
              }
              refPos.set(`${full}.${name}`, posOf(m));
              const minDeco = decos.find((d) => d.name === "min");
              const targetCard = back ? cardOf(literalStrings(back)[0]) : { min: 0, max: null };
              const holderMin = list ? (minDeco ? Number(minDeco.args[0].text) : 0) : (optional ? 0 : 1);
              // a weak link ends when its target is deleted (with @mutual, either object): never
              // a part's link to its whole, never at an end that needs a link
              if (has("weak") && has("partOf"))
                throw new CatError("weak.part_of", "@weak on a @partOf reference: a part goes with its whole", { type: full, attribute: name });
              if (has("weak") && (holderMin >= 1 || (has("mutual") && targetCard.min >= 1)))
                throw new CatError("weak.required", "@weak on a reference whose end needs a link: a weak link ends when its target is deleted", { type: full, attribute: name });
              // `@seat(kind, seat | [seats])`: the kernel writes the links from the holders of seats
              const seatDeco = decos.find((d) => d.name === "seat");
              let seatSrc;
              if (seatDeco) {
                const [k, st] = seatDeco.args;
                const seats = st && ts.isArrayLiteralExpression(st) ? st.elements : st ? [st] : [];
                if (!k || !ts.isStringLiteral(k) || !seats.length || !seats.every((x) => ts.isStringLiteral(x)))
                  throw new CatError("seat.bad_derived", "@seat(kind, seat) or @seat(kind, [seats]) with string literals", { type: full, attribute: name });
                seatSrc = { kind: k.text.includes(":") ? k.text : `${ns}:${k.text}`, seats: seats.map((x) => x.text) };
              }
              return ownRefs.push({
                ...(seatSrc ? { seat: seatSrc } : {}),
                name: `${full}.${name}`,
                holder: { type: full, end: name, min: holderMin, max: list ? null : 1 },
                target: { type: classFullName(target.typeName ?? target), end: literalStrings(end)[0], ...targetCard },
                partOf: has("partOf"), ...(has("noClone") ? { noClone: true } : {}), ...(has("weak") ? { weak: true } : {}), ...((has("partOf") && !anyWhole) || has("inheritsRights") ? { inheritRights: true } : {}), ...(has("partOf") && !anyWhole && !has("inheritsRights") ? { rightsWidened: true } : {}), ...(has("mutual") && !has("partOf") ? { mutual: true } : {}), ordered: has("ordered"),
              });
            }
            const vt = valueType(tn, full, name);
            for (const d of decos) {
              if (!["indexed", "unique", "uniqueIn", "identifying", "searchable", "noClone"].includes(d.name))
                throw new CatError("typecat.unknown_decorator", "decorator not allowed on attribute", { type: full, attribute: name, decorator: d.name });
            }
            // left empty in a clone: a required one makes the clone fail unless a hook or a later update sets it
            if (has("noClone") && !optional && issues)
              issues.push({ severity: "warning", source: "typecat", error_id: "noClone.required",
                description: "@noClone on a required attribute: a clone fails with value.required unless a hook or a later update in the same order sets it", params: { type: full, attribute: name }, ...(posOf(m) ?? {}) });
            if (name.startsWith("_")) throw new CatError("typecat.reserved_name", "names starting with _ are reserved", { type: full, attribute: name });
            const uIn = decos.find((d) => d.name === "uniqueIn");
            const scope = uIn && uIn.args[0] && ts.isStringLiteral(uIn.args[0]) ? uIn.args[0].text : undefined;
            if (uIn && scope !== "room")
              throw new CatError("typecat.bad_unique_in", "@uniqueIn takes the scope \"room\"", { type: full, attribute: name });
            if (uIn && list)
              throw new CatError("typecat.bad_unique_in", "@uniqueIn applies to single values", { type: full, attribute: name });
            if (has("identifying") && (list || !(has("unique") || uIn) || ["text", "money", "struct"].includes(vt.kind)))
              throw new CatError("typecat.bad_identifying", "@identifying needs @unique or @uniqueIn(\"room\") on a single value that is not structured (no text, money or struct)", { type: full, attribute: name });
            const sDeco = decos.find((d) => d.name === "searchable");
            let weight;
            if (sDeco) {
              weight = sDeco.args[0] && ts.isStringLiteral(sDeco.args[0]) ? sDeco.args[0].text : sDeco.args.length ? null : "B";
              if (!["A", "B", "C", "D"].includes(weight))
                throw new CatError("typecat.bad_searchable", "@searchable takes a weight \"A\", \"B\", \"C\" or \"D\"", { type: full, attribute: name });
              if (!["string", "text", "enum", "date", "formatted"].includes(vt.kind))
                throw new CatError("typecat.bad_searchable", "only string, text, enum, date and formatted attributes can be searchable", { type: full, attribute: name, kind: vt.kind });
            }
            t.attributes.push({ name, vt, required: !optional, list, indexed: has("indexed") || has("unique") || !!uIn, unique: has("unique"), ...(scope ? { uniqueIn: scope } : {}), ...(has("identifying") ? { identifying: true } : {}), ...(weight ? { searchable: weight } : {}), ...(has("noClone") ? { noClone: true } : {}) });
            });
          }
          ownTypes.push(t);
          positions[`type:${full}`] = posOf(st);
        });
      }
    }
    // the failure type of each processing type (`@retries`): generated, never declared
    guarded(issues, null, () => {
      for (const t of ownTypes) {
        if (t.extends === "base:Failure")
          throw new CatError("failure.declared", "failure types are generated from @retries, a class does not extend base:Failure", { class: t.name });
        if (t.failureContext && t.retries === undefined)
          throw new CatError("failure.context_without_retries", "@failureContext needs @retries on the same class", { class: t.name });
      }
      for (const t of [...ownTypes]) {
        if (t.retries === undefined) continue;
        if (t.abstract) throw new CatError("failure.abstract", "@retries on an abstract class: name the processing type itself", { class: t.name });
        const local = `${t.local}Failure`, fname = `${t.ns}:${local}`;
        if (ownTypes.some((x) => x.name === fname))
          throw new CatError("failure.name_taken", "the failure type of a processing type is named after it with the suffix Failure; another class has that name", { class: t.name, failureType: fname });
        t.failureType = fname;
        t.failureContext ??= t.name;
        ownTypes.push({ name: fname, ns: t.ns, local, abstract: false, extends: "base:Failure", attributes: failureAttributes(),
          requires: { mode: "any", types: [t.name] }, imprintsOn: [], brings: [], content: null, textTypes: [], failureOf: t.name });
        positions[`type:${fname}`] = positions[`type:${t.name}`];
      }
    }, path.join(dir, "module.ts"));
    if (!mod.name) { guarded(issues, null, () => { throw new CatError("typecat.module_name", "module.ts without module.name", { dir }); }, path.join(dir, "module.ts")); continue; }
    for (const t of ownTypes) moduleOf.set(t.name, mod.name);
    for (const r of ownRefs) moduleOf.set(r.name, mod.name);
    types.push(...ownTypes);
    references.push(...ownRefs);
    const i18nDir = path.join(dir, "i18n");
    if (fs.existsSync(i18nDir)) {
      for (const f of fs.readdirSync(i18nDir).filter((f) => f.endsWith(".ftl")).sort())
        mod.i18n[path.basename(f, ".ftl")] = fs.readFileSync(path.join(i18nDir, f), "utf8");
    }
    moduleFiles.set(mod.name, path.join(dir, "module.ts"));
    if (fs.existsSync(path.join(dir, "ui"))) uiDirs.set(mod.name, path.join(dir, "ui"));
    // icons (ui/icons/*.svg), checked here and carried in the catalog
    {
      const r = readIcons(uiDirs.get(mod.name) ?? null);
      if (issues) issues.push(...r.issues);
      else { const e = r.issues.find((x) => x.severity === "error"); if (e) throw new CatError(e.error_id, e.description, { ...e.params, file: e.file, line: e.line }); }
      if (Object.keys(r.icons).length) mod.icons = r.icons;
    }
    { const e = fs.existsSync(path.join(dir, "ui")) ? uiEntry(mod.name, path.join(dir, "ui")) : null; if (e) mod.ui = e; else delete mod.ui; }
    mod.profiles = mod.profiles.map((r) => ({ ...r, name: `${mod.name}:${r.name}`, includes: r.includes ?? [], guardian: !!r.guardian }));
    // who a profile is meant for (`person` when not given), for the generic user administration
    for (const r of mod.profiles)
      if (r.assign !== undefined && !PROFILE_ASSIGN.includes(r.assign))
        guarded(issues, null, () => { throw new CatError("profile.bad_assign", "assign is one of " + PROFILE_ASSIGN.join(", "), { module: mod.name, profile: r.name, assign: r.assign }); }, path.join(dir, "module.ts"));
    // the module's start number in the color scheme: an integer from 0
    if (mod.color !== undefined)
      guarded(issues, null, () => {
        const c = mod.color;
        if (c === null || typeof c !== "object" || Array.isArray(c) || Object.keys(c).some((k) => k !== "start") || !Number.isInteger(c.start) || c.start < 0)
          throw new CatError("color.bad_start", "color is { start: n } with an integer n from 0", { module: mod.name });
        mod.color = { start: c.start };
      }, path.join(dir, "module.ts"));
    // guardian profiles come only from the module base (the server refuses others as well)
    for (const r of mod.profiles)
      if (r.guardian && mod.name !== "base")
        throw new CatError("profile.guardian_not_allowed", "only the module base brings guardian profiles", { module: mod.name, profile: r.name });
    mod.aspects = mod.aspects.map((a) => ({ ...a, name: `${mod.name}:${a.name}` }));
    const q = (n) => (n.includes(":") ? n : `${mod.name}:${n}`);
    mod.carriers = mod.carriers.map((c) => ({ name: q(c.name), profiles: (c.profiles ?? []).map(q), ...(c.forTenantGenerators === true ? { forTenantGenerators: true } : {}) }));
    // named filters: `{ name: { type, where } }` (or a list with `name`), qualified with the module
    const flist = Array.isArray(mod.filters) ? mod.filters : Object.entries(mod.filters ?? {}).map(([name, f]) => ({ name, ...f }));
    mod.filters = flist.map((f) => {
      // `openWork: true`: objects the filter finds are work in progress (no protect of their
      // room, no freeze); a boolean, written only when true
      if (f.openWork !== undefined && typeof f.openWork !== "boolean")
        throw new CatError("filter.bad_open_work", "openWork is true or false", { module: mod.name, filter: q(f.name) });
      return { name: q(f.name), type: f.type, where: f.where, ...(f.first !== undefined ? { first: firstOf(mod.name, q(f.name), f.first) } : {}), ...(f.openWork === true ? { openWork: true } : {}) };
    });
    for (const f of mod.filters)
      if (f.name.split(":")[0] !== mod.name)
        throw new CatError("typecat.foreign_filter_name", "a named filter belongs to the namespace of its module", { module: mod.name, filter: f.name });
    for (const c of mod.carriers)
      if (c.name.split(":")[0] !== mod.name)
        throw new CatError("typecat.foreign_carrier_name", "a carrier belongs to the namespace of its module", { module: mod.name, carrier: c.name });
    guarded(issues, null, () => {
      const opNames = new Set(mod.operations.map((o) => o.name));
      mod.operations = mod.operations.map((o) => {
        const imp = (o.impersonates ?? []).map(q);
        for (const c of imp)
          if (!mod.carriers.some((x) => x.name === c))
            throw new CatError("typecat.foreign_carrier", "an operation may only impersonate carriers of its own module", { module: mod.name, operation: o.name, carrier: c });
        if (o.hookOnly === true && o.dataSource === true)
          throw new CatError("typecat.hook_only_data_source", "an operation for hooks only is no data source", { module: mod.name, operation: o.name });
        if (o.secretResult === true && (o.dataSource === true || o.hookOnly === true))
          throw new CatError("typecat.secret_result", "an operation marked secretResult answers a request: it is no data source and not for hooks only", { module: mod.name, operation: o.name });
        if ((o.directOnly === true || o.humanOnly === true) && o.hookOnly === true)
          throw new CatError("typecat.direct_only_hook", "an operation only a request starts is not for hooks only", { module: mod.name, operation: o.name });
        if (o.kernelOnly === true && (o.hookOnly === true || o.dataSource === true || o.directOnly === true || o.humanOnly === true))
          throw new CatError("operation.kernel_only", "an operation only the kernel starts is not for hooks only, no data source and not only for requests", { module: mod.name, operation: o.name });
        const out = { name: o.name, impersonates: imp };
        if (o.dataSource === true) out.dataSource = true;
        if (o.hookOnly === true) out.hookOnly = true;
        if (o.directOnly === true) out.directOnly = true;
        if (o.humanOnly === true) out.humanOnly = true;
        if (o.secretResult === true) out.secretResult = true;
        if (o.kernelOnly === true) out.kernelOnly = true;
        return out;
      });
      mod.hooks = mod.hooks.map((h) => ({ ...h, phase: h.phase ?? "after" }));
      for (const h of mod.hooks) {
        if (!opNames.has(h.op)) throw new CatError("typecat.unknown_operation", "hook names an operation the module does not declare", { module: mod.name, op: h.op });
        // transaction hooks: once at the end of a transaction, per type, with the list of the
        // changed objects; `on` is one kind of change, a list of them or none (all kinds)
        if (h.phase === "transaction") {
          const kinds = h.on === undefined ? [] : Array.isArray(h.on) ? h.on : [h.on];
          if (!h.type || h.filter || h.end || h.textType || !kinds.every((k) => TRANSACTION_KINDS.includes(k)))
            throw new CatError("typecat.bad_hook",
              `a transaction hook names a type (no filter, end or textType) and on: one or a list of ${TRANSACTION_KINDS.join("|")}, or none for all`,
              { module: mod.name, op: h.op });
          if (mod.carriers.length === 0)
            throw new CatError("typecat.transaction_hook_carrier", "a transaction hook reads as a carrier of its module: the module needs a carrier", { module: mod.name, op: h.op });
          continue;
        }
        const onType = ["create", "update", "delete", "content", "text"].includes(h.on) && h.type && !h.filter && !h.end;
        const onLink = ["link", "unlink"].includes(h.on) && h.type && h.end && !h.filter;
        const onFilter = ["enter", "leave"].includes(h.on) && h.filter && !h.type && h.phase === "after";
        const onLife = ["activate", "upgrade"].includes(h.on) && !h.type && !h.filter && !h.end && !h.textType && h.phase === "after" && mod.carriers.length > 0;
        const onFreeze = h.on === "freeze" && h.type && !h.filter && !h.end && !h.textType && ["before", "commit"].includes(h.phase);
        const onHide = ["hide", "unhide", "attach", "detach"].includes(h.on) && h.type && !h.filter && !h.end && !h.textType;
        // a change of seating at rooms of a kind: `kind` alone, phase after
        if (h.on === "seat" || h.kind !== undefined) {
          if (h.on !== "seat" || typeof h.kind !== "string" || h.type || h.filter || h.end || h.textType || h.phase !== "after")
            throw new CatError("typecat.bad_hook", "a hook on seat names a room kind (kind: \"<ns>:<kind>\") alone, in phase after", { module: mod.name, op: h.op });
          h.kind = q(h.kind);
          continue;
        }
        if (!(onType || onLink || onFilter || onLife || onFreeze || onHide) || !["before", "after", "commit"].includes(h.phase) || (h.textType && h.on !== "text"))
          throw new CatError("typecat.bad_hook",
            "a hook needs type with on: create|update|delete|content|text (textType only with text) or on: link|unlink with end, in phase before|after|commit, or type with on: freeze in phase before|commit, or type with on: hide|unhide|attach|detach, or filter with on: enter|leave in phase after, or on: activate|upgrade alone (phase after, the module needs a carrier), or type in phase transaction",
            { module: mod.name, op: h.op });
      }
      // lifecycle hooks run when the version changes: the kernel orders versions by semantic
      // versioning, so a module with such hooks needs a version it can order
      if (mod.hooks.some((h) => h.on === "activate" || h.on === "upgrade") && !(typeof mod.version === "string" && /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/.test(mod.version)))
        throw new CatError("typecat.lifecycle_version", "a module with activate or upgrade hooks needs module.version as MAJOR.MINOR.PATCH (semantic versioning)", { module: mod.name, version: mod.version ?? null });
      for (const a of mod.aspects)
        for (const n of Object.values(a.nodes ?? {}))
          for (const f of n.functions ?? [])
            if (f.op && !mod.operations.some((o) => `${mod.name}:${o.name}` === f.op && !o.hookOnly))
              throw new CatError("aspect.foreign_function", "a function runs an operation of the aspect's own module that callers may start", { aspect: a.name, function: f.name, op: f.op });
      for (const o of mod.operations.filter((o) => o.hookOnly))
        if (!mod.hooks.some((h) => h.op === o.name))
          throw new CatError("typecat.hook_only_unused", "an operation for hooks only needs a hook that runs it", { module: mod.name, operation: o.name });
      // an operation only a request starts: no hook and no schedule runs it
      const direct = (name) => mod.operations.some((o) => o.name === name && (o.directOnly || o.humanOnly));
      for (const h of mod.hooks)
        if (direct(h.op))
          throw new CatError("typecat.direct_only_hook", "a hook cannot run an operation only a request starts", { module: mod.name, op: h.op });
      for (const sc of mod.schedules)
        if (direct(sc.op))
          throw new CatError("typecat.direct_only_schedule", "a schedule cannot run an operation only a request starts", { module: mod.name, op: sc.op });
      // a pane provider: { type, show, keys }, a type of the module and two operations only a request starts
      if (mod.pane !== undefined) {
        const p = mod.pane;
        if (p === null || typeof p !== "object" || Array.isArray(p) || Object.keys(p).some((k) => !["type", "show", "keys"].includes(k)) || typeof p.type !== "string" || typeof p.show !== "string" || typeof p.keys !== "string")
          throw new CatError("pane.bad_type", "pane is { type: \"<ns>:<Type>\", show: \"<operation>\", keys: \"<operation>\" }", { module: mod.name });
        const type = q(p.type);
        if (type.split(":")[0] !== mod.name || !ownTypes.some((t) => t.name === type))
          throw new CatError("pane.bad_type", "a pane provider names a type of its own module", { module: mod.name, type });
        for (const op of [p.show, p.keys]) {
          if (!opNames.has(op)) throw new CatError("pane.unknown_operation", "show and keys of a pane provider name operations of its module", { module: mod.name, op });
          if (!direct(op)) throw new CatError("pane.not_direct", "the operations behind a pane are directOnly (or humanOnly)", { module: mod.name, op });
          if (mod.operations.some((o) => o.name === op && o.secretResult === true))
            throw new CatError("typecat.secret_result", "the operations behind a pane are not marked secretResult: what a pane answers is shown, not handed over once", { module: mod.name, op });
        }
        mod.pane = { type, show: p.show, keys: p.keys };
      }
      for (const sc of mod.schedules) {
        if (!opNames.has(sc.op)) throw new CatError("typecat.unknown_operation", "schedule names an operation the module does not declare", { module: mod.name, op: sc.op });
        if (mod.operations.some((o) => o.name === sc.op && o.hookOnly))
          throw new CatError("typecat.hook_only_schedule", "a schedule cannot run an operation for hooks only", { module: mod.name, op: sc.op });
        if (!/^FREQ=/.test(sc.rrule)) throw new CatError("typecat.bad_rrule", "schedule needs an RRULE starting with FREQ=", { module: mod.name, op: sc.op });
      }
      mod.pages = checkPages(mod, uiDirs.get(mod.name) ?? null, q);
      if (mod.folderTypes !== undefined) mod.folderTypes = folderTypesOf(mod, opNames, q);
      if (mod.roomKinds !== undefined) mod.roomKinds = roomKindsOf(mod, opNames, q);
      for (const o of mod.operations.filter((o) => o.kernelOnly))
        if (mod.hooks.some((h) => h.op === o.name) || mod.schedules.some((sc) => sc.op === o.name))
          throw new CatError("operation.kernel_only", "an operation only the kernel starts is run by no hook or schedule", { module: mod.name, operation: o.name });
    }, path.join(dir, "module.ts"));
    if (!mod.folderTypes?.length) delete mod.folderTypes;
    if (!mod.roomKinds?.length) delete mod.roomKinds;
    if (!mod.pages?.length) delete mod.pages;
    if (!mod.placements?.length) delete mod.placements;
    if (!mod.assurances?.length) delete mod.assurances;
    modules.push(mod);
  }
  const known = new Map();
  for (const m of modules) {
    guarded(issues, null, () => {
      if (known.has(m.name)) throw new CatError("typecat.duplicate_module", "module name given twice", { module: m.name });
      known.set(m.name, m);
    });
  }
  for (const m of modules)
    for (const r of m.requires)
      guarded(issues, null, () => {
        if (!known.has(r))
          throw new CatError("typecat.unknown_module", "module requires a module that is not part of the build", { module: m.name, requires: r });
      });
  // declared rooms are paths whose parent the module declares too (`park` exists for every module)
  for (const m of modules)
    for (const r of m.rooms ?? [])
      guarded(issues, null, () => {
        const up = r.includes("/") ? r.slice(0, r.lastIndexOf("/")) : null;
        if (typeof r !== "string" || r === "" || r === "root" || r.split("/").some((s) => s === "") || (up !== null && up !== "park" && !m.rooms.includes(up)))
          throw new CatError("rooms.bad_path", "a room path whose parent the module does not declare", { module: m.name, room: r });
      });
  // the park room keeps types of the module itself or of a module it requires
  {
    const typeNames = new Set(types.map((t) => t.name));
    for (const m of modules) {
      if (m.park == null) continue;
      guarded(issues, null, () => {
        if (typeof m.park !== "object" || !Array.isArray(m.park.types) || m.park.types.some((t) => typeof t !== "string"))
          throw new CatError("park.bad_type", "park.types is a list of type names", { module: m.name });
        for (const t of m.park.types) {
          const owner = t.split(":")[0];
          if (!typeNames.has(t) || (owner !== m.name && !m.requires.includes(owner)))
            throw new CatError("park.bad_type", "park.types names a type of the module itself or of a module in `requires`", { module: m.name, type: t });
        }
        m.park = { types: m.park.types };
      });
    }
  }
  // a filter with `first` changes membership when other objects change: no enter/leave hooks
  {
    const firsts = new Set(modules.flatMap((m) => m.filters).filter((f) => f.first).map((f) => f.name));
    for (const m of modules)
      for (const h of m.hooks ?? [])
        guarded(issues, null, () => {
          if (!h.filter) return;
          const n = h.filter.replace(/^@/, "");
          const name = n.includes(":") ? n : `${m.name}:${n}`;
          if (firsts.has(name))
            throw new CatError("filter.not_bindable", "a hook may not bind a filter with first: an object moves into it when another one leaves",
              { module: m.name, filter: name, uses: "first" },
              "bind the hook to a named filter for the condition without first");
        });
  }
  // a filter of open work is evaluated by the kernel without a caller: no %me in it or in the
  // named filters it uses (the kernel refuses the same when it loads the catalog)
  {
    const all = new Map(modules.flatMap((m) => m.filters).map((f) => [f.name, f]));
    const usesMe = (ns, src, depth) => {
      const text = String(src ?? "").replace(/'(?:[^'\\]|\\.)*'/g, "''");
      if (/%me\b/.test(text)) return true;
      if (depth >= 8) return false;
      for (const m of text.matchAll(/@([A-Za-z_][\w-]*(?::[A-Za-z_][\w-]*)?)/g)) {
        const name = m[1].includes(":") ? m[1] : `${ns}:${m[1]}`;
        const f = all.get(name);
        if (f && usesMe(name.split(":")[0], f.where, depth + 1)) return true;
      }
      return false;
    };
    for (const m of modules)
      for (const f of m.filters.filter((x) => x.openWork))
        guarded(issues, null, () => {
          if (usesMe(m.name, f.where, 0))
            throw new CatError("filter.open_work_me", "a filter of open work is evaluated without a caller: it cannot use %me",
              { module: m.name, filter: f.name }, "write the condition without %me; who works on the object does not decide whether the work is open");
        });
  }
  // a module declares at most one subtype of base:PersonSettings and one of base:ModuleConfig
  {
    const byName = new Map(types.map((t) => [t.name, t]));
    const below = (t, base) => { for (let c = byName.get(t.extends), d = 0; c && d < 64; c = byName.get(c.extends), d++) if (c.name === base) return true; return false; };
    for (const m of modules)
      for (const [base, id, what] of [["base:PersonSettings", "settings.multiple", "settings"], ["base:ModuleConfig", "config.multiple", "configuration"]])
        guarded(issues, null, () => {
          const own = types.filter((t) => moduleOf.get(t.name) === m.name && below(t, base)).map((t) => t.name);
          if (own.length > 1) throw new CatError(id, `a module declares at most one subtype of ${base} (its ${what})`, { module: m.name, types: own.join(", ") });
        });
    // settings lie only in a person's own room: no other type brings them along, and they imprint on
    // no other type (activating a module would put them on ordinary objects)
    const settings = (n) => n === "base:PersonSettings" || below(byName.get(n) ?? {}, "base:PersonSettings");
    for (const t of types)
      guarded(issues, null, () => {
        const other = settings(t.name) ? (t.imprintsOn ?? []).find((x) => !settings(x)) : (t.brings ?? []).find(settings);
        if (other)
          throw new CatError("type.settings_implied", "settings of a person are neither brought by nor imprinted on another type", { type: t.name, other },
            "drop the @brings or @imprintsOn that joins settings of a person to another type");
      });
  }
  // guardian profiles stay out of reach of other modules: no profile including one (directly or
  // through other includes), no carrier holding one, no module named base beside the kernel's
  {
    const profiles = new Map();
    for (const m of modules) for (const p of m.profiles) profiles.set(p.name, p);
    const reaches = (n, seen = new Set()) => {
      if (seen.has(n)) return false;
      seen.add(n);
      const p = profiles.get(n);
      return !!p && (p.guardian || p.includes.some((i) => reaches(i, seen)));
    };
    if (modules.filter((m) => m.name === "base").length > 1)
      throw new CatError("module.bad_part", "the module base comes only with the kernel", { module: "base" });
    for (const m of modules) {
      if (m.name === "base") continue;
      for (const p of m.profiles)
        for (const i of p.includes) {
          if (i === "base:self")
            throw new CatError("profile.reserved", "a module's profile may not include the person's own profile", { module: m.name, profile: p.name, includes: i });
          if (reaches(i))
            throw new CatError("profile.guardian_not_allowed", "a module's profile may not include a guardian profile (only the module base brings them)", { module: m.name, profile: p.name, includes: i });
        }
      for (const c of m.carriers)
        for (const p of c.profiles) {
          if (p === "base:self")
            throw new CatError("profile.reserved", "a module's carrier may not hold the person's own profile", { module: m.name, carrier: c.name, profile: p });
          if (reaches(p))
            throw new CatError("profile.guardian_not_allowed", "a module's carrier may not hold a guardian profile (only the module base brings them)", { module: m.name, carrier: c.name, profile: p });
        }
    }
  }
  // profiles and types a page requires exist somewhere in the build, in the page's module, in
  // base or in a module it requires (a module left out takes the pages naming it along)
  {
    const profiles = new Set(modules.flatMap((m) => m.profiles.map((p) => p.name)));
    const typeNames = new Set(types.map((t) => t.name));
    for (const m of modules)
      for (const p of m.pages ?? [])
        guarded(issues, null, () => {
          const r = p.requires ?? {};
          const reachable = (name) => { const owner = name.split(":")[0]; return owner === m.name || owner === "base" || (m.requires ?? []).includes(owner); };
          for (const x of r.profiles ?? []) {
            if (!profiles.has(x)) throw new CatError("page.requires_unknown", "a page requires a profile no module of the build defines", { module: m.name, page: p.name, profile: x });
            if (!reachable(x)) throw new CatError("page.not_required", "a page requires a profile of a module its module does not require", { module: m.name, page: p.name, profile: x });
          }
          if (r.may && r.may.type !== "*") {
            if (!typeNames.has(r.may.type))
              throw new CatError("page.requires_unknown", "a page requires a right on a type no module of the build defines", { module: m.name, page: p.name, type: r.may.type });
            if (!reachable(r.may.type))
              throw new CatError("page.not_required", "a page requires a right on a type of a module its module does not require", { module: m.name, page: p.name, type: r.may.type });
          }
        });
  }
  // the type of a pane provider has exactly one reference to base:AgentAccount or a subtype: it
  // says which agent an object stands for
  {
    const byName = new Map(types.map((t) => [t.name, t]));
    const isA = (t, of) => { for (let c = byName.get(t), d = 0; c && d < 64; c = byName.get(c.extends), d++) if (c.name === of) return true; return false; };
    for (const m of modules)
      if (m.pane)
        guarded(issues, null, () => {
          const refs = references.filter((r) => isA(m.pane.type, r.holder.type) && isA(r.target.type, "base:AgentAccount"));
          if (refs.length !== 1)
            throw new CatError("pane.agent_ref", "the type of a pane provider has exactly one reference to base:AgentAccount or a subtype", { module: m.name, type: m.pane.type, references: refs.map((r) => r.name).join(", ") });
        });
  }
  // a folder type is a subtype of base:Folder its module defines; accepted types exist
  {
    const byName = new Map(types.map((t) => [t.name, t]));
    const isA = (t, of) => { for (let c = byName.get(t), d = 0; c && d < 64; c = byName.get(c.extends), d++) if (c.name === of) return true; return false; };
    for (const m of modules)
      for (const f of m.folderTypes ?? [])
        guarded(issues, null, () => {
          if (f.type.split(":")[0] !== m.name || f.type === "base:Folder" || !isA(f.type, "base:Folder"))
            throw new CatError("folderTypes.bad_definition", "a folder type is a subtype of base:Folder its module defines", { module: m.name, type: f.type });
          for (const a of f.accepts ?? [])
            if (a !== "*" && !byName.has(a))
              throw new CatError("folderTypes.bad_definition", "accepts names types of the build", { module: m.name, type: f.type, accepts: a });
        }, moduleFiles.get(m.name));
  }
  // room kinds: seat profiles are the module's own, without a fixed room and no data profiles
  // (also what they include); a served type holds the reference `via` to base:Room; `@seat` on
  // the served type, pointing to carriers. Warnings for broad seat profiles.
  {
    const byName = new Map(types.map((t) => [t.name, t]));
    const isA = (t, of) => { for (let c = byName.get(t), d = 0; c && d < 64; c = byName.get(c.extends), d++) if (c.name === of) return true; return false; };
    const kinds = new Map(modules.flatMap((m) => (m.roomKinds ?? []).map((k) => [`${m.name}:${k.name}`, { m, k }])));
    for (const m of modules) {
      const profiles = new Map(m.profiles.map((p) => [p.name, p]));
      for (const k of m.roomKinds ?? [])
        guarded(issues, null, () => {
          const full = `${m.name}:${k.name}`;
          if (k.serves) {
            const r = references.find((x) => x.holder.end === k.serves.via && (x.holder.type === k.serves.type || isA(k.serves.type, x.holder.type)));
            if (!r || r.holder.max !== 1 || !(r.target.type === "base:Room" || isA(r.target.type, "base:Room")))
              throw new CatError("roomKinds.bad_definition", "serves.via names a reference of the served type to one base:Room", { module: m.name, kind: full, type: k.serves.type, via: k.serves.via });
          }
          for (const st of k.seats) {
            const seen = new Set();
            const visit = (pn) => {
              if (seen.has(pn)) return;
              seen.add(pn);
              const p = profiles.get(pn);
              if (!p) throw new CatError("seat.foreign_profile", "a seat names a profile of its own module only", { module: m.name, kind: full, seat: st.name, profile: pn });
              if (p.assign === "data" || (p.rights ?? []).some((r) => r.room))
                throw new CatError("seat.profile_fixed_room", "a profile of a seat names no fixed room and is no data profile", { module: m.name, kind: full, seat: st.name, profile: pn });
              if (issues) {
                const why = (p.rights ?? []).filter((r) => r.sign === "+").flatMap((r) => [
                  ...((r.types ?? []).includes("*") ? ["*"] : []),
                  ...((r.types ?? []).some((t) => t !== "*" && t.split(":")[0] !== m.name) ? ["foreign types"] : []),
                  ...((r.art ?? []).some((a) => ["grant", "place", "remove", "*"].includes(a)) ? ["reserved arts"] : []),
                ]);
                if (why.length)
                  issues.push({ severity: "warning", source: "typecat", error_id: "seat.profile_broad",
                    description: `a profile of a seat gives ${[...new Set(why)].join(", ")}: every holder gets it at the room and below`,
                    params: { module: m.name, kind: full, seat: st.name, profile: pn }, ...(moduleFiles.get(m.name) ? { file: moduleFiles.get(m.name), line: 1, column: 1 } : {}) });
              }
              for (const i of p.includes ?? []) visit(i.includes(":") ? i : `${m.name}:${i}`);
            };
            for (const pn of st.profiles) visit(pn);
          }
        }, moduleFiles.get(m.name));
    }
    for (const r of references.filter((r) => r.seat))
      guarded(issues, null, () => {
        const bad = (what) => new CatError("seat.bad_derived", what, { reference: r.name, kind: r.seat.kind });
        const e = kinds.get(r.seat.kind);
        if (!e || e.m.name !== r.name.split(":")[0]) throw bad("@seat names a room kind of the reference's own module");
        if (!e.k.serves || !(r.holder.type === e.k.serves.type || isA(r.holder.type, e.k.serves.type))) throw bad("@seat belongs to the type the room kind serves");
        const defs = r.seat.seats.map((n) => e.k.seats.find((x) => x.name === n));
        if (defs.some((d) => !d)) throw bad("@seat names seats of the room kind");
        const single = defs.every((d) => d.single);
        if (!(r.target.type === "base:Carrier" || (single && ["base:Account", "base:PersonAccount"].includes(r.target.type))))
          throw bad("@seat points to base:Carrier (to base:Account only for single seats)");
        if (r.holder.max === 1 && !(single && defs.length === 1)) throw bad("a single reference derives from one single seat; else it is a list");
        if (r.partOf || r.holder.min > 0) throw bad("@seat on an optional reference that is no part");
      }, moduleFiles.get(r.name.split(":")[0]));
  }
  // rights never name base:Structure: its part follows the rights on base:Room and base:Folder
  for (const m of modules)
    for (const p of m.profiles)
      for (const r of p.rights ?? [])
        if ((r.types ?? []).includes("base:Structure"))
          guarded(issues, null, () => {
            throw new CatError("rights.structure_type", "a right names base:Structure: name base:Room or base:Folder, the part base:Structure follows them", { module: m.name, profile: p.name });
          }, moduleFiles.get(m.name));
  // write on base:Folder in a profile for people reaches the folder part of every folder in the
  // room, of every module's folder types
  if (issues)
    for (const m of modules)
      for (const p of m.profiles)
        if ((p.assign ?? "person") === "person"
          && (p.rights ?? []).some((r) => r.sign === "+" && (r.types ?? []).includes("base:Folder") && (r.art ?? []).some((a) => a === "write" || a === "*")))
          issues.push({ severity: "warning", source: "typecat", error_id: "rights.folder_broad",
            description: "write on base:Folder in a profile for people: it writes every folder in the room, also those of other modules' folder types",
            params: { module: m.name, profile: p.name }, ...(moduleFiles.get(m.name) ? { file: moduleFiles.get(m.name), line: 1, column: 1 } : {}) });
  for (const m of modules) checkPlacements(m, types, references, issues);
  for (const m of modules) for (const e of checkSteps({ modules: [m], types, references })) guarded(issues, null, () => { throw e; }, moduleFiles.get(m.name));
  guarded(issues, null, () => checkNames(types, references, moduleOf));
  checkShadowsHost(types, positions, issues);
  checkDefaultViews(types, modules, moduleOf, positions, issues);
  checkProtection(types, references, textTypes, moduleOf, derivedOf, positions, issues);
  types.sort((a, b) => a.name.localeCompare(b.name));
  references.sort((a, b) => a.name.localeCompare(b.name));
  modules.sort((a, b) => a.name.localeCompare(b.name));
  const catalog = { format: FORMAT, modules, types, references, textTypes };
  Object.defineProperty(catalog, "uiDirs", { value: uiDirs, enumerable: false });
  Object.defineProperty(catalog, "positions", { value: positions, enumerable: false });
  // the modules of the run that come from outside the kernel's types (--module): the server's
  // module check takes them as parts on top of the kernel's catalog
  const external = extRoots.map((r) => path.join(r, "module.ts")).filter((f) => fs.existsSync(f))
    .map((f) => /name\s*:\s*["']([\w-]+)["']/.exec(fs.readFileSync(f, "utf8"))?.[1]).filter((n) => n && modules.some((m) => m.name === n));
  Object.defineProperty(catalog, "external", { value: external, enumerable: false });
  return catalog;
}

// `folderTypes` in module.ts: [{ type, compartments?: [{ key, title: { de, en } }], upload?, accepts?,
// itemsFrom?, nameFrom?, children? }], the types qualified with the module
function folderTypesOf(mod, opNames, q) {
  const bad = (what, params = {}) => new CatError("folderTypes.bad_definition", `folderTypes: ${what}`, { module: mod.name, ...params });
  if (!Array.isArray(mod.folderTypes)) throw bad("a list of { type, compartments?, upload?, accepts?, itemsFrom?, nameFrom?, children? }");
  const seen = new Set();
  return mod.folderTypes.map((f) => {
    if (f === null || typeof f !== "object" || Array.isArray(f) || typeof f.type !== "string")
      throw bad("each entry is { type, compartments?, upload?, accepts?, itemsFrom?, nameFrom?, children? }");
    const extra = Object.keys(f).filter((k) => !["type", "compartments", "upload", "accepts", "itemsFrom", "nameFrom", "children"].includes(k));
    if (extra.length) throw bad(`unknown field ${extra[0]}`, { type: f.type });
    const type = q(f.type);
    if (seen.has(type)) throw bad("a folder type is declared once", { type });
    seen.add(type);
    const out = { type };
    if (f.compartments !== undefined) {
      if (!Array.isArray(f.compartments)) throw bad("compartments is a list of { key, title }", { type });
      const keys = new Set();
      out.compartments = f.compartments.map((c) => {
        if (c === null || typeof c !== "object" || typeof c.key !== "string" || !c.key || keys.has(c.key))
          throw bad("each compartment has a key of its own", { type });
        keys.add(c.key);
        const title = c.title ?? {};
        if (typeof title !== "object" || Array.isArray(title) || Object.values(title).some((v) => typeof v !== "string"))
          throw bad("a compartment title is { de, en, … }, a text per language", { type, key: c.key });
        return { key: c.key, title };
      });
      if (!out.compartments.length) delete out.compartments;
    }
    if (f.upload !== undefined) {
      if (typeof f.upload !== "string" || !opNames.has(f.upload.replace(new RegExp(`^${mod.name}:`), "")))
        throw bad("upload names an operation of the module", { type, upload: f.upload });
      out.upload = f.upload.replace(new RegExp(`^${mod.name}:`), "");
    }
    if (f.accepts !== undefined) {
      if (!Array.isArray(f.accepts) || f.accepts.some((a) => typeof a !== "string")) throw bad("accepts is a list of type names", { type });
      if (f.accepts.length) out.accepts = f.accepts;
    }
    if (f.itemsFrom !== undefined) {
      if (typeof f.itemsFrom !== "string" || !f.itemsFrom) throw bad("itemsFrom names an attribute", { type });
      out.itemsFrom = f.itemsFrom;
    }
    if (f.nameFrom !== undefined) {
      if (typeof f.nameFrom !== "string" || !f.nameFrom) throw bad("nameFrom names an attribute", { type });
      out.nameFrom = f.nameFrom;
    }
    if (f.children !== undefined) {
      if (typeof f.children !== "string" || !f.children) throw bad("children names a folder type", { type });
      out.children = q(f.children);
    }
    return out;
  });
}

const titleOk = (t) => t !== null && typeof t === "object" && !Array.isArray(t) && Object.values(t).every((v) => typeof v === "string");

// `roomKinds` in module.ts: [{ name, title, serves?, folder?, folderOperations?, seats: [{ name,
// title, description?, profiles, single?, fill, operation?, operationTitle? }], retired? }];
// profiles qualified with the module, operations by their bare name
function roomKindsOf(mod, opNames, q) {
  const bad = (what, params = {}) => new CatError("roomKinds.bad_definition", `roomKinds: ${what}`, { module: mod.name, ...params });
  if (!Array.isArray(mod.roomKinds)) throw bad("a list of { name, title, serves?, folder?, folderOperations?, seats, retired? }");
  const bare = (op) => op.replace(new RegExp(`^${mod.name}:`), "");
  const names = new Set();
  return mod.roomKinds.map((k) => {
    if (k === null || typeof k !== "object" || Array.isArray(k) || typeof k.name !== "string" || !k.name || /[:/]/.test(k.name) || names.has(k.name))
      throw bad("each room kind has a name of its own, without : or /");
    names.add(k.name);
    const kind = `${mod.name}:${k.name}`;
    const extra = Object.keys(k).filter((x) => !["name", "title", "serves", "folder", "folderOperations", "seats", "retired"].includes(x));
    if (extra.length) throw bad(`unknown field ${extra[0]}`, { kind });
    if (!titleOk(k.title ?? {})) throw bad("title is { de, en, … }, a text per language", { kind });
    const out = { name: k.name, title: k.title ?? {} };
    if (k.serves !== undefined) {
      if (k.serves === null || typeof k.serves !== "object" || typeof k.serves.type !== "string" || typeof k.serves.via !== "string")
        throw bad("serves is { type, via }", { kind });
      out.serves = { type: q(k.serves.type), via: k.serves.via };
    }
    if (k.folder !== undefined) {
      const ok = k.folder === true || k.folder === false || (k.folder && typeof k.folder === "object" && Array.isArray(k.folder.types) && k.folder.types.every((t) => typeof t === "string"));
      if (!ok) throw bad("folder is true or { types }", { kind });
      if (k.folder !== false) out.folder = k.folder === true ? true : { types: k.folder.types };
    }
    if (k.folderOperations !== undefined) {
      if (!out.folder) throw bad("folderOperations belong to a room kind with folder", { kind });
      if (k.folderOperations === null || typeof k.folderOperations !== "object" || Array.isArray(k.folderOperations)) throw bad("folderOperations is an object", { kind });
      out.folderOperations = {};
      for (const [key, o] of Object.entries(k.folderOperations)) {
        if (!["file", "unfile", "mkdir", "rmdir", "rename", "upload"].includes(key)) throw bad("folderOperations takes file, unfile, mkdir, rmdir, rename and upload", { kind, key });
        if (o === null || typeof o !== "object" || typeof o.op !== "string" || !opNames.has(bare(o.op)) || !titleOk(o.title ?? {}))
          throw bad("a folder operation is { op, title } with an operation of the module", { kind, key });
        out.folderOperations[key] = { op: bare(o.op), title: o.title ?? {} };
      }
    }
    if (!Array.isArray(k.seats)) throw bad("seats is a list", { kind });
    const seats = new Set();
    out.seats = k.seats.map((st) => {
      if (st === null || typeof st !== "object" || typeof st.name !== "string" || !st.name || /[:/]/.test(st.name) || seats.has(st.name))
        throw bad("each seat has a name of its own, without : or /", { kind });
      seats.add(st.name);
      const extra = Object.keys(st).filter((x) => !["name", "title", "description", "profiles", "single", "fill", "operation", "operationTitle"].includes(x));
      if (extra.length) throw bad(`unknown field ${extra[0]}`, { kind, seat: st.name });
      if (!["operation", "grant"].includes(st.fill)) throw bad("fill is operation or grant", { kind, seat: st.name });
      if (!Array.isArray(st.profiles) || !st.profiles.length || st.profiles.some((p) => typeof p !== "string"))
        throw bad("profiles names at least one profile of the module", { kind, seat: st.name });
      for (const t of [st.title ?? {}, st.description ?? {}, st.operationTitle ?? {}])
        if (!titleOk(t)) throw bad("titles are { de, en, … }, a text per language", { kind, seat: st.name });
      const o = { name: st.name, title: st.title ?? {}, profiles: st.profiles.map(q), fill: st.fill };
      if (st.description && Object.keys(st.description).length) o.description = st.description;
      if (st.single === true) o.single = true;
      if (st.operation !== undefined) {
        if (typeof st.operation !== "string" || !opNames.has(bare(st.operation))) throw bad("a seat's operation is an operation of the module", { kind, seat: st.name });
        o.operation = bare(st.operation);
      }
      if (st.operationTitle && Object.keys(st.operationTitle).length) o.operationTitle = st.operationTitle;
      return o;
    });
    if (k.retired === true) out.retired = true;
    return out;
  });
}

const PROFILE_ASSIGN = ["person", "account", "data"];
const PAGE_LEVELS = ["work", "self", "useradmin", "moduleadmin", "tenantadmin", "operator"];
// names the frame keeps for its own pages
const PAGE_RESERVED = ["admin", "devices", "modules", "drones", "profiles", "module", "invite-agent"];
const PAGE_KEYS = ["name", "level", "title", "titleKey", "icon", "requires"];
// a page requires one art: rights are loaded art by art, `*` would never hold
const ARTS = ["read", "write", "create", "place", "remove", "delete", "grant", "freeze", "derive", "history", "hide", "protect"];

/** The page templates of module `ns` in its template file (ui/<ns>.html): `{ name, line }`, the
 *  name null for a template without `data-name` (the page `main`). */
export function pageTemplates(ns, uiDir) {
  const f = uiDir ? path.join(uiDir, `${ns}.html`) : null;
  if (!f || !fs.existsSync(f)) return [];
  const text = fs.readFileSync(f, "utf8");
  const out = [];
  for (const m of text.matchAll(/<template\b([^>]*)>/gi)) {
    const attrs = {};
    for (const a of m[1].matchAll(/([A-Za-z_:][-A-Za-z0-9_:.]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g))
      attrs[a[1].toLowerCase()] ??= a[2] ?? a[3] ?? a[4] ?? "";
    if (attrs["data-page"] !== ns) continue;
    out.push({ name: attrs["data-name"] ?? null, line: text.slice(0, m.index).split("\n").length, file: f });
  }
  return out;
}

// The pages a module declares (`export const pages: PageDef[]`): a name `[a-z][a-z0-9-]*` unique in
// the module and not reserved, a known level, a title (and a titleKey its .ftl files define),
// `requires` only off the operator level, with at least one condition, naming rights on `root` or
// a room of the module; every
// page but an operator page has its template in the module's template file; an `icon` names a
// checked file of the module's ui/icons/, and a work page has one. Returns the pages as
// the catalog carries them (profiles qualified with the module).
function checkPages(mod, uiDir, q) {
  if (!Array.isArray(mod.pages)) throw new CatError("page.name", "pages is a list of pages", { module: mod.name });
  const templates = pageTemplates(mod.name, uiDir);
  const seen = new Set();
  return mod.pages.map((p) => {
    const params = { module: mod.name, page: p?.name ?? null };
    if (!p || typeof p !== "object") throw new CatError("page.name", "a page is an object with name, level and title", params);
    const extra = Object.keys(p).filter((k) => !PAGE_KEYS.includes(k));
    if (extra.length) throw new CatError("page.unknown_field", `a page has the fields ${PAGE_KEYS.join(", ")} only`, { ...params, field: extra[0] });
    if (typeof p.name !== "string" || !/^[a-z][a-z0-9-]*$/.test(p.name) || PAGE_RESERVED.includes(p.name) || seen.has(p.name))
      throw new CatError("page.name", "a page name is [a-z][a-z0-9-]*, unique in its module and not reserved for the frame's own pages (" + PAGE_RESERVED.join(", ") + ")", params);
    seen.add(p.name);
    if (!PAGE_LEVELS.includes(p.level)) throw new CatError("page.unknown_level", `a page level is one of ${PAGE_LEVELS.join(", ")}`, { ...params, level: p.level ?? null });
    if (typeof p.title !== "string" || !p.title.trim()) throw new CatError("page.title_missing", "a page needs a title", params);
    if (p.titleKey != null) {
      const defined = typeof p.titleKey === "string" && Object.values(mod.i18n).some((src) => new RegExp(`^${p.titleKey.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*=`, "m").test(src));
      if (!defined) throw new CatError("page.title_missing", "the titleKey of a page names no text of the module's .ftl files", { ...params, titleKey: p.titleKey });
    }
    const out = { name: p.name, level: p.level, title: p.title };
    if (p.titleKey != null) out.titleKey = p.titleKey;
    if (p.requires != null) {
      if (p.level === "operator") throw new CatError("page.operator_requires", "an operator page takes no requires: only the operator sees it", params);
      const r = p.requires;
      const bad = typeof r !== "object" || Object.keys(r).some((k) => !["profiles", "may", "tenantAdmin"].includes(k)) ||
        (r.profiles != null && (!Array.isArray(r.profiles) || !r.profiles.every((x) => typeof x === "string"))) ||
        (r.tenantAdmin != null && typeof r.tenantAdmin !== "boolean") ||
        (r.may != null && (typeof r.may !== "object" || Object.keys(r.may).some((k) => !["art", "type", "room"].includes(k)) ||
          ![...ARTS, "*"].includes(r.may.art) || typeof r.may.type !== "string" || typeof r.may.room !== "string"));
      if (bad) throw new CatError("page.requires_unknown", "requires is { profiles?: string[], may?: { art, type, room }, tenantAdmin?: boolean }", params);
      if (r.may && r.may.art === "*") throw new CatError("page.bad_art", `requires.may names one art (${ARTS.join(", ")}), not *`, params);
      if (r.may && r.may.room !== "root" && !mod.rooms.includes(r.may.room))
        throw new CatError("page.foreign_room", "a page requires a right at root or at a room of its module", { ...params, room: r.may.room });
      out.requires = {};
      if (r.profiles?.length) out.requires.profiles = r.profiles.map(q);
      if (r.may) out.requires.may = { art: r.may.art, type: r.may.type, room: r.may.room };
      if (r.tenantAdmin === true) out.requires.tenantAdmin = true;
      // an empty requires would show the page to every signed-in account, more than none
      if (!Object.keys(out.requires).length)
        throw new CatError("page.requires_empty", "requires names no condition: give profiles, may or tenantAdmin: true, or drop requires", params);
    }
    // the body of a page is a template of the module's template file; operator pages are declared only
    if (p.level !== "operator" && !templates.some((t) => t.name === p.name || (t.name === null && p.name === "main")))
      throw new CatError("page.no_template", `the page needs <template data-page="${mod.name}" data-name="${p.name}"> in the module's template file ui/${mod.name}.html`, params);
    // the icon: a checked SVG file of the module's ui/icons/; a work page needs one (its row in
    // the sidebar)
    if (p.icon != null) {
      if (typeof p.icon !== "string" || !Object.keys(mod.icons ?? {}).includes(p.icon))
        throw new CatError("icon.missing", "the icon of a page is no checked file of the module's ui/icons/", { ...params, icon: typeof p.icon === "string" ? p.icon : null });
      out.icon = p.icon;
    } else if (p.level === "work") {
      throw new CatError("page.no_icon", "a work page needs an icon: an SVG file of the module under ui/icons/", params);
    }
    return out;
  });
}

// Copy the UI template files of all modules (i3cm/ui/*.html) into the frame's modules directory.
export function copyUi(catalog, outDir) {
  fs.mkdirSync(outDir, { recursive: true });
  const copied = [];
  for (const [, dir] of catalog.uiDirs ?? []) {
    for (const f of fs.readdirSync(dir).filter((f) => f.endsWith(".html")).sort()) {
      fs.copyFileSync(path.join(dir, f), path.join(outDir, f));
      copied.push(f);
    }
  }
  // browser code: translated per file into <outDir>/<ns>/
  for (const [ns, dir] of catalog.uiDirs ?? []) {
    const { files, issues } = compileUi(ns, dir);
    if (issues.length) throw new CatError(issues[0].error_id, issues[0].description, { ...issues[0].params, file: issues[0].file, line: issues[0].line });
    if (files.length) fs.rmSync(path.join(outDir, ns), { recursive: true, force: true });
    for (const [rel, data] of files) {
      const p = path.join(outDir, ns, rel);
      fs.mkdirSync(path.dirname(p), { recursive: true });
      fs.writeFileSync(p, data);
      copied.push(`${ns}/${rel}`);
    }
  }
  return copied;
}

// Self service: a profile that may write an attribute or reference end which a condition (`when`) of
// a profile of the same module depends on lets its holders change who the condition admits. In the
// same profile that is a warning (strongest feedback), in another profile of the module a hint. A
// profile that is meant to administer such data says why with `selfService: "…"`.
export function checkSelfService(catalog) {
  const issues = [];
  const types = new Map(catalog.types.map((t) => [t.name, t]));
  const ancestors = (t) => { const out = []; for (let c = types.get(t); c; c = c.extends ? types.get(c.extends) : null) out.push(c.name); return out; };
  // what a name on type t is: an attribute (of t or a supertype) or a reference end leading on
  const ends = new Map();
  for (const r of catalog.references) {
    ends.set(`${r.holder.type}#${r.holder.end}`, { owner: r.holder.type, next: r.target.type });
    if (r.target.end) ends.set(`${r.target.type}#${r.target.end}`, { owner: r.target.type, next: r.holder.type });
  }
  // t, its supertypes and the hosts it requires where carrying them is guaranteed
  const pathTypes = (t) => {
    const out = ancestors(t);
    for (let i = 0; i < out.length; i++) {
      const d = types.get(out[i]);
      if (d && (d.requires.mode === "all" || d.requires.types.length === 1))
        for (const h of d.requires.types) for (const a of ancestors(h)) if (!out.includes(a)) out.push(a);
    }
    return out;
  };
  const lookup = (t, n) => {
    for (const a of pathTypes(t)) {
      const def = types.get(a);
      if (def.attributes.some((x) => x.name === n)) return { owner: a, next: null };
      const e = ends.get(`${a}#${n}`);
      if (e) return e;
    }
    return null;
  };
  const words = new Set(["and", "or", "not", "in", "exists", "empty", "true", "false", "now", "today", "day", "days", "week", "weeks", "month", "months", "year", "years", "hour", "hours", "minute", "minutes"]);
  // (owner type, name) pairs a condition on type t depends on, named filters expanded once
  const deps = (mod, t, src, depth = 0) => {
    const out = [];
    const text = src.replace(/'(?:[^'\\]|\\.)*'/g, "''");
    for (const m of text.matchAll(/@([A-Za-z_][\w-]*(?::[A-Za-z_][\w-]*)?)/g)) {
      const name = m[1].includes(":") ? m[1] : `${mod.name}:${m[1]}`;
      const fm = catalog.modules.find((x) => (x.filters ?? []).some((f) => f.name === name));
      const f = fm?.filters.find((x) => x.name === name);
      if (f && depth < 3) out.push(...deps(fm, f.type, f.where, depth + 1));
    }
    for (const m of text.replace(/@[\w:-]+/g, "").matchAll(/(?<![%\w.])([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)/g)) {
      let cur = t;
      for (const seg of m[1].split(".")) {
        if (words.has(seg) || seg.startsWith("_")) break;
        const hit = lookup(cur, seg);
        if (!hit) break;
        out.push([hit.owner, seg]);
        if (!hit.next) break;
        cur = hit.next;
      }
    }
    return out;
  };
  // a profile with the profiles it includes, transitively
  const profiles = new Map(catalog.modules.flatMap((m) => m.profiles).map((p) => [p.name, p]));
  const closure = (p) => {
    const out = [p];
    for (let i = 0; i < out.length; i++)
      for (const n of out[i].includes ?? []) { const q = profiles.get(n); if (q && !out.includes(q)) out.push(q); }
    return out;
  };
  // write on a type writes its own part; a right on a subtype does not write the supertype part
  const writes = (profile, owner) => closure(profile).some((p) => p.rights.some((r) => r.sign === "+" && r.art.includes("write")
    && r.types.some((x) => x === "*" || x === owner)));
  for (const mod of catalog.modules) {
    for (const holder of mod.profiles) {
      for (const right of holder.rights) {
        if (!right.when) continue;
        for (const t of right.types) {
          if (t === "*") continue;
          for (const [owner, name] of deps(mod, t, right.when)) {
            for (const writer of mod.profiles) {
              if (writer.selfService?.trim() || !writes(writer, owner)) continue;
              // the same profile, or one that includes the profile holding the condition
              const same = closure(writer).includes(holder);
              issues.push({ severity: same ? "warning" : "info", source: "typecat", error_id: "rights.self_service",
                description: same
                  ? `profile ${writer.name} may write ${owner}.${name}, which its own condition depends on: holders can admit themselves`
                  : `profile ${writer.name} may write ${owner}.${name}, which a condition of profile ${holder.name} depends on`,
                hint: "give write on this data only to an administering profile and say why with selfService: \"…\"",
                params: { profile: writer.name, condition: holder.name, type: owner, name } });
            }
          }
        }
      }
    }
  }
  // one issue per (writer, condition, type, name)
  const seen = new Set();
  return issues.filter((i) => { const k = JSON.stringify(i.params); if (seen.has(k)) return false; seen.add(k); return true; });
}

// Code inside the template snippets of a module's UI files (i3cm/ui/*.html): <script>, on… handlers,
// javascript: links. Allowed but strongly discouraged (snippets are cloned per object; code belongs in
// the module's ui/*.js components), so these are warnings, never errors. Also warnings: a page
// template with `data-name` that the module's `pages` do not declare (nobody can open it), and work
// pages without one named `main` (the link to the module opens `main`).
export function checkUi(catalog) {
  const issues = [];
  for (const [module, dir] of catalog.uiDirs ?? []) {
    const pages = catalog.modules.find((m) => m.name === module)?.pages ?? [];
    const declared = pages.map((p) => p.name);
    if (pages.some((p) => p.level === "work") && !declared.includes("main"))
      issues.push({ severity: "warning", source: "typecat", error_id: "page.no_main",
        description: "the module declares work pages but none named main, which the link to the module opens", params: { module }, file: path.join(dir, `${module}.html`), line: 1 });
    for (const t of pageTemplates(module, dir))
      if (t.name !== null && !declared.includes(t.name))
        issues.push({ severity: "warning", source: "typecat", error_id: "page.undeclared_template",
          description: `the template of page ${t.name} is not declared in the module's pages`, params: { module, page: t.name }, file: t.file, line: t.line });
    for (const f of fs.readdirSync(dir).filter((f) => f.endsWith(".html")).sort()) {
      const text = fs.readFileSync(path.join(dir, f), "utf8");
      const rules = [[/<script\b/gi, "script element"], [/\son[a-z]+\s*=/gi, "event handler attribute"], [/javascript:/gi, "javascript: link"]];
      for (const [re, what] of rules) {
        for (const m of text.matchAll(re)) {
          const line = text.slice(0, m.index).split("\n").length;
          issues.push({ severity: "warning", source: "typecat", error_id: "ui.inline_code",
            description: `${what} in a UI template snippet; put code into a component (ui/*.js)`,
            params: { module, what }, file: path.join(dir, f), line });
        }
      }
    }
  }
  return issues;
}

// The reference end `name` seen from an object of type `cur`, resolved as the kernel resolves it
// (paths::step): every end of that name counts whose type can share an object with `cur`, that
// is, one of the two is a subtype of the other, or one requires, brings or imprints on the other
// (or on one of its supertypes). One end is the step; none is path.unknown_step, several are
// path.ambiguous. The kernel compares the bare name: an end cannot be qualified with its type.
export function resolveEnd(catalog, cur, name) {
  const byName = new Map(catalog.types.map((t) => [t.name, t]));
  const ancestors = (t) => {
    const out = [];
    for (let c = byName.get(t); c; c = c.extends ? byName.get(c.extends) : null) { out.push(c); if (out.length > 64) break; }
    return out;
  };
  const isA = (t, of) => of === "*" || ancestors(t).some((a) => a.name === of);
  const links = (x, y) => ancestors(x).some((d) => [...(d.requires?.types ?? []), ...(d.brings ?? []), ...(d.imprintsOn ?? [])].some((t) => isA(y, t) || isA(t, y)));
  const canShare = (a, b) => a === "*" || b === "*" || isA(a, b) || isA(b, a) || links(a, b) || links(b, a);
  const all = [];
  for (const r of catalog.references) {
    if (r.holder.end === name) all.push({ step: { reference: r.name, fromHolder: true, to: r.target.type }, at: r.holder.type });
    if (r.target.end === name) all.push({ step: { reference: r.name, fromHolder: false, to: r.holder.type }, at: r.target.type });
  }
  const pick = all.filter((x) => canShare(cur, x.at));
  if (pick.length === 1) return pick[0].step;
  if (pick.length === 0) throw new CatError("path.unknown_step", "no reference end with this name", { type: cur, name });
  throw new CatError("path.ambiguous", "several reference ends with this name", { type: cur, name, ends: pick.map((x) => `${x.at}.${name}`).join(", ") });
}

// What the kernel's catalog check resolves over reference ends when it loads a module, checked
// the same way so that `typecat check --server none` refuses what the kernel would refuse: the
// type of each hook (hook.unknown_type), the end of link and unlink hooks (resolveEnd) and the
// end of an aspect folder with a dropType (aspect.bad_drop). Returns the errors as CatErrors.
export function checkSteps(catalog) {
  const errors = [];
  const known = new Set(catalog.types.map((t) => t.name));
  for (const m of catalog.modules) {
    for (const h of m.hooks ?? []) {
      if (!h.type) continue;
      if (!known.has(h.type)) { errors.push(new CatError("hook.unknown_type", "a hook names an unknown type", { module: m.name, type: h.type })); continue; }
      if (!["link", "unlink"].includes(h.on) || !h.end) continue;
      try { resolveEnd(catalog, h.type, h.end); } catch (e) {
        if (!(e instanceof CatError)) throw e;
        const hint = e.id === "path.ambiguous"
          ? "rename the end so that it is unique over the type, its supertypes and subtypes and the types joined to it by requires, brings or imprintsOn (either way), or hook the opposite end of the reference at the other type (create and update hooks do not run on a link)"
          : "name a reference end of the type, of a supertype or of a type it requires";
        errors.push(new CatError(e.id, e.message, { ...e.params, module: m.name, op: h.op }, hint));
      }
    }
    for (const a of m.aspects ?? [])
      for (const [t, n] of Object.entries(a.nodes ?? {})) {
        if (!known.has(t)) continue;
        for (const x of n.subNodes ?? []) {
          if (!x.dropType) continue;
          let ok = known.has(x.dropType) && x.folder;
          if (ok) try { resolveEnd(catalog, t, x.path); } catch (e) { if (!(e instanceof CatError)) throw e; ok = false; }
          if (!ok) errors.push(new CatError("aspect.bad_drop", "dropType needs a folder over one reference end and a known type", { aspect: a.name, folder: x.label }));
        }
      }
  }
  return errors;
}

// The ends and attributes an object of type `t` has (its own and those of its ancestors).
function shapeOf(types, references, t) {
  const byName = new Map(types.map((x) => [x.name, x]));
  const chain = [];
  for (let c = byName.get(t); c && !chain.includes(c.name); c = c.extends ? byName.get(c.extends) : null) chain.push(c.name);
  const attrs = new Set(chain.flatMap((n) => (byName.get(n)?.attributes ?? []).map((a) => a.name)));
  const ends = new Map();
  for (const r of references) {
    if (chain.includes(r.holder.type) && !ends.has(r.holder.end)) ends.set(r.holder.end, { ref: r, datum: true, other: r.target.type, required: r.holder.min >= 1 });
    if (chain.includes(r.target.type) && !ends.has(r.target.end)) ends.set(r.target.end, { ref: r, datum: !!(r.mutual || r.partOf), other: r.holder.type, required: r.target.min >= 1 });
  }
  return { exists: chain.length > 0, chain, attrs, ends };
}

// Placement rules and assurances of a module (module.ts `placements`, `assurances`): the ends they
// name are data ends on base:Room, at most one step, one side of the park boundary. The server's
// check finds the same; typecat names the place in the source.
function checkPlacements(m, types, references, issues) {
  const declares = (p) => p === "park" || (m.rooms ?? []).includes(p);
  const inPark = (p) => p === "park" || p.startsWith("park/");
  const roomEnd = (t, name) => {
    const e = shapeOf(types, references, t).ends.get(name);
    if (!e) return "unknown end";
    if (!e.datum) return "a lookup end, not a data end";
    if (e.other !== "base:Room") return "the end does not point at base:Room";
    return null;
  };
  const expr = (t, x) => {
    if (typeof x !== "string") return "not an expression";
    if (x.startsWith("@")) return declares(x.slice(1)) ? null : "not a room the module declares";
    const parts = x.split(".");
    if (parts.length === 1) return roomEnd(t, parts[0]);
    if (parts.length > 2) return "more than one step";
    const first = shapeOf(types, references, t).ends.get(parts[0]);
    if (!first) return "unknown end";
    if (!first.datum) return "a lookup end, not a data end";
    const own = first.other === "*" ? "unknown end" : roomEnd(first.other, parts[1]);
    return own === "unknown end" ? attachedRoomEnd(first.other, parts[1]) : own;
  };
  // the second step may name an end of a type of the module that objects of `via` carry beside
  // it (joined by requires, brings or imprintsOn, or a subtype; any type of the module for "*"):
  // one such end, by the type declaring it
  const byName = new Map(types.map((x) => [x.name, x]));
  const ancestors = (x) => {
    const out = [];
    for (let c = byName.get(x); c && out.length <= 64; c = c.extends ? byName.get(c.extends) : null) out.push(c);
    return out;
  };
  const isA = (x, of) => ancestors(x).some((a) => a.name === of);
  const links = (x, y) => ancestors(x).some((d) => [...(d.requires?.types ?? []), ...(d.brings ?? []), ...(d.imprintsOn ?? [])].some((z) => isA(y, z) || isA(z, y)));
  const attachedRoomEnd = (via, name) => {
    const found = new Set();
    let refused = null;
    for (const d of types) {
      if (!d.name.startsWith(`${m.name}:`) || d.name === via) continue;
      if (via !== "*" && (isA(via, d.name) || !(isA(d.name, via) || links(via, d.name) || links(d.name, via)))) continue;
      const e = shapeOf(types, references, d.name).ends.get(name);
      const why = roomEnd(d.name, name);
      if (why === null) found.add(e.ref.name);
      else if (why !== "unknown end") refused ??= why;
    }
    if (found.size === 1) return null;
    if (found.size > 1) return "path.ambiguous: several attachable types have an end with this name";
    return refused ?? (via === "*" ? "the first end reaches no type" : "unknown end");
  };
  const names = new Set();
  for (const d of m.placements ?? [])
    guarded(issues, null, () => {
      const q = `${m.name}:${d.name}`;
      const bad = (field, expression, reason) => new CatError("placement.bad_target", "a placement rule names a room it cannot reach", { rule: q, field, expression, reason });
      if (typeof d.name !== "string" || d.name === "" || d.name.includes(":") || names.has(d.name))
        throw new CatError("placement.bad_name", "a placement rule needs a name of its own, unique in its module, without ':'", { rule: q });
      names.add(d.name);
      const shape = shapeOf(types, references, d.type);
      if (!shape.exists) throw bad("type", d.type, "unknown type");
      const end = shape.ends.get(d.on);
      const isAttr = shape.attrs.has(d.on);
      if (!isAttr && (!end || !end.datum))
        throw new CatError("placement.trigger_not_datum", "the trigger of a placement rule is neither an attribute nor a data end of its type", { rule: q, on: d.on });
      if (d.is != null && !isAttr) throw new CatError("placement.trigger_not_datum", "`is` needs an attribute as trigger", { rule: q, on: d.on });
      if (d.action !== "place" && d.action !== "reparent") throw bad("action", d.action, "action is place or reparent");
      let why = expr(d.type, d.target);
      if (why) throw bad("target", d.target, why);
      if (d.action === "reparent") {
        if (d.room == null) throw bad("room", "", "reparent needs the end on the room to hang");
        if ((why = roomEnd(d.type, d.room))) throw bad("room", d.room, why);
        if (d.leave != null) throw bad("leave", d.leave, "only place takes objects out");
      } else {
        if (d.room != null) throw bad("room", d.room, "only reparent names a room end");
        if (d.leave != null && (why = expr(d.type, d.leave))) throw bad("leave", d.leave, why);
      }
      if (d.fallback != null && !(typeof d.fallback === "string" && d.fallback.startsWith("@") && declares(d.fallback.slice(1))))
        throw bad("fallback", d.fallback, "the fallback is a room the module declares (@path)");
      const sides = new Set([d.target, d.leave, d.fallback].filter((x) => typeof x === "string" && x.startsWith("@")).map((x) => inPark(x.slice(1))));
      if (sides.size > 1) throw bad("target", d.target, "rooms of the park room and of the tree in one rule");
      if (d.fallback == null && !(end && end.required))
        throw new CatError("placement.no_fallback", "a placement rule whose trigger is not a required reference needs a fallback room", { rule: q });
    });
  const anames = new Set();
  for (const a of m.assurances ?? [])
    guarded(issues, null, () => {
      const q = `${m.name}:${a.name}`;
      const bad = (field, expression, reason) => new CatError("assurance.bad_reference", "an assurance names something its type does not have", { assurance: q, field, expression, reason });
      if (typeof a.name !== "string" || a.name === "" || a.name.includes(":") || anames.has(a.name)) throw bad("name", a.name, "a name of its own, unique in its module, without ':'");
      anames.add(a.name);
      if (!shapeOf(types, references, a.per).exists) throw bad("per", a.per, "unknown type");
      let why;
      for (const f of ["room", "requires", "excludes"]) if (a[f] != null && (why = roomEnd(a.per, a[f]))) throw bad(f, a[f], why);
      if (a.room == null) throw bad("room", "", "unknown end");
      const profile = a.profile == null ? null : a.profile.includes(":") ? a.profile : `${m.name}:${a.profile}`;
      const requires = a.requires != null, excludes = a.excludes != null;
      if (!((requires && !excludes && profile == null) || (!requires && excludes && profile != null)))
        throw bad("requires", "", "an assurance has either requires, or profile with excludes");
      if (profile != null) {
        const p = m.profiles.find((x) => x.name === profile);
        if (!p) throw bad("profile", profile, "not a profile of the module");
        // a profile a carrier holds or with rights at fixed rooms of the module reaches the
        // excluded room by itself
        if (m.carriers.some((c) => (c.profiles ?? []).includes(profile)) || (p.rights ?? []).some((r) => r.room))
          throw new CatError("assurance.broken_by_profile", "the profile of an assurance with excludes is held by a carrier or has rights at a fixed room", { assurance: q, profile });
        // a rule placing objects the profile reads into the excluded room
        const reads = (t) => (p.rights ?? []).some((r) => r.sign === "+" && (r.art ?? []).includes("read") && (r.types ?? []).some((x) => x === "*" || shapeOf(types, references, t).chain.includes(x)));
        for (const d of m.placements ?? [])
          if (d.action === "place" && d.target === a.excludes && reads(d.type))
            throw new CatError("assurance.broken_by_rule", "a rule places objects the profile reads into the room the assurance excludes", { assurance: q, rule: `${m.name}:${d.name}` });
      }
    });
}

// Warnings on placement rules and profiles: a rule into a module room where a profile of the module
// blocks, a rule whose type no carrier profile may place, a profile no carrier holds that moves
// objects (`place`, `remove`, `freeze`).
export function checkPlacementWarnings(catalog) {
  const issues = [];
  const profiles = new Map(catalog.modules.flatMap((m) => m.profiles.map((p) => [p.name, p])));
  // includes may name a profile of the same module without its namespace
  const rightsOf = (name, seen = new Set()) => {
    if (seen.has(name)) return [];
    seen.add(name);
    const p = profiles.get(name);
    if (!p) return [];
    const ns = name.includes(":") ? name.slice(0, name.indexOf(":")) : "";
    const full = (i) => (i.includes(":") || !ns ? i : `${ns}:${i}`);
    return [...(p.rights ?? []), ...(p.includes ?? []).flatMap((i) => rightsOf(full(i), seen))];
  };
  for (const m of catalog.modules) {
    const held = new Set(m.carriers.flatMap((c) => c.profiles ?? []));
    for (const d of m.placements ?? []) {
      const chain = shapeOf(catalog.types, catalog.references, d.type).chain;
      const art = d.action === "reparent" ? "base:Room" : null;
      const covers = (r) => (r.types ?? []).some((x) => x === "*" || (art ? x === art : chain.includes(x)));
      const carrierRights = [...held].flatMap((p) => rightsOf(p));
      if (!carrierRights.some((r) => r.sign === "+" && (r.art ?? []).includes("place") && covers(r)))
        issues.push({ severity: "warning", source: "typecat", error_id: "placement.no_carrier_right",
          description: "no carrier profile of the module may place the rule's objects", params: { module: m.name, rule: `${m.name}:${d.name}`, type: d.type } });
      for (const t of [d.target, d.fallback].filter((x) => typeof x === "string" && x.startsWith("@")))
        for (const p of m.profiles)
          if ((p.rights ?? []).some((r) => r.sign === "block" && r.room === t.slice(1) && covers(r)))
            issues.push({ severity: "warning", source: "typecat", error_id: "placement.into_block",
              description: "the rule places into a room where a profile of the module blocks the type", params: { module: m.name, rule: `${m.name}:${d.name}`, room: t, profile: p.name } });
    }
    // the kernel's own profiles (administrators) move objects by design
    if (m.name !== "base")
      for (const p of m.profiles)
        if (!held.has(p.name) && (p.rights ?? []).some((r) => r.sign === "+" && (r.art ?? []).some((a) => ["place", "remove", "freeze"].includes(a))))
          issues.push({ severity: "warning", source: "typecat", error_id: "profile.user_moves",
            description: "a profile no carrier holds lets people place, remove or freeze; placements are usually the module's (rules, carrier)", params: { module: m.name, profile: p.name } });
  }
  return issues;
}

// Warning on operations that hand out rights through a carrier: an operation that impersonates a
// carrier whose profiles (with what they include) carry `grant`, and is not `humanOnly`, lets an
// agent account start it and so assign, add members or create accounts with the carrier's rights.
// An operation marked `hookOnly` is left out: no account starts it, it runs inside the order that
// fires the hook, where the kernel refuses assignments, memberships and tokens for invited agents
// (`grant.reserved`), and it cannot be `humanOnly` anyway. An operation a hook or schedule runs
// without `hookOnly` is still warned about, since a request can start it; the description names
// the way out (a schedule rules out `hookOnly` too).
export function checkGrantsWithoutHuman(catalog) {
  const issues = [];
  const profiles = new Map(catalog.modules.flatMap((m) => m.profiles.map((p) => [p.name, p])));
  // includes may name a profile of the same module without its namespace
  const rightsOf = (name, seen = new Set()) => {
    if (seen.has(name)) return [];
    seen.add(name);
    const p = profiles.get(name);
    if (!p) return [];
    const ns = name.includes(":") ? name.slice(0, name.indexOf(":")) : "";
    const full = (i) => (i.includes(":") || !ns ? i : `${ns}:${i}`);
    return [...(p.rights ?? []), ...(p.includes ?? []).flatMap((i) => rightsOf(full(i), seen))];
  };
  for (const m of catalog.modules) {
    const carrier = (name) => (m.carriers ?? []).find((c) => c.name === name || c.name === `${m.name}:${name}`);
    for (const o of m.operations ?? []) {
      if (o.humanOnly === true || o.hookOnly === true) continue;
      const granting = (o.impersonates ?? []).filter((c) => (carrier(c)?.profiles ?? []).some((p) => rightsOf(p).some((r) => r.sign === "+" && (r.art ?? []).includes("grant"))));
      if (!granting.length) continue;
      // a hook or schedule that runs the operation keeps it from being humanOnly, a schedule also from being hookOnly
      const base = "the operation acts as a carrier that may grant rights and a request can start it, so an agent account could";
      const description = (m.schedules ?? []).some((s) => s.op === o.name)
        ? `${base}; a schedule runs it, so it can be neither humanOnly nor hookOnly: let the schedule run an operation that acts as a carrier without grant`
        : (m.hooks ?? []).some((h) => h.op === o.name)
          ? `${base}; a hook runs it, so it cannot be humanOnly: mark it hookOnly, or give requests a separate operation marked humanOnly`
          : "the operation acts as a carrier that may grant rights and is not humanOnly: an agent account could start it";
      issues.push({ severity: "warning", source: "typecat", error_id: "operation.grants_without_human", description,
        params: { module: m.name, operation: o.name, carriers: granting.join(", ") } });
    }
  }
  return issues;
}

// Object protection across types: derived texts name declared text types; `@autoFreeze` and
// `@noFreeze` fit the type; chains of parts stay within the depth rights reach.
function checkProtection(types, references, textTypes, moduleOf, derivedOf, positions, issues) {
  const byName = new Map(types.map((t) => [t.name, t]));
  const chain = (t) => {
    const out = [];
    for (let cur = byName.get(t), depth = 0; cur && depth < 64; cur = byName.get(cur.extends), depth++) out.push(cur);
    return out;
  };
  const at = (t) => positions[`type:${t}`] ?? null;
  const fail = (id, description, params, pos) => {
    if (!issues) throw new CatError(id, description, params);
    issues.push({ severity: "error", source: "typecat", error_id: id, description, params, ...(pos ?? {}) });
  };
  for (const [t, names] of derivedOf) {
    const declared = chain(t).flatMap((x) => x.textTypes);
    for (const n of names) {
      const q = n.includes(":") ? n : null;
      const tt = textTypes.find((x) => declared.includes(x.name) && (x.name === q || x.name.split(":")[1] === n));
      if (!tt) { fail("text.derived_unknown", "@derivedTexts names a text type the class and its supertypes do not declare with @texts", { class: t, text: n }, at(t)); continue; }
      // whether a text is content is decided by the module that declares it, not by a subtype elsewhere
      if (moduleOf.get(tt.owner) !== moduleOf.get(t)) { fail("text.derived_unknown", "@derivedTexts names a text type another module declares: only its module decides whether it is derived", { class: t, text: n }, at(t)); continue; }
      tt.derived = true;
    }
  }
  const attachable = (t) => t.requires.types.length > 0 || t.imprintsOn.length > 0;
  const structural = new Set(["base:Room", "base:Group", "base:GroupMembership", "base:Assignment", "base:Carrier", "base:Account", "base:PersonAccount", "base:AgentAccount", "base:DroneAccount", "base:DroneConfig"]);
  for (const t of types) {
    const c = chain(t.name);
    if (t.autoFreeze && attachable(t))
      fail("autofreeze.attachable", "@autoFreeze on a type that is attached to other objects would freeze them", { type: t.name }, at(t.name));
    if (c.some((x) => x.autoFreeze) && c.some((x) => x.noFreeze))
      fail("freeze.conflict", "@autoFreeze and @noFreeze on the same type or in one line of inheritance", { type: t.name }, at(t.name));
    if (t.autoFreeze && c.some((x) => structural.has(x.name)))
      fail("freeze.conflict", "@autoFreeze on a structural type of the base or a subtype of one", { type: t.name }, at(t.name));
    if (t.keepOnClone && !c.some(attachable))
      fail("keepOnClone.not_facet", "@keepOnClone on a type without @requires, @requiresAll or @imprintsOn: only a facet is left out of a clone by default", { type: t.name }, at(t.name));
    if (c.some((x) => x.keepOnClone) && c.some((x) => x.noClone || x.notClonable))
      fail("clone.conflict", "@keepOnClone and @noClone or @notClonable on the same type or in one line of inheritance", { type: t.name }, at(t.name));
    if (c.some((x) => x.keepOnClone) && c.some((x) => x.noFreeze))
      fail("clone.conflict", "@keepOnClone on a facet marked @noFreeze: work still to do never comes along with a clone", { type: t.name }, at(t.name));
    if (t.movesWithHost && !attachable(t))
      fail("movesWithHost.not_facet", "@movesWithHost on a type without @requires, @requiresAll or @imprintsOn: only a facet has a host to move with", { type: t.name }, at(t.name));
    if (t.movesWithHost && attachable(t) && issues)
      issues.push({ severity: "warning", source: "typecat", error_id: "movesWithHost.no_effect",
        description: "@movesWithHost has no effect any more: moving an object needs the right on * or on one original type, and every other type, facets included, goes along",
        params: { type: t.name }, ...(at(t.name) ?? {}) });
  }
  // `@noFreeze` on a facet or a part is allowed: while it hangs at an object (or a part of it),
  // the object is not frozen, so work still to do keeps it open. A module that attaches such a
  // facet to its own `@autoFreeze` types would have their creation refused: warn.
  if (issues) {
    const autoFrozen = (t) => types.filter((x) => moduleOf.get(x.name) === moduleOf.get(t.name)
      && chain(x.name).some((y) => y.name === t.name) && chain(x.name).some((y) => y.autoFreeze));
    for (const t of types.filter((t) => attachable(t) && chain(t.name).some((x) => x.noFreeze) && moduleOf.get(t.name) !== "base")) {
      const hosts = [...t.requires.types, ...t.imprintsOn].map((h) => byName.get(h)).filter(Boolean);
      const hit = hosts.flatMap(autoFrozen).map((x) => x.name);
      if (hit.length)
        issues.push({ severity: "warning", source: "typecat", error_id: "nofreeze.on_autofreeze",
          description: "a facet marked @noFreeze can be attached to an @autoFreeze type of its module: creating such an object with the facet is refused, and the facet keeps it from being frozen later",
          params: { type: t.name, hosts: [...new Set(hit)].sort().join(", ") }, ...(at(t.name) ?? {}) });
    }
  }
  // a part is cloned with its whole, but values unique per attribute are never taken over and
  // `types` of a clone names values of the object it clones only: a required one makes every
  // clone of a whole with such a part fail with value.required, unless a create hook sets it
  if (issues) {
    const holders = new Set(references.filter((r) => r.partOf && !r.noClone).map((r) => r.holder.type));
    for (const t of types.filter((t) => chain(t.name).some((x) => holders.has(x.name)) && !chain(t.name).some((x) => x.notClonable))) {
      for (const a of t.attributes.filter((a) => a.required && (a.unique || a.uniqueIn) && !a.noClone))
        issues.push({ severity: "warning", source: "typecat", error_id: "unique.required_part",
          description: "a required @unique or @uniqueIn attribute on a part: a clone of its whole leaves the value empty and fails with value.required unless a create hook sets it",
          params: { type: t.name, attribute: a.name }, ...(at(t.name) ?? {}) });
    }
  }
  // chains of parts: rights reach four levels; a longer declared chain is refused (a type that
  // is a part of itself, as subtasks, inherits to the fourth level and stops there)
  const up = new Map();
  for (const r of references.filter((r) => r.partOf && r.target.type !== "*")) {
    for (const t of types.filter((t) => chain(t.name).some((x) => x.name === r.holder.type)))
      up.set(t.name, [...(up.get(t.name) ?? []), { ref: r.name, whole: r.target.type }]);
  }
  const longest = (t, path) => {
    let best = [];
    for (const e of up.get(t) ?? []) {
      if (path.includes(e.whole) || e.whole === t) continue;
      const rest = longest(e.whole, [...path, e.whole]);
      if (rest.length + 1 > best.length) best = [e.ref, ...rest];
    }
    return best;
  };
  for (const t of types) {
    const l = longest(t.name, [t.name]);
    if (l.length > 4)
      fail("partOf.too_deep", "a chain of parts over more than four levels: the deepest parts would not take the rights of the top whole", { type: t.name, chain: l }, at(t.name));
  }
}

// `@defaultView({ icon, iconRule?, views?, provider? })` as the catalog carries it (checked against
// the build in checkDefaultViews); `provider` is kept qualified (`ns:op`).
function defaultViewOf(type, args, consts) {
  const v = args.length === 1 ? literalJson(args[0], consts) : null;
  const bad = (what) => new CatError("defaultView.bad_definition", `@defaultView takes { icon, iconRule?, views?, provider? }: ${what}`, { class: type });
  if (!v || typeof v !== "object" || Array.isArray(v)) throw bad("one object literal");
  const extra = Object.keys(v).filter((k) => !["icon", "iconRule", "views", "provider"].includes(k));
  if (extra.length) throw bad(`unknown field ${extra[0]}`);
  if (typeof v.icon !== "string" || !v.icon) throw new CatError("icon.missing", "@defaultView needs an icon: an SVG file of the module under ui/icons/", { class: type });
  const out = { icon: v.icon };
  if (v.iconRule !== undefined) {
    const r = v.iconRule;
    if (!r || typeof r !== "object" || typeof r.attr !== "string" || !r.map || typeof r.map !== "object" || Array.isArray(r.map) || Object.values(r.map).some((f) => typeof f !== "string") || Object.keys(r).some((k) => !["attr", "map"].includes(k)))
      throw bad("iconRule is { attr, map: { value: file } }");
    out.iconRule = { attr: r.attr, map: r.map };
  }
  if (v.views !== undefined && (!Array.isArray(v.views) || v.views.some((x) => typeof x !== "string"))) throw bad("views is a list of aspect names (ns:aspect)");
  out.views = v.views ?? [];
  if (v.provider !== undefined) {
    if (typeof v.provider !== "string" || !/^([a-z][a-zA-Z0-9]*:)?[a-zA-Z][a-zA-Z0-9_]*$/.test(v.provider)) throw bad("provider names an operation of the module (op or ns:op)");
    const ns = type.includes(":") ? type.slice(0, type.indexOf(":")) : "";
    out.provider = v.provider.includes(":") ? v.provider : `${ns}:${v.provider}`;
  }
  return out;
}

// Default views against the build: icon files exist in the module's ui/icons/, `iconRule` names an
// enumeration of the type or a supertype and only its values, every view exists in the module or a
// module it requires and shows the type or a supertype, no view twice, the description exists in
// every language that names the type; aspect icons name known types and own files.
function checkDefaultViews(types, modules, moduleOf, positions, issues) {
  const byName = new Map(types.map((t) => [t.name, t]));
  const chain = (t) => { const out = []; for (let c = byName.get(t), d = 0; c && d < 64; c = byName.get(c.extends), d++) out.push(c); return out; };
  const modOf = (name) => modules.find((m) => m.name === name);
  const aspects = new Map(modules.flatMap((m) => m.aspects.map((a) => [a.name, { a, module: m.name }])));
  const has = (src, id) => new RegExp(`^${id.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*=`, "m").test(src ?? "");
  const fail = (id, description, params, pos) => {
    if (!issues) throw new CatError(id, description, params);
    issues.push({ severity: "error", source: "typecat", error_id: id, description, params, ...(pos ?? {}) });
  };
  for (const t of types) {
    const at = positions[`type:${t.name}`] ?? null;
    const own = t.defaultView;
    const mname = moduleOf.get(t.name);
    const m = modOf(mname);
    if (own) {
      const files = Object.keys(m?.icons ?? {});
      for (const f of [own.icon, ...Object.values(own.iconRule?.map ?? {})])
        if (!files.includes(f)) fail("icon.missing", "the icon is no checked file of the module's ui/icons/", { type: t.name, icon: f }, at);
      if (own.iconRule) {
        const a = chain(t.name).flatMap((c) => c.attributes).find((x) => x.name === own.iconRule.attr);
        if (!a || a.vt.kind !== "enum" || a.list)
          fail("defaultView.icon_rule", "iconRule.attr names an enumeration of the type or a supertype", { type: t.name, attr: own.iconRule.attr }, at);
        else for (const k of Object.keys(own.iconRule.map))
          if (!a.vt.values.includes(k)) fail("defaultView.icon_rule", "a key of iconRule.map is no value of the enumeration", { type: t.name, attr: a.name, value: k }, at);
      }
      const seen = new Set();
      for (const v of own.views) {
        if (seen.has(v)) { fail("defaultView.view_duplicate", "a view is named twice in views", { type: t.name, view: v }, at); continue; }
        seen.add(v);
        const hit = aspects.get(v);
        if (!hit || (hit.module !== mname && !(m?.requires ?? []).includes(hit.module))) {
          fail("defaultView.view_unknown", "views names an aspect of the module itself or of a module in its requires", { type: t.name, view: v }, at);
          continue;
        }
        if (!chain(t.name).some((c) => c.name === hit.a.entry.type))
          fail("defaultView.view_type", "the entry type of the view is neither the type nor a supertype", { type: t.name, view: v, entry: hit.a.entry.type }, at);
      }
      // the view provider: a data-source operation of the module that declares the type
      if (own.provider) {
        const [pns, pop] = own.provider.split(":");
        const o = pns === mname ? (m?.operations ?? []).find((x) => x.name === pop) : null;
        if (!o) fail("defaultView.provider_unknown", "provider names no operation of the module that declares the type", { type: t.name, provider: own.provider }, at);
        else if (!o.dataSource || o.hookOnly) fail("defaultView.provider_not_data_source", "a view provider is an operation marked dataSource: true", { type: t.name, provider: own.provider }, at);
      }
    }
    // the description in every language that names the type, from the type or the nearest supertype
    if (chain(t.name).some((c) => c.defaultView) && m) {
      const id = (n) => n.replace(":", "-");
      for (const [lang, src] of Object.entries(m.i18n ?? {})) {
        if (!has(src, `${id(t.name)}-name`)) continue;
        const found = chain(t.name).some((c) => has(modOf(moduleOf.get(c.name))?.i18n?.[lang], `${id(c.name)}--view-description`));
        if (!found) fail("defaultView.text_missing", `${id(t.name)}--view-description is missing in ${lang}, which names the type`, { type: t.name, lang }, at);
      }
    }
  }
  for (const m of modules)
    for (const a of m.aspects)
      for (const [t, f] of Object.entries(a.icons ?? {})) {
        const pos = positions[`aspect:${a.name.slice(a.name.indexOf(":") + 1)}`] ?? null;
        if (!byName.has(t)) fail("typecat.unknown_type", "icons names a type that is not part of the build", { aspect: a.name, type: t }, pos);
        if (!Object.keys(m.icons ?? {}).includes(f)) fail("icon.missing", "the icon is no checked file of the module's ui/icons/", { aspect: a.name, type: t, icon: f }, pos);
      }
}

// Names at a type: attributes, own reference ends and opposite ends of references pointing to it,
// including those of its supertypes. Two equal names conflict when they come from the same module
// or one of them from the base; names from unrelated modules are told apart by qualification.
const RESERVED_ENDS = ["clonedFrom", "clones"];
function checkNames(types, references, moduleOf) {
  const own = new Map(types.map((t) => [t.name, []]));
  const add = (type, entry) => { if (own.has(type)) own.get(type).push(entry); };
  for (const t of types)
    for (const a of t.attributes) add(t.name, { name: a.name, what: `attribute ${t.name}.${a.name}`, module: moduleOf.get(t.name) });
  for (const r of references) {
    const m = moduleOf.get(r.name);
    // the kernel's own ends at every object (`base:Folder.items`, `base:Folder.of`) start with _
    if (r.target.end.startsWith("_") && m !== "base")
      throw new CatError("typecat.reserved_name", "names starting with _ are reserved", { reference: r.name, end: r.target.end });
    // the ends of the kernel's link of a clone to its source, at every object
    for (const end of [r.holder.end, r.target.end])
      if (RESERVED_ENDS.includes(end))
        throw new CatError("reference.reserved_end", "clonedFrom and clones are the ends of the kernel's reference base:clonedFrom at every object", { reference: r.name, end });
    add(r.holder.type, { name: r.holder.end, what: `reference ${r.name}`, module: m });
    const back = { name: r.target.end, what: `opposite end of ${r.name}`, module: m };
    if (r.target.type === "*") for (const t of types) add(t.name, back);
    else add(r.target.type, back);
  }
  const byName = new Map(types.map((t) => [t.name, t]));
  for (const t of types) {
    const all = [];
    for (let cur = t, depth = 0; cur && depth < 64; cur = byName.get(cur.extends), depth++) all.push(...own.get(cur.name));
    const seen = new Map();
    for (const e of all) {
      for (const prev of seen.get(e.name) ?? []) {
        if (prev.what === e.what) continue;
        if (prev.module === e.module || prev.module === "base" || e.module === "base")
          throw new CatError("typecat.name_conflict", "name used twice at a type", { type: t.name, name: e.name, first: prev.what, second: e.what });
      }
      seen.set(e.name, [...(seen.get(e.name) ?? []), e]);
    }
  }
}

// A facet (a type with `@requires` or `@imprintsOn`) whose attribute has the name of an attribute
// of a host (or a host's supertype): paths, filters and grouping at the facet read its own, the
// host's is out of reach there. Writing is unaffected (values go to the type that declares them).
function checkShadowsHost(types, positions, issues) {
  if (!issues) return;
  const byName = new Map(types.map((t) => [t.name, t]));
  const chain = (t) => {
    const out = [];
    for (let cur = byName.get(t), depth = 0; cur && depth < 64; cur = byName.get(cur.extends), depth++) out.push(cur);
    return out;
  };
  for (const t of types) {
    const hosts = [...new Set([...t.requires.types, ...t.imprintsOn])];
    if (hosts.length === 0) continue;
    for (const a of t.attributes)
      for (const h of hosts) {
        const owner = chain(h).find((x) => x.attributes.some((b) => b.name === a.name));
        if (!owner) continue;
        issues.push({ severity: "warning", source: "typecat", error_id: "name.shadows_host",
          description: `the attribute ${a.name} hides ${owner.name}.${a.name} of the host ${h}: paths, filters and grouping at ${t.name} read its own`,
          params: { type: t.name, attribute: a.name, host: h, hidden: `${owner.name}.${a.name}` }, ...(positions[`type:${t.name}`] ?? {}) });
      }
  }
}

// Aspect: object literals become ordered lists (the order of keys is the display order).
function aspectOf(name, def) {
  const pairs = (o) => Object.entries(o ?? {});
  const nodes = {};
  for (const [t, n] of pairs(def.nodes)) {
    nodes[t] = {
      attributes: pairs(n.attributes).map(([label, path]) => ({ label, path })),
      subNodes: pairs(n.subNodes).map(([label, v]) => ({ label, path: v.path, folder: !!v.folder, ...(v.dropType ? { dropType: v.dropType } : {}) })),
      // a list of sources: the first present is read, writing goes to the first
      files: pairs(n.files).map(([name, path]) => {
        if (!Array.isArray(path)) return { name, path };
        if (path.length === 0) throw new CatError("aspect.empty_sources", "a file needs at least one source", { file: name });
        return { name, path: path[0], ...(path.length > 1 ? { fallback: path.slice(1) } : {}) };
      }),
      tabs: pairs(n.tabs).map(([label, v]) => ({ label, path: v.path, columns: pairs(v.columns).map(([l, p]) => ({ label: l, path: p })) })),
      // a page of the module (url) or an operation of the aspect's module run at the node (op)
      functions: pairs(n.functions).map(([fname, v]) => {
        if (!!v.url === !!v.op) throw new CatError("aspect.bad_function", "a function names either a url or an op", { aspect: name, function: fname });
        if (v.op && !(typeof v.op === "string" && v.op.split(":").length === 2))
          throw new CatError("aspect.foreign_function", "a function runs an operation of the aspect's own module (ns:op)", { aspect: name, function: fname, op: v.op });
        return v.op ? { name: fname, op: v.op } : { name: fname, url: v.url };
      }),
      filesFirst: !("subNodes" in n) || !("files" in n) || Object.keys(n).indexOf("files") < Object.keys(n).indexOf("subNodes"),
    };
  }
  // tabs of the group nodes: one record per grouping level, rows are the objects below the group
  const groupBy = def.entry.groupBy ?? [];
  const levels = def.entry.groupTabs ?? [];
  if (!Array.isArray(levels) || levels.length > groupBy.length)
    throw new CatError("aspect.bad_group_tabs", "groupTabs is a list with at most one entry per groupBy level", { aspect: name, levels: String(groupBy.length) });
  const isRecord = (x) => x !== null && typeof x === "object" && !Array.isArray(x);
  const groupTabs = levels.map((level, i) => {
    if (!isRecord(level))
      throw new CatError("aspect.bad_group_tabs", "each groupTabs level is a record of tabs ({} for a level without tabs)", { aspect: name, level: String(i + 1) });
    return pairs(level).map(([label, v]) => {
      if (!label.trim()) throw new CatError("aspect.bad_group_tabs", "a tab name must not be empty", { aspect: name });
      if (v !== undefined && !isRecord(v))
        throw new CatError("aspect.bad_group_tabs", "a tab is a record, optionally with columns", { aspect: name, tab: label });
      return { label, columns: pairs(v?.columns).map(([l, p]) => ({ label: l, path: p })) };
    });
  });
  if (def.icons !== undefined && (!isRecord(def.icons) || Object.values(def.icons).some((f) => typeof f !== "string")))
    throw new CatError("aspect.bad_icons", "icons maps type names (ns:Type) to icon files of the module (ui/icons/)", { aspect: name });
  const icons = def.icons && Object.keys(def.icons).length ? { icons: def.icons } : {};
  return { name, entry: { type: def.entry.type, groupBy, ...(def.entry.where ? { where: def.entry.where } : {}), ...(groupTabs.some((l) => l.length) ? { groupTabs } : {}) }, nodes, ...icons };
}

// The fields of every failure type (the interface base:Failure): each generated failure type
// carries them itself, so that failures of several processing types can hang on one object.
const FAILURE_FIELDS = [
  ["message", "string", true], ["tool", "string", false], ["toolVersion", "string", false], ["failedAt", "datetime", true],
  ["attempts", "int", true], ["final", "boolean", false], ["processingType", "string", true], ["context", "string", true],
  ["resolution", "string", false], ["resolvedAt", "datetime", false], ["resolvedBy", "string", false],
];
function failureAttributes() {
  return FAILURE_FIELDS.map(([name, kind, required]) => ({ name, vt: { kind }, required, list: false, indexed: false, unique: false }));
}

function valueType(tn, type, attr) {
  if (tn.kind === ts.SyntaxKind.StringKeyword) return { kind: "string" };
  if (tn.kind === ts.SyntaxKind.BooleanKeyword) return { kind: "boolean" };
  if (tn.kind === ts.SyntaxKind.NumberKeyword)
    throw new CatError("typecat.plain_number", "use Int or Decimal<P,S> instead of number", { type, attribute: attr });
  if (ts.isTypeReferenceNode(tn)) {
    const n = tn.typeName.getText();
    const a = tn.typeArguments ?? [];
    const num = (x) => Number(x.literal.text);
    switch (n) {
      case "Int": return { kind: "int" };
      case "Decimal": return { kind: "decimal", precision: num(a[0]), scale: num(a[1]) };
      case "Text": return { kind: "text", formats: literalStrings(a[0]) };
      case "LocalDate": return { kind: "date" };
      case "DateTime": return { kind: "datetime" };
      case "Time": return { kind: "time" };
      case "Duration": return { kind: "duration" };
      case "Enum": return { kind: "enum", values: literalStrings(a[0]) };
      case "Money": return { kind: "money" };
      case "Formatted": return { kind: "formatted", format: literalStrings(a[0])[0] };
      case "Recurrence": return { kind: "recurrence" };
      case "Struct": {
        if (!a[0] || !ts.isTypeLiteralNode(a[0])) throw new CatError("typecat.struct", "Struct<{...}> expected", { type, attribute: attr });
        const fields = a[0].members.filter(ts.isPropertySignature).map((p) => {
          const f = valueType(p.type, type, `${attr}.${p.name.getText()}`);
          if (f.kind === "struct") throw new CatError("typecat.struct_nested", "Struct fields must not be Struct", { type, attribute: attr });
          return { name: p.name.getText(), vt: f, required: !p.questionToken };
        });
        return { kind: "struct", fields };
      }
    }
  }
  throw new CatError("typecat.unknown_value_type", "unknown value type", { type, attribute: attr, text: tn.getText() });
}

/** The catalog split into the kernel's part and one part per module named in `names` (as a
 *  package's module.json holds it). */
export function splitCatalog(catalog, names) {
  const own = (n, x) => x.split(":")[0] === n;
  const theirs = (x) => names.some((n) => own(n, x));
  const parts = names.map((n) => ({
    format: catalog.format,
    modules: catalog.modules.filter((m) => m.name === n),
    types: catalog.types.filter((t) => own(n, t.name)),
    references: catalog.references.filter((r) => own(n, r.name)),
    textTypes: catalog.textTypes.filter((t) => own(n, t.name)),
  }));
  const base = {
    ...catalog,
    modules: catalog.modules.filter((m) => !names.includes(m.name)),
    types: catalog.types.filter((t) => !theirs(t.name)),
    references: catalog.references.filter((r) => !theirs(r.name)),
    textTypes: catalog.textTypes.filter((t) => !theirs(t.name)),
  };
  return { base, parts };
}

/** Check a catalog with the server's own checks, so typecat and the server agree: `server` is
 *  the binary (`--server`, `I3CM_SERVER`, else `i3cm-server` on the PATH). With the modules from
 *  outside the kernel's types known (`catalog.external`), it runs `i3cm-server module check` on
 *  their parts: the checks of the start on each part, the merge with the kernel's catalog and the
 *  model (not the modules' code, which a part does not carry). A server without that command, or
 *  a catalog without such modules, gets `i3cm-server catalog check` on the whole catalog (the
 *  model only). Without a server binary the check is skipped with a warning. */
export function serverCheck(catalog, server) {
  // `none`: the caller checks with the server's checker itself (the server's studio)
  if (server === "none") return [];
  const bin = server ?? "i3cm-server";
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "typecat-"));
  const skipped = () => [{ severity: "warning", source: "typecat", error_id: "typecat.server_check_skipped",
    description: "the server's catalog check did not run (set --server or I3CM_SERVER to the i3cm-server binary)", params: { server: bin } }];
  const parse = (out) => {
    const text = (out ?? "").trim();
    try { return JSON.parse(text); } catch { /* the last line, after anything else printed */ }
    try { return JSON.parse(text.split("\n").pop()); } catch { return null; }
  };
  try {
    let r = null, res = null;
    const names = catalog.external ?? [];
    if (names.length) {
      const { base, parts } = splitCatalog(catalog, names);
      const baseFile = path.join(tmp, "kernel-catalog.json");
      fs.writeFileSync(baseFile, JSON.stringify(base));
      const files = parts.map((p) => {
        const f = path.join(tmp, `${p.modules[0].name}.json`);
        fs.writeFileSync(f, JSON.stringify(p));
        return f;
      });
      r = spawnSync(bin, ["--catalog", baseFile, "module", "check", "--no-bundled", ...files], { encoding: "utf8", timeout: 120000 });
      if (r.error) return skipped();
      res = parse(r.stdout);
      // a server before `module check` refuses the subcommand; any other failure is reported
      if (!res && r.status === 2 && /unrecognized subcommand|unexpected argument/.test(r.stderr ?? "")) r = null;
    }
    if (!r) {
      const file = path.join(tmp, "catalog.json");
      fs.writeFileSync(file, JSON.stringify(catalog));
      r = spawnSync(bin, ["catalog", "check", file], { encoding: "utf8", timeout: 60000 });
      if (r.error) return skipped();
      res = parse(r.stdout);
    }
    if (res?.ok) return [];
    if (res && Array.isArray(res.errors) && res.errors.length)
      return res.errors.map((e) => ({ severity: "error", source: "server", error_id: e.error_id, description: e.description,
        params: { ...(e.params ?? {}), ...(e.module ? { module: e.module } : {}) } }));
    if (res && res.ok === false && res.error_id)
      return [{ severity: "error", source: "server", error_id: res.error_id, description: res.description, params: res.params ?? {} }];
    return [{ severity: "error", source: "server", error_id: "typecat.server_check_failed", description: "the server's catalog check gave no result", params: { status: String(r.status), stderr: (r.stderr ?? "").slice(0, 500) } }];
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

// CLI
if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith("typecat.mjs")) {
  const args = process.argv.slice(2);
  // `typecat check <dir> [--module <repo>]...`: collect all issues instead of stopping at the
  // first; prints {catalog, issues, positions} as JSON, exit 1 if there is an error.
  const checkMode = args[0] === "check";
  if (checkMode) args.shift();
  let out = null, uiOut = null, dir = null, server = process.env.I3CM_SERVER ?? null;
  const modules = modulesFromEnv();
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "--out") out = args[++i];
    else if (a === "--ui-out") uiOut = args[++i];
    else if (a === "--module") modules.push(args[++i]);
    else if (a === "--server") server = args[++i];
    else if (a.startsWith("--")) { console.error(`typecat: unknown option ${a}`); process.exit(2); }
    else dir = a;
  }
  dir ??= "types";
  if (checkMode) {
    const issues = [];
    let cat = null;
    try { cat = buildCatalog(dir, { modules, issues }); issues.push(...checkUi(cat), ...checkUiCode(cat), ...checkSelfService(cat), ...checkPlacementWarnings(cat), ...checkGrantsWithoutHuman(cat)); if (!issues.some((i) => i.severity === "error")) issues.push(...serverCheck(cat, server)); } catch (e) {
      if (e instanceof CatError) issues.push({ severity: "error", source: "typecat", error_id: e.id, description: e.message, params: e.params, ...(e.hint ? { hint: e.hint } : {}) });
      else issues.push({ severity: "error", source: "typecat", error_id: "typecat.internal", description: String(e?.message ?? e), params: {} });
    }
    const failed = issues.some((i) => i.severity === "error");
    // exitCode, not exit(): a piped stdout must be flushed completely
    process.stdout.write(JSON.stringify({ catalog: failed ? null : cat, issues, positions: cat?.positions ?? {} }) + "\n");
    process.exitCode = failed ? 1 : 0;
  } else {
  try {
    const cat = buildCatalog(dir, { modules });
    const json = JSON.stringify(cat, null, 2) + "\n";
    if (out) fs.writeFileSync(out, json); else process.stdout.write(json);
    if (out) console.error(`typecat: ${cat.modules.length} modules, ${cat.types.length} types, ${cat.references.length} references -> ${out}`);
    if (uiOut) console.error(`typecat: ui templates ${copyUi(cat, uiOut).join(", ") || "(none)"} -> ${uiOut}`);
  } catch (e) {
    if (e instanceof CatError) {
      console.error(JSON.stringify({ error_id: e.id, description: e.message, params: e.params, ...(e.hint ? { hint: e.hint } : {}) }, null, 2));
      process.exit(2);
    }
    throw e;
  }
  }
}

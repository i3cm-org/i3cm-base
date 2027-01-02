#!/usr/bin/env node
// Pack a module repo into a signed package for the i3cm installer.
//
// Usage: pack <typesDir> <moduleRepo> --wasm <component.wasm> --version <x.y.z> --out <dir>
//             [--module <repo | package | registry entry>]... [--key <ed25519 private key PEM file> | I3CM_SIGNING_KEY]
//   <out>/<name>-<version>.tar.gz   module.json (the module's part of the catalog; it names
//                                   <version>, else the version module.ts declares; with
//                                   i3cm/drones.json its section under `drones`), drones.json, module.wasm,
//                                   i18n/*.ftl, ui/*.html, ui/<name>/*.js (browser code, translated),
//                                   ui/<name>/icons/*.svg (the checked icons of i3cm/ui/icons/),
//                                   src/ (the sources under i3cm/), SHA256SUMS
//   <out>/<name>-<version>.tar.gz.sig   ed25519 signature over the SHA-256 of the package (hex)
//   <out>/<name>-<version>.json     registry entry: name, version, requires, sha256, file
//
// `keygen <dir>` writes signing.pem (private, keep secret) and signing.pub (hex public key).
//
// WIT: pack wit <kernelRepo> --out <dir>   the kernel's WIT interfaces as i3cm-wit-<version>.tar.gz
//   (wit/ as in the repo, PACKAGES, SHA256SUMS; reproducible) and its .sha256
//
// A module this one depends on may be given by its package or registry entry instead of a repo:
//   --module dms-0.4.2.tar.gz   or   --module dms-0.4.2.json
//
// Workers: pack worker <workerDir> --wasm <component.wasm> --out <dir> [--key <PEM>]
//   <out>/<name>-<version>.tar.gz   worker.json (from <workerDir>), worker.wasm, SHA256SUMS
//   <out>/<name>-<version>.tar.gz.sig   as for modules

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { buildCatalog, moduleRoot } from "./typecat.mjs";
import { compileUi } from "./ui.mjs";
import { readIcons } from "./icons.mjs";
import { parse as parseToml } from "smol-toml";

const sha256 = (b) => crypto.createHash("sha256").update(b).digest("hex");

// Minimal ustar writer: regular files only, names below 100 bytes.
function tar(entries) {
  const blocks = [];
  for (const [name, data] of entries) {
    const h = Buffer.alloc(512, 0);
    if (Buffer.byteLength(name, "utf8") > 99) throw new Error(`pack: file name longer than 99 bytes: ${name}`);
    h.write(name, 0, 100, "utf8");
    h.write("0000644\0", 100);
    h.write("0000000\0", 108);
    h.write("0000000\0", 116);
    h.write(data.length.toString(8).padStart(11, "0") + "\0", 124);
    h.write("00000000000\0", 136); // mtime 0: reproducible packages
    h.write("        ", 148);
    h.write("0", 156);
    h.write("ustar\0", 257);
    h.write("00", 263);
    let sum = 0;
    for (const b of h) sum += b;
    h.write(sum.toString(8).padStart(6, "0") + "\0 ", 148);
    blocks.push(h, data, Buffer.alloc((512 - (data.length % 512)) % 512, 0));
  }
  blocks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(blocks);
}

/** The part of a catalog that belongs to one module. */
export function modulePart(catalog, name) {
  const mod = catalog.modules.find((m) => m.name === name);
  if (!mod) throw new Error(`module ${name} not in catalog`);
  const own = (n) => n.split(":")[0] === name;
  return {
    format: catalog.format,
    modules: [mod],
    types: catalog.types.filter((t) => own(t.name)),
    references: catalog.references.filter((r) => own(r.name)),
    textTypes: catalog.textTypes.filter((t) => own(t.name)),
  };
}

// Git dependencies of a module's code (ops/): only the kernel repository, pinned to a commit or a
// tag. Anything else may not build on someone else's build host (a private repository over SSH, a
// moving branch), so `pack` warns with pack.foreign_dependency; it still packs.
export const KERNEL_GIT = "https://github.com/i3cm-org/i3cm-base";
const DEP_KINDS = ["dependencies", "dev-dependencies", "build-dependencies", "dev_dependencies", "build_dependencies"];

const isTable = (v) => v !== null && typeof v === "object" && !Array.isArray(v);

// [where, name, spec] for every dependency a manifest or cargo configuration declares: the
// dependency tables at the top, under [workspace] and [target.<cfg>], [patch.<source>],
// [replace], and the sources of a cargo configuration ([source.<name>] with `git`)
function declared(doc) {
  const out = [];
  const table = (where, t) => { if (isTable(t)) for (const [name, spec] of Object.entries(t)) out.push([where, name, spec]); };
  const level = (obj, prefix) => { if (isTable(obj)) for (const k of DEP_KINDS) table(prefix + k, obj[k]); };
  level(doc, "");
  level(doc.workspace, "workspace.");
  if (isTable(doc.target)) for (const [cfg, t] of Object.entries(doc.target)) level(t, `target.${cfg}.`);
  if (isTable(doc.patch)) for (const [src, t] of Object.entries(doc.patch)) table(`patch.${src}`, t);
  table("replace", doc.replace);
  if (isTable(doc.source)) for (const [name, spec] of Object.entries(doc.source)) out.push(["source", name, spec]);
  return out;
}

/**
 * The pack.foreign_dependency warnings for one Cargo.toml or cargo configuration (its text; `file`
 * names it). Read with a TOML parser; the line is where the git URL is written (null if not found).
 */
export function foreignDependencies(text, file = "ops/Cargo.toml") {
  const warn = (line, description, params) => ({
    severity: "warning", source: "pack", error_id: "pack.foreign_dependency", description: `${file}${line ? `:${line}` : ""}: ${description}`,
    hint: `depend on other repositories only through published crates; from ${KERNEL_GIT} pin a commit (rev = "<commit id>") or a tag (tag = "<tag>")`,
    file, line, params,
  });
  let doc;
  try { doc = parseToml(text); } catch (e) {
    return [warn(e.line ?? null, `not read as TOML, its dependencies are not checked: ${String(e.message ?? e).split("\n")[0]}`, {})];
  }
  const lines = text.split(/\r?\n/);
  const used = new Set();
  const lineOf = (name, git) => {
    const hits = lines.flatMap((l, i) => (l.includes(git) ? [i] : []));
    const i = hits.find((i) => !used.has(i) && lines[i].includes(name)) ?? hits.find((i) => !used.has(i)) ?? hits[0];
    if (i === undefined) return null;
    used.add(i);
    return i + 1;
  };
  const norm = (u) => u.trim().replace(/\/+$/, "").replace(/\.git$/, "").toLowerCase();
  const warnings = [];
  for (const [where, name, spec] of declared(doc)) {
    if (!isTable(spec) || typeof spec.git !== "string") continue;
    const kernel = norm(spec.git) === KERNEL_GIT.toLowerCase();
    const pinned = (typeof spec.rev === "string" && /^[0-9a-f]{7,64}$/i.test(spec.rev)) || (typeof spec.tag === "string" && spec.tag !== "");
    if (kernel && pinned) continue;
    const why = !kernel
      ? `git ${spec.git} is not ${KERNEL_GIT}`
      : typeof spec.branch === "string" ? `follows the branch ${spec.branch}, not a fixed rev or tag`
      : typeof spec.rev === "string" ? `rev ${spec.rev} is no commit id`
      : "names no fixed rev or tag";
    const what = where === "source" ? `source ${name}` : `dependency ${name}`;
    warnings.push(warn(lineOf(name, spec.git), `${what}: ${why}`, { dependency: name, table: where, git: spec.git }));
  }
  return warnings;
}

/**
 * The pack.foreign_dependency warnings for a module repo: every Cargo.toml under <repo>/ops and the
 * cargo configurations there (.cargo/config.toml, .cargo/config), directories named target or
 * node_modules and other hidden directories skipped; the repo's own Cargo.toml if it declares a
 * workspace, and <repo>/.cargo/config(.toml). Symbolic links are followed only within the repo.
 */
export function opsDependencyWarnings(repo) {
  const root = fs.realpathSync(path.resolve(repo));
  const ops = path.join(root, "ops");
  const warnings = [];
  const seen = new Set();
  const inside = (p) => { try { const r = fs.realpathSync(p); return r === root || r.startsWith(root + path.sep) ? r : null; } catch { return null; } };
  const scan = (p) => {
    const r = inside(p);
    if (!r || seen.has(r) || !fs.statSync(r).isFile()) return;
    seen.add(r);
    warnings.push(...foreignDependencies(fs.readFileSync(r, "utf8"), path.relative(root, p).split(path.sep).join("/")));
  };
  const configs = (dir) => { for (const f of ["config.toml", "config"]) if (fs.existsSync(path.join(dir, ".cargo", f))) scan(path.join(dir, ".cargo", f)); };
  const walk = (d) => {
    const r = inside(d);
    if (!r || seen.has(r)) return;
    seen.add(r);
    configs(d);
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (e.name.startsWith(".") || e.name === "target" || e.name === "node_modules") continue;
      const p = path.join(d, e.name);
      const dir = e.isDirectory() || (e.isSymbolicLink() && inside(p) && fs.statSync(p).isDirectory());
      if (dir) walk(p);
      else if (e.name === "Cargo.toml") scan(p);
    }
  };
  if (fs.existsSync(ops) && fs.statSync(ops).isDirectory()) walk(ops);
  const top = path.join(root, "Cargo.toml");
  if (fs.existsSync(top)) {
    let doc = null;
    try { doc = parseToml(fs.readFileSync(top, "utf8")); } catch { /* not a workspace we can read */ }
    if (doc && isTable(doc.workspace)) scan(top);
  }
  configs(root);
  return warnings;
}

export function pack({ typesDir, repo, wasm, version, out, modules = [], keyPem }) {
  const root = moduleRoot(repo);
  // warnings go with the result, never into the registry entry
  const warnings = fs.existsSync(repo) && fs.statSync(repo).isDirectory() ? opsDependencyWarnings(repo) : [];
  const cat = buildCatalog(typesDir, { modules: [...modules, repo] });
  const name = /name\s*:\s*["']([\w-]+)["']/.exec(fs.readFileSync(path.join(root, "module.ts"), "utf8"))[1];
  const part = modulePart(cat, name);
  // module.json names the package's version: --version when given, else the one module.ts
  // declares. The kernel takes a module's version from module.json only and refuses a package
  // file named for another version, so file name, registry entry and module.json always agree
  const declared = part.modules[0].version;
  version ??= declared ?? "0.0.0";
  if (declared != null && declared !== version) {
    warnings.push({
      severity: "warning", source: "pack", error_id: "pack.version_differs", file: "i3cm/module.ts", line: null, params: { declared, version },
      description: `module.ts declares the version ${declared}, the package is built as ${version}; module.json names ${version}`,
      hint: "set module.version in module.ts to the version you release",
    });
  }
  part.modules[0] = { ...part.modules[0], version };
  // drone forms (i3cm/drones.json): carried as the package's drones.json and, the same section,
  // in module.json under `drones`; the kernel checks both against the drone manifest schema
  const dronesFile = path.join(root, "drones.json");
  let drones = null;
  if (fs.existsSync(dronesFile)) {
    drones = fs.readFileSync(dronesFile);
    part.modules[0] = { ...part.modules[0], drones: JSON.parse(drones.toString("utf8")) };
  }
  const entries = [["module.json", Buffer.from(JSON.stringify(part, null, 1))]];
  if (drones) entries.push(["drones.json", drones]);
  if (wasm) entries.push(["module.wasm", fs.readFileSync(wasm)]);
  const i18n = path.join(root, "i18n");
  if (fs.existsSync(i18n)) for (const f of fs.readdirSync(i18n).sort()) entries.push([`i18n/${f}`, fs.readFileSync(path.join(i18n, f))]);
  // ui: the template (ui/<name>.html) as it is, browser code translated per file into ui/<name>/
  const ui = path.join(root, "ui");
  if (fs.existsSync(ui)) {
    // only the module's own template: a package never carries another module's
    const foreign = fs.readdirSync(ui).filter((f) => f.endsWith(".html") && f !== `${name}.html`);
    if (foreign.length) throw new Error(`pack: ${foreign.map((f) => `i3cm/ui/${f}`).join(", ")}: the only template of module ${name} is i3cm/ui/${name}.html`);
    if (fs.existsSync(path.join(ui, `${name}.html`))) entries.push([`ui/${name}.html`, fs.readFileSync(path.join(ui, `${name}.html`))]);
    const { files, issues } = compileUi(name, ui);
    if (issues.length) throw new Error(`pack: ${issues.map((i) => `${i.file}:${i.line}: ${i.error_id}: ${i.description}`).join("; ")}`);
    for (const [rel, data] of files) entries.push([`ui/${name}/${rel}`, data]);
    // icons: ui/icons/*.svg as checked, served under /v1/ui/modules/<name>/icons/; nothing else there
    const icons = readIcons(ui);
    const bad = icons.issues.filter((i) => i.severity === "error");
    if (bad.length) throw new Error(`pack: ${bad.map((i) => `${i.file}:${i.line}: ${i.error_id}: ${i.description}`).join("; ")}`);
    for (const [f, text] of Object.entries(icons.icons)) entries.push([`ui/${name}/icons/${f}`, Buffer.from(text, "utf8")]);
  }
  // the module's sources (i3cm/), so that tools can check modules that depend on it (studio)
  const walk = (d, rel) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (e.name.startsWith(".") || e.name === "node_modules") continue;
      if (e.isDirectory()) walk(path.join(d, e.name), `${rel}${e.name}/`);
      else entries.push([`src/${rel}${e.name}`, fs.readFileSync(path.join(d, e.name))]);
    }
  };
  walk(root, "");
  entries.push(["SHA256SUMS", Buffer.from(entries.map(([n, d]) => `${sha256(d)}  ${n}\n`).join(""))]);
  const pkg = zlib.gzipSync(tar(entries), { level: 9 });
  fs.mkdirSync(out, { recursive: true });
  const file = `${name}-${version}.tar.gz`;
  fs.writeFileSync(path.join(out, file), pkg);
  const digest = sha256(pkg);
  if (keyPem) {
    const sig = crypto.sign(null, Buffer.from(digest, "hex"), crypto.createPrivateKey(keyPem));
    fs.writeFileSync(path.join(out, `${file}.sig`), sig.toString("hex") + "\n");
  }
  const entry = { name, version, requires: part.modules[0].requires, sha256: digest, file };
  fs.writeFileSync(path.join(out, `${name}-${version}.json`), JSON.stringify(entry, null, 1) + "\n");
  return { ...entry, warnings };
}

function writePackage(out, file, entries, keyPem) {
  entries.push(["SHA256SUMS", Buffer.from(entries.map(([n, d]) => `${sha256(d)}  ${n}\n`).join(""))]);
  const pkg = zlib.gzipSync(tar(entries), { level: 9 });
  fs.mkdirSync(out, { recursive: true });
  fs.writeFileSync(path.join(out, file), pkg);
  const digest = sha256(pkg);
  if (keyPem) {
    const sig = crypto.sign(null, Buffer.from(digest, "hex"), crypto.createPrivateKey(keyPem));
    fs.writeFileSync(path.join(out, `${file}.sig`), sig.toString("hex") + "\n");
  }
  return digest;
}

/** Pack a worker: its manifest (worker.json) and component. */
export function packWorker({ dir, wasm, out, keyPem }) {
  const manifestBytes = fs.readFileSync(path.join(dir, "worker.json"));
  const m = JSON.parse(manifestBytes.toString("utf8"));
  for (const k of ["name", "version", "world"]) if (typeof m[k] !== "string" || !m[k]) throw new Error(`pack worker: worker.json needs "${k}"`);
  if (!/^[a-z0-9][a-z0-9-]{0,63}$/.test(m.name)) throw new Error(`pack worker: name ${m.name}: lower-case letters, digits, hyphens`);
  if (!/^[A-Za-z0-9.+-]{1,64}$/.test(m.version)) throw new Error(`pack worker: version ${m.version}: like 1.2.3`);
  for (const k of ["tools", "inputs"]) if (m[k] !== undefined && !(Array.isArray(m[k]) && m[k].every((x) => typeof x === "string" && x))) throw new Error(`pack worker: "${k}" is a list of names`);
  // the same rules as the kernel's manifest check, so a bad name fails here and not at install
  for (const t of m.tools ?? []) if (!/^[A-Za-z0-9._-]{1,64}$/.test(t)) throw new Error(`pack worker: tool ${t}: letters, digits, "-", "_" and "."`);
  for (const i of m.inputs ?? []) if (!/^[a-z][A-Za-z0-9_.:-]{0,99}$/.test(i) || (i.match(/:/g) ?? []).length > 1) throw new Error(`pack worker: input ${i}: "content" or the name of a text`);
  const extra = Object.keys(m).filter((k) => !["name", "version", "world", "description", "tools", "inputs"].includes(k));
  if (extra.length) throw new Error(`pack worker: unknown fields in worker.json: ${extra.join(", ")}`);
  if (!wasm) throw new Error("pack worker: --wasm <component.wasm> is required");
  const file = `${m.name}-${m.version}.tar.gz`;
  const digest = writePackage(out, file, [["worker.json", manifestBytes], ["worker.wasm", fs.readFileSync(wasm)]], keyPem);
  return { worker: m.name, version: m.version, world: m.world, tools: m.tools ?? [], sha256: digest, file };
}

export function keygen(dir) {
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "signing.pem"), privateKey.export({ type: "pkcs8", format: "pem" }), { mode: 0o600 });
  const raw = publicKey.export({ type: "spki", format: "der" }).subarray(-32);
  fs.writeFileSync(path.join(dir, "signing.pub"), raw.toString("hex") + "\n");
  return raw.toString("hex");
}

// The WIT interfaces of this kernel version as one package for module repos to pin (by tag and
// SHA-256) instead of copying them: `pack wit <kernelRepo> --out <dir>` writes
// <dir>/i3cm-wit-<version>.tar.gz (wit/ as in the kernel repo, PACKAGES, SHA256SUMS; files sorted,
// mtime 0, so the same tag always gives the same bytes) and <dir>/i3cm-wit-<version>.tar.gz.sha256.
export function packWit({ repo, out }) {
  const root = path.resolve(repo);
  const cargo = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8");
  // the version line of the [workspace.package] section
  let section = null, version = null;
  for (const line of cargo.split("\n")) {
    const h = /^\s*\[([^\]]+)\]\s*$/.exec(line);
    if (h) { section = h[1].trim(); continue; }
    const v = /^\s*version\s*=\s*"([^"]+)"/.exec(line);
    if (v && section === "workspace.package") { version = v[1]; break; }
  }
  if (!version || !/^[0-9A-Za-z.+-]+$/.test(version)) throw new Error("pack wit: no usable [workspace.package] version in Cargo.toml");
  const entries = [];
  const walk = (d, rel) => {
    // code-point order: the same on every machine and locale
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))) {
      if (e.name.startsWith(".")) continue;
      if (e.isDirectory()) walk(path.join(d, e.name), `${rel}${e.name}/`);
      else if (e.name.endsWith(".wit")) entries.push([`wit/${rel}${e.name}`, fs.readFileSync(path.join(d, e.name))]);
    }
  };
  walk(path.join(root, "wit"), "");
  if (!entries.length) throw new Error("pack wit: no .wit files under wit/");
  // the packages it holds: `<package id>  <file>` (e.g. i3cm:module@0.7.0  wit/module.wit)
  const packages = entries.map(([n, d]) => [/^\s*package\s+([\w:.@-]+)\s*;/m.exec(d.toString("utf8"))?.[1], n]).filter(([p]) => p);
  entries.push(["PACKAGES", Buffer.from(packages.map(([p, n]) => `${p}  ${n}\n`).join(""))]);
  entries.push(["SHA256SUMS", Buffer.from(entries.map(([n, d]) => `${sha256(d)}  ${n}\n`).join(""))]);
  const pkg = zlib.gzipSync(tar(entries), { level: 9 });
  fs.mkdirSync(out, { recursive: true });
  const file = `i3cm-wit-${version}.tar.gz`;
  fs.writeFileSync(path.join(out, file), pkg);
  const digest = sha256(pkg);
  fs.writeFileSync(path.join(out, `${file}.sha256`), `${digest}  ${file}\n`);
  return { version, file, sha256: digest, packages: packages.map(([p]) => p) };
}

if (process.argv[1]?.endsWith("pack.mjs")) {
  const a = process.argv.slice(2);
  if (a[0] === "keygen") {
    console.log(keygen(a[1] ?? "."));
  } else if (a[0] === "wit") {
    let repo = ".", out = "dist";
    for (let i = 1; i < a.length; i++) {
      if (a[i] === "--out") { out = a[++i]; if (!out) { console.error("pack wit: --out needs a directory"); process.exit(2); } }
      else if (a[i].startsWith("--")) { console.error(`pack wit: unknown option ${a[i]}`); process.exit(2); }
      else repo = a[i];
    }
    try {
      console.log(JSON.stringify(packWit({ repo, out })));
    } catch (e) { console.error(String(e.message ?? e)); process.exit(1); }
  } else if (a[0] === "worker") {
    const opt = (k) => { const i = a.indexOf(k); return i >= 0 ? a[i + 1] : undefined; };
    const known = new Set(["--wasm", "--out", "--key"]);
    for (let i = 2; i < a.length; i += 2) if (!known.has(a[i])) { console.error(`pack worker: unknown option ${a[i]}`); process.exit(2); }
    const keyFile = opt("--key");
    const keyPem = keyFile ? fs.readFileSync(keyFile, "utf8") : process.env.I3CM_SIGNING_KEY;
    try {
      console.log(JSON.stringify(packWorker({ dir: a[1], wasm: opt("--wasm"), out: opt("--out") ?? ".", keyPem })));
    } catch (e) { console.error(String(e.message ?? e)); process.exit(1); }
  } else {
    const opt = (k) => { const i = a.indexOf(k); return i >= 0 ? a[i + 1] : undefined; };
    const modules = a.flatMap((x, i) => (x === "--module" ? [a[i + 1]] : []));
    const keyFile = opt("--key");
    const keyPem = keyFile ? fs.readFileSync(keyFile, "utf8") : process.env.I3CM_SIGNING_KEY;
    const known = new Set(["--wasm", "--version", "--out", "--module", "--key"]);
    for (let i = 2; i < a.length; i += 2) if (!known.has(a[i])) { console.error(`pack: unknown option ${a[i]}`); process.exit(2); }
    const e = pack({ typesDir: a[0], repo: a[1], wasm: opt("--wasm"), version: opt("--version") ?? undefined, out: opt("--out") ?? ".", modules, keyPem });
    for (const w of e.warnings) {
      console.error(`pack: warning ${w.error_id}: ${w.description} (${w.hint})`);
      // in a GitHub workflow also as an annotation (on stderr: stdout stays the result)
      if (process.env.GITHUB_ACTIONS === "true") console.error(`::warning file=${w.file}${w.line ? `,line=${w.line}` : ""}::${w.error_id}: ${w.description}`);
    }
    console.log(JSON.stringify(e));
  }
}

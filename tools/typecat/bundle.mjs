#!/usr/bin/env node
// Bundle published module packages into the kernel image. For each entry of the lock file
// (deploy/modules.lock.json: [{ "name", "version", "sha256", "url" }]) the package is fetched, its
// SHA-256 must be the one the entry names and every file must match the package's SHA256SUMS; then
// it is unpacked into the layout the server loads as bundled modules (I3CM_BUNDLED_MODULES):
//   <name>.json          the module's part of the catalog (module.json of the package)
//   <name>.wasm          its code (module.wasm), if it has any
//   ui/<name>.html, ui/<name>/…   its templates and translated browser code
//   src/<name>/i3cm/…    its sources (src/ of the package), for checks of modules built on it
// Any mismatch stops the build: a wrong checksum, a package holding another module or another
// version, browser files outside the module's own places, a name already present in the output
// directory (a module kept in the repository under the same name).
//
// Usage: node tools/typecat/bundle.mjs <lock.json> --out <dir> [--cache <dir>]
//   --cache <dir>   packages are looked up there as <name>-<version>.tar.gz before they are
//                   fetched, and fetched ones are kept there; a package from the cache is checked
//                   like a fetched one

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";
import { untar } from "./deps.mjs";

const sha256 = (b) => crypto.createHash("sha256").update(b).digest("hex");
const MAX_PACKAGE = 256 << 20;

export class BundleError extends Error {
  constructor(message) {
    super(message);
    this.name = "BundleError";
  }
}

const NAME = /^[A-Za-z][A-Za-z0-9_-]*$/;
const VERSION = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/;

/** The entries of a lock file, checked: a JSON array of { name, version, sha256, url }. */
export function readLock(text) {
  let lock;
  try { lock = JSON.parse(text); } catch (e) { throw new BundleError(`the lock file is not JSON: ${e.message}`); }
  if (!Array.isArray(lock)) throw new BundleError("the lock file holds an array of { name, version, sha256, url }");
  const seen = new Set();
  for (const [i, e] of lock.entries()) {
    const at = `entry ${i + 1}`;
    if (!e || typeof e !== "object" || Array.isArray(e)) throw new BundleError(`${at}: an object { name, version, sha256, url }`);
    const extra = Object.keys(e).filter((k) => !["name", "version", "sha256", "url"].includes(k));
    if (extra.length) throw new BundleError(`${at}: unknown fields ${extra.join(", ")}`);
    if (typeof e.name !== "string" || !NAME.test(e.name) || e.name === "base") throw new BundleError(`${at}: name is a module name (a letter, then letters, digits, _ or -), never base`);
    if (typeof e.version !== "string" || !VERSION.test(e.version)) throw new BundleError(`${at} (${e.name}): version is MAJOR.MINOR.PATCH with an optional pre-release`);
    if (typeof e.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(e.sha256)) throw new BundleError(`${at} (${e.name}): sha256 is the package's SHA-256 in 64 lower-case hex digits`);
    if (typeof e.url !== "string" || !/^https:\/\/[^\s]+$/.test(e.url)) throw new BundleError(`${at} (${e.name}): url is an https URL of the package`);
    if (seen.has(e.name)) throw new BundleError(`${at}: the module ${e.name} is named twice`);
    seen.add(e.name);
  }
  return lock;
}

/** The package of an entry: from the cache, else fetched (and kept in the cache). */
async function packageOf(entry, cache) {
  const file = cache ? path.join(cache, `${entry.name}-${entry.version}.tar.gz`) : null;
  if (file && fs.existsSync(file)) return fs.readFileSync(file);
  let res;
  try { res = await fetch(entry.url, { redirect: "follow" }); } catch (e) { throw new BundleError(`${entry.name}: cannot fetch ${entry.url}: ${e.cause?.message ?? e.message}`); }
  if (!res.ok) throw new BundleError(`${entry.name}: fetching ${entry.url} answered ${res.status}`);
  const buf = Buffer.from(await res.arrayBuffer());
  if (buf.length > MAX_PACKAGE) throw new BundleError(`${entry.name}: the package is larger than ${MAX_PACKAGE} bytes`);
  if (file) { fs.mkdirSync(cache, { recursive: true }); fs.writeFileSync(file, buf); }
  return buf;
}

// a relative path that stays below its directory; browser files never start a part with a dot
// (the server serves no such name)
const safe = (rel, dots = false) => rel && !rel.includes("\\") && !rel.split("/").some((x) => x === "" || x === "." || x === ".." || (!dots && x.startsWith(".")));

/** The files of one checked package in the bundled layout: [[path below the output directory, data]]. */
export function unpack(entry, gz) {
  const digest = sha256(gz);
  if (digest !== entry.sha256) throw new BundleError(`${entry.name}: the package has SHA-256 ${digest}, the lock file names ${entry.sha256}`);
  let files;
  try { files = untar(zlib.gunzipSync(gz, { maxOutputLength: 512 << 20 })); } catch (e) { throw new BundleError(`${entry.name}: cannot unpack the package: ${e.message}`); }
  const sums = files.find(([n]) => n === "SHA256SUMS");
  if (!sums) throw new BundleError(`${entry.name}: the package has no SHA256SUMS`);
  const listed = new Map(sums[1].toString("utf8").split("\n").filter(Boolean).map((l) => { const [h, ...n] = l.split("  "); return [n.join("  "), h]; }));
  for (const [n, d] of files) if (n !== "SHA256SUMS" && listed.get(n) !== sha256(d)) throw new BundleError(`${entry.name}: ${n} does not match the package's SHA256SUMS`);
  for (const n of listed.keys()) if (!files.some(([f]) => f === n)) throw new BundleError(`${entry.name}: ${n} is listed in SHA256SUMS but missing`);
  const get = (n) => files.find(([f]) => f === n)?.[1];
  const json = get("module.json");
  if (!json) throw new BundleError(`${entry.name}: the package has no module.json`);
  let part;
  try { part = JSON.parse(json.toString("utf8")); } catch (e) { throw new BundleError(`${entry.name}: module.json is not JSON: ${e.message}`); }
  const mods = part.modules ?? [];
  if (mods.length !== 1 || mods[0].name !== entry.name) throw new BundleError(`${entry.name}: the package holds the module ${mods.map((m) => m.name).join(", ") || "(none)"}, not ${entry.name}`);
  if (mods[0].version != null && mods[0].version !== entry.version) throw new BundleError(`${entry.name}: the package is version ${mods[0].version}, the lock file names ${entry.version}`);
  const out = [[`${entry.name}.json`, json]];
  const wasm = get("module.wasm");
  if (wasm) out.push([`${entry.name}.wasm`, wasm]);
  for (const [n, d] of files) {
    if (n.startsWith("ui/")) {
      const own = n === `ui/${entry.name}.html` || n.startsWith(`ui/${entry.name}/`);
      if (!own || !safe(n.slice(3))) throw new BundleError(`${entry.name}: ${n} lies outside the module's own places (ui/${entry.name}.html, ui/${entry.name}/…)`);
      out.push([n, d]);
    } else if (n.startsWith("src/")) {
      if (!safe(n.slice(4), true)) throw new BundleError(`${entry.name}: the file name ${n} leaves its directory`);
      out.push([`src/${entry.name}/i3cm/${n.slice(4)}`, d]);
    }
  }
  return out;
}

/** Bundle every entry of the lock file into `out`; returns one line per module. */
export async function bundle(lockFile, out, cache = null) {
  const lock = readLock(fs.readFileSync(lockFile, "utf8"));
  fs.mkdirSync(out, { recursive: true });
  const unpacked = [];
  // everything is checked before anything is written
  for (const entry of lock) {
    if (fs.existsSync(path.join(out, `${entry.name}.json`))) throw new BundleError(`${entry.name}: the output directory already holds a module of this name; keep it in one place only`);
    unpacked.push([entry, unpack(entry, await packageOf(entry, cache))]);
  }
  const lines = [];
  for (const [entry, files] of unpacked) {
    for (const [rel, data] of files) {
      fs.mkdirSync(path.dirname(path.join(out, rel)), { recursive: true });
      fs.writeFileSync(path.join(out, rel), data);
    }
    lines.push(`${entry.name} ${entry.version}${files.some(([f]) => f.endsWith(".wasm")) ? " (with code)" : ""}`);
  }
  return lines;
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url))) {
  const args = process.argv.slice(2);
  const opt = (k) => { const i = args.indexOf(k); if (i < 0) return null; const v = args[i + 1]; args.splice(i, 2); return v; };
  const out = opt("--out");
  const cache = opt("--cache");
  if (args.length !== 1 || !out) {
    console.error("usage: bundle.mjs <lock.json> --out <dir> [--cache <dir>]");
    process.exit(2);
  }
  try {
    for (const l of await bundle(args[0], out, cache)) console.log(`bundled ${l}`);
  } catch (e) {
    console.error(`bundle: ${e.message}`);
    process.exit(1);
  }
}

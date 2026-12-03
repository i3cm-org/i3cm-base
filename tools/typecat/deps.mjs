// A module that another module depends on, taken from its published package instead of a checkout
// of its repo: `--module <name>-<version>.tar.gz` (the package `pack` writes) or
// `--module <name>-<version>.json` (its registry entry, which names the package and its SHA-256).
// The package's sources (src/, the module's i3cm/ directory) are unpacked for each run into a new
// private directory (mkdtemp, mode 0700) after every file matched SHA256SUMS: nothing is reused
// that another user or process could have put there.

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

const sha256 = (b) => crypto.createHash("sha256").update(b).digest("hex");

class DepError extends Error {
  constructor(id, message, params = {}) {
    super(message);
    this.id = id;
    this.params = params;
  }
}

/** The regular files of a ustar archive: [name, data]. */
export function untar(buf) {
  const out = [];
  for (let at = 0; at + 512 <= buf.length; ) {
    const h = buf.subarray(at, at + 512);
    if (h.every((b) => b === 0)) break;
    const field = (o, n) => h.subarray(o, o + n).toString("utf8").replace(/\0.*$/s, "");
    const prefix = field(345, 155);
    const name = (prefix ? `${prefix}/` : "") + field(0, 100);
    const size = parseInt(field(124, 12).trim() || "0", 8);
    const type = String.fromCharCode(h[156] || 48);
    if (!Number.isFinite(size) || size < 0 || at + 512 + size > buf.length) throw new DepError("typecat.bad_package", "the package is not a complete tar archive");
    if (type === "0" || type === "\0") out.push([name, buf.subarray(at + 512, at + 512 + size)]);
    else if (type !== "5") throw new DepError("typecat.bad_package", "the package holds an entry that is no file or directory", { entry: name, type });
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return out;
}

/** True if `p` names a published package or its registry entry rather than a repo. */
export function isPublished(p) {
  return /\.tar\.gz$/.test(p) || /\.json$/.test(p);
}

/** The directory holding the module's sources (with module.ts) unpacked from a package. */
export function unpackModule(p) {
  let file = path.resolve(p);
  let want = null;
  if (file.endsWith(".json")) {
    let entry;
    try { entry = JSON.parse(fs.readFileSync(file, "utf8")); } catch (e) { throw new DepError("typecat.bad_package", `cannot read the registry entry: ${e.message}`, { path: file }); }
    if (typeof entry.file !== "string" || typeof entry.sha256 !== "string") throw new DepError("typecat.bad_package", "a registry entry names its package (file) and its sha256", { path: file });
    want = entry.sha256.toLowerCase();
    file = path.resolve(path.dirname(file), entry.file);
  }
  let gz;
  try { gz = fs.readFileSync(file); } catch { throw new DepError("typecat.bad_package", "package not found", { path: file }); }
  const digest = sha256(gz);
  if (want && want !== digest) throw new DepError("typecat.package_checksum", "the package does not have the SHA-256 its registry entry names", { path: file, want, got: digest });
  let files;
  try { files = untar(zlib.gunzipSync(gz, { maxOutputLength: 512 << 20 })); } catch (e) { throw e instanceof DepError ? e : new DepError("typecat.bad_package", `cannot unpack the package: ${e.message}`, { path: file }); }
  const sums = files.find(([n]) => n === "SHA256SUMS");
  if (!sums) throw new DepError("typecat.bad_package", "the package has no SHA256SUMS", { path: file });
  const listed = new Map(sums[1].toString("utf8").split("\n").filter(Boolean).map((l) => { const [h, ...n] = l.split("  "); return [n.join("  "), h]; }));
  for (const [n, d] of files) {
    if (n === "SHA256SUMS") continue;
    if (listed.get(n) !== sha256(d)) throw new DepError("typecat.package_checksum", "a file of the package does not match its SHA256SUMS", { path: file, file: n });
  }
  for (const n of listed.keys()) {
    if (!files.some(([f]) => f === n)) throw new DepError("typecat.package_checksum", "a file SHA256SUMS lists is missing from the package", { path: file, file: n });
  }
  const src = files.filter(([n]) => n.startsWith("src/"));
  if (!src.some(([n]) => n === "src/module.ts")) throw new DepError("typecat.bad_package", "the package holds no sources (src/module.ts): pack it with this version of pack", { path: file });
  // every name checked before anything is written
  for (const [n] of src) {
    const rel = n.slice(4);
    if (!rel || rel.includes("\\") || rel.split("/").some((x) => x === ".." || x === "" || x === ".")) throw new DepError("typecat.bad_package", "a file name in the package leaves its directory", { path: file, file: n });
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `i3cm-module-${digest.slice(0, 12)}-`));
  for (const [n, d] of src) {
    const rel = n.slice(4);
    if (!rel || rel.split("/").some((x) => x === ".." || x === "" || x === ".")) throw new DepError("typecat.bad_package", "a file name in the package leaves its directory", { path: file, file: n });
    try {
      fs.mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true });
      fs.writeFileSync(path.join(dir, rel), d, { flag: "wx" });
    } catch (e) {
      throw new DepError("typecat.bad_package", `cannot unpack ${n}: ${e.code ?? e.message}`, { path: file, file: n });
    }
  }
  return dir;
}

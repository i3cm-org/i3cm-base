// The answer of a module operation as the frame shows it (<base-action>). Operations answer any JSON;
// these fields have a meaning for the frame, everything else is shown as details:
//   message      text for the person (or messageKey: a key of the module's texts, with messageArgs)
//   files        [{ object, name? }]                        the content of an object to download
//                [{ object, text, name? }]                  a text of an object (text type, e.g. dms:mdplain)
//                [{ name, mediaType?, base64 }]             small bytes in the answer itself
//   open         an object id the person may open next
// Only paths of the frame's API are built (ids are encoded); nothing here fetches.

const MAX_INLINE = 1024 * 1024;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const TEXT_EXT = { md: ".md", mdplain: ".md", html: ".html", txt: ".txt", plain: ".txt" };

/** A file name safe to save: no paths, control or reserved characters, no leading dots; at most 200 characters. */
export function sanitizeName(name, fallback = "download") {
  // control characters, and direction marks and overrides that can disguise an extension
  let n = String(name ?? "").replace(/[\u0000-\u001f\u007f\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "").replace(/[\\/:*?"<>|]/g, "_").trim();
  n = n.replace(/^\.+/, "").replace(/[. ]+$/, "").slice(0, 200);
  return n || fallback;
}

/**
 * The answer of an operation from its body text: JSON, else the text itself; an empty body is
 * an empty answer (`{}`, shown as "Done."), and a body that could not be read (null) is none.
 */
export function answerOf(text) {
  if (text == null) return null;
  if (!text.trim()) return {};
  try { return JSON.parse(text); } catch { return text; }
}

/**
 * What an order or operation wrote, from `_written` of its answer (the server fills it, as far as
 * the caller may read): `{created, updated, deleted, linked, unlinked, hidden, truncated}`, ids as
 * lower-case strings; null when the answer carries none or one not shaped as expected (then
 * nothing is known about what changed).
 */
export function writtenOf(answer) {
  const w = answer && typeof answer === "object" && !Array.isArray(answer) ? answer._written : null;
  if (!w || typeof w !== "object" || Array.isArray(w)) return null;
  const lists = ["created", "updated", "deleted", "linked", "unlinked"];
  if (lists.some((k) => w[k] != null && (!Array.isArray(w[k]) || w[k].some((v) => typeof v !== "string")))) return null;
  if (w.hidden != null && !Number.isSafeInteger(w.hidden)) return null;
  const out = Object.fromEntries(lists.map((k) => [k, (w[k] ?? []).map((v) => v.toLowerCase())]));
  return { ...out, hidden: w.hidden > 0 ? w.hidden : 0, truncated: w.truncated === true };
}

/**
 * What to show again after an operation, from what it wrote:
 *   written   writtenOf(answer), or null when the server named nothing (then: the node, as before)
 *   currentId the object shown (null for a node without object)
 *   items     the tree items whose children are loaded: [{key, id, childIds, current, parentKey}]
 *             (current: the entry of the node the operation ran on)
 * Returns `{node, reload}`: whether the node shown is read again, and the keys of the tree items
 * whose children are matched again.
 *
 * The node shown is read again whenever something was written: what it shows (its children, tabs,
 * grids, referenced values) is not known here. An answer that wrote nothing shows nothing again.
 * In the tree, after any write: the entries that list an updated or deleted object, the entries
 * without an object (views and aspect roots, whose members may have changed), and the entry of
 * the node the operation ran on when its object or something not named by id changed; and the
 * entries above those, whose counts may have changed (always above an entry without an object;
 * above the others after a delete or a change not named by id).
 */
export function refreshPlan(written, currentId, items = []) {
  if (!written) return { node: true, reload: [] };
  const low = (v) => (v == null ? null : String(v).toLowerCase());
  const cur = low(currentId);
  const changed = new Set([...written.updated, ...written.deleted]);
  const below = written.created.length > 0 || written.linked.length > 0 || written.unlinked.length > 0 || written.hidden > 0 || written.truncated;
  const any = below || changed.size > 0;
  const own = cur != null && (changed.has(cur) || written.created.includes(cur));
  const mine = (it) => it.current || (cur != null && low(it.id) === cur);
  const picked = !any ? [] : items.filter((it) => (it.childIds ?? []).some((id) => changed.has(low(id)))
    || it.id == null
    || (mine(it) && (below || own)));
  // objects made or deleted change the count an entry shows: the entry above it lists that count
  // (and a view's count may change on any write: the entry above a view is matched always)
  const counts = picked.filter((it) => below || written.deleted.length > 0 || it.id == null).map((it) => it.parentKey).filter((k) => k != null);
  const reload = [...new Set([...picked.map((it) => it.key), ...counts])];
  return { node: any, reload };
}

/**
 * What a component's write (`i3cm-changed`) is taken for: the server named nothing, so the object
 * shown (currentId, null for a node without object) and anything below it may have changed.
 * For refreshPlan.
 */
export function unknownWrite(currentId) {
  return { created: [], updated: currentId == null ? [] : [String(currentId).toLowerCase()], deleted: [], linked: [], unlinked: [], txn: null, hidden: 0, truncated: true };
}

/**
 * Match the children a tree entry shows (`have`, keys in their order) with the entries the server
 * lists now (`page`, keys in its order): `order` the keys to show, in the server's order (each
 * once), `add` the keys not shown yet, `remove` the keys gone (except those in `keep`, e.g. the
 * entry shown or one above it).
 */
export function matchEntries(have, page, keep = new Set()) {
  const seen = new Set(), order = [];
  for (const k of page) if (!seen.has(k)) { seen.add(k); order.push(k); }
  const shown = new Set(have);
  return { order, add: order.filter((k) => !shown.has(k)), remove: have.filter((k) => !seen.has(k) && !keep.has(k)) };
}

/** Read an operation's answer: { message, messageKey, messageArgs, files, open, written, rest } (rest: the other fields). */
export function readResult(answer) {
  const out = { message: null, messageKey: null, messageArgs: {}, files: [], open: null, written: null, rest: null, raw: answer };
  if (answer == null) return out;
  if (typeof answer !== "object" || Array.isArray(answer)) { out.rest = answer; return out; }
  const rest = { ...answer };
  if (typeof answer.message === "string") { out.message = answer.message; delete rest.message; }
  if (typeof answer.messageKey === "string") {
    out.messageKey = answer.messageKey; delete rest.messageKey;
    if (answer.messageArgs && typeof answer.messageArgs === "object") { out.messageArgs = answer.messageArgs; delete rest.messageArgs; }
  }
  if (Array.isArray(answer.files)) {
    const read = answer.files.map((f) => [f, fileOf(f)]);
    out.files = read.map(([, x]) => x).filter(Boolean);
    // entries that are not understood stay visible under the details
    const dropped = read.filter(([, x]) => !x).map(([f]) => f);
    if (dropped.length) rest.files = dropped; else delete rest.files;
  }
  if (typeof answer.open === "string" && UUID.test(answer.open)) { out.open = answer.open; delete rest.open; }
  // what the server says was written is not a detail of the answer
  if ("_written" in answer) { out.written = writtenOf(answer); delete rest._written; }
  out.rest = Object.keys(rest).length ? rest : null;
  return out;
}

/** One entry of `files` as { kind, path?, name, mediaType?, base64? } or null when it is not understood. */
export function fileOf(f) {
  if (!f || typeof f !== "object") return null;
  const id = typeof f.object === "string" && UUID.test(f.object) ? f.object : null;
  const name = typeof f.name === "string" && f.name.trim() ? sanitizeName(f.name) : null;
  if (id && typeof f.text === "string" && /^[\w-]+:[\w.-]+$/.test(f.text)) {
    const local = f.text.split(":")[1];
    return { kind: "text", path: `/v1/objects/${encodeURIComponent(id)}/texts/${encodeURIComponent(f.text)}`, name: name ?? sanitizeName(`${local}${TEXT_EXT[local] ?? ".txt"}`), object: id };
  }
  if (id) return { kind: "content", path: `/v1/objects/${encodeURIComponent(id)}/content`, name, object: id };
  if (typeof f.base64 === "string" && name) {
    if (f.base64.length > Math.ceil(MAX_INLINE / 3) * 4) return { kind: "too-large", name };
    return { kind: "inline", name, mediaType: typeof f.mediaType === "string" ? f.mediaType : "application/octet-stream", base64: f.base64 };
  }
  return null;
}

/** The file name a download answer names (Content-Disposition), else the fallback. */
export function fileName(disposition, fallback) {
  const d = disposition ?? "";
  const star = /filename\*\s*=\s*UTF-8'[^']*'([^;\s]+)/i.exec(d);
  if (star) try { return sanitizeName(decodeURIComponent(star[1]), fallback); } catch {}
  const quoted = /filename\s*=\s*"((?:[^"\\]|\\.)*)"/i.exec(d);
  const plain = quoted ? quoted[1].replace(/\\(.)/g, "$1") : /filename\s*=\s*([^;\s]+)/i.exec(d)?.[1];
  return sanitizeName(plain ?? fallback ?? "download", fallback ?? "download");
}

/** Bytes of a base64 string. */
export function bytesOf(base64) {
  const bin = atob(base64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

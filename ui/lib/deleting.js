// Deleting an object from its page: whether to offer it, and what a dry run says it would do.
import { writtenOf } from "./action-result.js";

/**
 * Whether the object page offers "Delete…" for an object read with GET /v1/objects/{id}.
 * Only an explicit `_may.delete: false` (or a deleted object) hides it: a missing `_may` (kernels
 * before 0.13, or a value the server could not determine) is unknown, and the order decides.
 */
export function offersDelete(obj) {
  if (!obj || typeof obj !== "object") return true;
  if (obj.deleted === true) return false;
  return obj._may?.delete !== false;
}

/**
 * Whether the object page offers "Edit" for an object read with GET /v1/objects/{id}. The server
 * says `_may.write: false` as soon as one of the object's explicit types is not writable, while
 * `_may.writeTypes` (type → boolean) names the parts the caller may still write: "Edit" is hidden
 * only when `write` is false and `writeTypes` is an object with no true value. A missing `_may` or
 * `writeTypes` is unknown: offered, and the order decides.
 */
export function offersEdit(obj) {
  const may = obj && typeof obj === "object" ? obj._may : null;
  if (!may || typeof may !== "object" || may.write !== false) return true;
  const types = may.writeTypes;
  if (!types || typeof types !== "object" || Array.isArray(types)) return true;
  return Object.values(types).some((v) => v === true);
}

/**
 * What deleting `id` would do, from the answer of `DELETE /v1/objects/{id}?dry_run=true`:
 *   dry        the server ran it as a dry run (false: it ignored dry_run, the object is gone)
 *   parts      other objects deleted with it (its parts), as far as the caller may read them
 *   links      references that end
 *   hidden     written objects and links the caller cannot read
 *   truncated  the lists stopped (more than the counts say)
 *   folders    in how many folders (`base:Folder`) the caller can read the object lies:
 *              only when the answer names `params.folders` (a server with folders); folders never
 *              stand in the way of a delete
 * Without `_written` in the answer the counts are null (nothing to say beyond the object itself).
 */
export function deleteSummary(answer, id) {
  const dry = !!answer && typeof answer === "object" && answer.dry_run === true;
  const w = writtenOf(answer);
  const f = folderCount(answer);
  const withFolders = (s) => (f == null ? s : { ...s, folders: f });
  if (!w) return withFolders({ dry, parts: null, links: null, hidden: null, truncated: false });
  const me = String(id ?? "").toLowerCase();
  return withFolders({ dry, parts: w.deleted.filter((x) => x !== me).length, links: w.unlinked.length, hidden: w.hidden, truncated: w.truncated });
}

/**
 * The number of folders the caller can read that file the object, from `params.folders` of the
 * answer of a delete dry run or of a refusal `object.referenced`; null when the answer names none.
 */
export function folderCount(answer) {
  if (!answer || typeof answer !== "object") return null;
  const v = answer.params?.folders;
  return Number.isInteger(v) && v >= 0 ? v : null;
}

/** The line about the folders an object lies in ("Lies in {n} folders. …"), or null at 0 or unknown. */
export function folderLine(n, t = (x) => x) {
  if (!Number.isInteger(n) || n <= 0) return null;
  return t(n === 1 ? "Lies in 1 folder. Frozen folders keep it as a deleted entry." : "Lies in {n} folders. Frozen folders keep it as a deleted entry.").replace("{n}", String(n));
}

/** The lines that explain a summary in the confirmation (texts through `t`, `{n}` filled in). */
export function deleteLines(s, t = (x) => x) {
  const n = (text, v) => t(text).replace("{n}", String(v));
  const out = [];
  if (s.parts > 0) out.push(n(s.parts === 1 ? "1 part is deleted with it." : "{n} parts are deleted with it.", s.parts));
  if (s.links > 0) out.push(n(s.links === 1 ? "1 reference ends." : "{n} references end.", s.links));
  if (s.hidden > 0) out.push(n("{n} further changes concern objects you cannot read.", s.hidden));
  if (s.truncated) out.push(t("The server lists only the first of them."));
  const f = folderLine(s.folders, t);
  if (f) out.push(f);
  return out;
}

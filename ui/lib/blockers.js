// What stands in the way of deleting an object: the references of a refusal `object.referenced`
// (409, also of a dry run) and of `GET /v1/objects/{id}/blockers`, as the frame shows them.
// No DOM: the frame builds the list from what these functions return.
import { ApiError } from "./api-error.js";
import { fill, plural } from "./frame-texts.js";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const isId = (v) => typeof v === "string" && UUID.test(v);
const text = (v) => (typeof v === "string" && v !== "" ? v : null);
const count = (v) => (Number.isSafeInteger(v) && v >= 0 ? v : null);

/**
 * One reference in the way, or null when it names no readable object:
 * `{ object, type, field, target, transaction }` (ids lower case; `type`, `field`, `target` and
 * `transaction` null when missing or odd).
 */
export function blockerItem(b) {
  if (!b || typeof b !== "object" || !isId(b.object)) return null;
  return {
    object: b.object.toLowerCase(),
    // "*": a reference that may point at any type names no type of its own
    type: text(b.type) === "*" ? null : text(b.type),
    field: text(b.field),
    target: isId(b.target) ? b.target.toLowerCase() : null,
    transaction: isId(b.transaction) ? b.transaction.toLowerCase() : (text(b.transaction) ?? null),
  };
}

/** The key of a reference: the same holder, field, target and transaction is the same entry. */
export const blockerKey = (b) => `${b.object}|${b.field ?? ""}|${b.target ?? ""}|${b.transaction ?? ""}`;

/**
 * The view of a list of blockers, from the `params` of a refusal or the body of a page of the
 * blockers route: `{ items, total, capped, moreHidden, hiddenSettings }`. `total` falls back to the
 * number of items when the server gives none (it never counts fewer than it names).
 */
export function blockersView(p) {
  const src = p && typeof p === "object" && !Array.isArray(p) ? p : {};
  const items = Array.isArray(src.blockers) ? src.blockers.map(blockerItem).filter(Boolean) : [];
  const total = Math.max(count(src.total) ?? 0, items.length);
  return { items, total, capped: src.total_capped === true, moreHidden: src.more_hidden === true, hiddenSettings: src.hidden_settings === true };
}

/** The view of a refusal `object.referenced` (an ApiError), or null for any other failure. */
export function referencedRefusal(e) {
  if (!(e instanceof ApiError) || e.error_id !== "object.referenced") return null;
  return blockersView(e.params);
}

/** Add the items of a page to those shown, without the ones already there (same holder, field, target). */
export function mergeBlockers(shown, page) {
  const seen = new Set(shown.map(blockerKey));
  const out = [...shown];
  for (const b of page) { const k = blockerKey(b); if (!seen.has(k)) { seen.add(k); out.push(b); } }
  return out;
}

/** Whether there are more references the caller may see than `shown` lists ("Show all"). */
export const hasMore = (view, shown = view.items.length) => view.total > shown;

/**
 * The texts beside the list (through `t`, English is the key):
 *   count     how many references stand in the way ("at least" when the count is capped), or null
 *   hidden    others the caller may not see, without number or field, or null
 *   settings  people who chose the object in their settings have to choose something else, or null
 */
export function blockerTexts(view, t = (s) => s) {
  const n = view.total;
  const count = n === 0 ? null
    : view.capped ? fill(t("At least {n} references stand in the way:"), { n })
    : plural(n, "1 reference stands in the way:", "{n} references stand in the way:", t);
  return {
    count,
    hidden: view.moreHidden ? t(n === 0 ? "References you cannot see stand in the way." : "Further references you cannot see stand in the way as well.") : null,
    settings: view.hiddenSettings ? t("People who chose this object in their settings have to choose something else first.") : null,
  };
}

/**
 * The text beside the link of one reference (the link itself names the type): the field, the
 * target when it is another object than the one deleted (a part), and an open transaction.
 */
export function blockerDetail(b, id, t = (s) => s) {
  const parts = [];
  if (b.field) parts.push(fill(t("field {field}"), { field: b.field }));
  if (b.target && b.target !== String(id ?? "").toLowerCase()) parts.push(fill(t("points at {target}"), { target: b.target }));
  if (b.transaction) parts.push(fill(t("pending in open transaction {tx}"), { tx: b.transaction }));
  return parts.join(", ");
}

/** The address of a page of the blockers route (`after`: the `I3cm-Next` of the page before). */
export function blockersPath(id, after = null, limit = 1000) {
  const q = new URLSearchParams({ limit: String(limit) });
  if (after != null) q.set("after", after);
  return `/v1/objects/${encodeURIComponent(id)}/blockers?${q}`;
}

/**
 * Read all pages of the blockers route: `page(path)` answers `{ body, next }` (next: the header
 * `I3cm-Next`, null at the end). `onPage(view)` gets each page as it comes. Stops after
 * `maxPages` (the count is capped at 1000 in any case). Answers the view of the last page with
 * `complete` (no next page) — errors and aborts of `page` are thrown.
 */
export async function readBlockers(id, page, { onPage = () => {}, maxPages = 20, limit = 1000 } = {}) {
  let after = null, view = null;
  for (let i = 0; i < maxPages; i++) {
    const { body, next } = await page(blockersPath(id, after, limit));
    view = blockersView(body);
    onPage(view);
    after = typeof next === "string" && next !== "" ? next : null;
    if (after == null) return { ...view, complete: true };
  }
  return { ...(view ?? blockersView(null)), complete: false };
}

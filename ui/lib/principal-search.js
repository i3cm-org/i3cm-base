// Choosing people, groups and drones (and other objects): what does not need a DOM (pure, testable
// with node --test). The holder picker of <base-room-seats> and <base-principal-picker> share it.
//   PRINCIPAL_TYPES                 the type a kind of principal is listed by (person, group, drone)
//   principalTypes(include)         [{kind, type}] for a list of kinds (default person and group)
//   holderKind(h)                   what kind of carrier an entry is (account, person, group, carrier)
//   pickerLabel(x, type)            the name an entry is shown by
//   pickerCandidates(page, type)    the entries of one page, without seat groups, with `label`
//   holderPickerPath(type, opts)    the path of one page of the picker (`seats=false`)
//   principalName(x, type)          the name of a principal, never an id ("" when it has none)
//   mergeHits(lists)                the hits of several types in one list, each id once
import { slotParams } from "./search-slot.js";

const str = (v) => (typeof v === "string" ? v : v == null ? "" : String(v));

/** The type each kind of principal is listed by. Drones are listed by their account type. */
export const PRINCIPAL_TYPES = Object.freeze({ person: "base:PersonAccount", group: "base:Group", drone: "base:DroneAccount" });
/** The kinds offered when a field does not say (`include`). */
export const DEFAULT_INCLUDE = Object.freeze(["person", "group"]);

/** `[{kind, type}]` for the kinds of `include` ("person", "group", "drone"), in that order, each
 *  once; unknown kinds are left out, and an empty or missing list is person and group. */
export function principalTypes(include) {
  const list = (Array.isArray(include) ? include : typeof include === "string" ? include.split(/[\s,]+/) : [])
    .filter((k) => Object.hasOwn(PRINCIPAL_TYPES, k));
  const kinds = [...new Set(list.length ? list : DEFAULT_INCLUDE)];
  return kinds.map((kind) => ({ kind, type: PRINCIPAL_TYPES[kind] }));
}

/**
 * What kind of carrier a holder is ("account", "person", "group" or "carrier"). A holder of the
 * seats answer says it in `type` ("group" or "account"; a person's account carries `displayName`,
 * an agent's `title`); an entry of a list says it in its type names (`type`, `types`).
 */
export function holderKind(h) {
  if (h?.type === "group") return "group";
  if (h?.type === "account") return h.displayName ? "person" : "account";
  const types = [].concat(h?.type ?? [], h?.types ?? []).map((t) => (typeof t === "string" ? t : t?.type)).filter(Boolean);
  if (types.some((t) => /:Group$/.test(t))) return "group";
  if (types.some((t) => /:Account$/.test(t))) return "account";
  if (types.some((t) => /:Person$/.test(t))) return "person";
  return "carrier";
}

/**
 * The name an entry of the holder picker is shown by: its `displayName`, unless that is missing or
 * only a type name (the listed `type` or one of the entry's `types`, as a server may answer for a
 * carrier without a name of its own); then its title, name or login, else its id.
 */
export function pickerLabel(x, type = "") {
  const dn = str(x?.displayName);
  const types = [type, ...(Array.isArray(x?.types) ? x.types : [])].filter(Boolean);
  if (dn && !(dn.includes(":") && types.includes(dn))) return dn;
  return str(x?.title || x?.name || x?.login || x?.id);
}

/**
 * The candidates of one page of the holder picker: without seat groups (`seat`), each with its
 * `label` (pickerLabel). A module's carrier account may be listed: the kernel has announced that
 * it will refuse such accounts as holders and leave them out of this list; until then the frame
 * offers them like any account, and any refusal shows its text at the row.
 */
export function pickerCandidates(page, type = "") {
  return (Array.isArray(page) ? page : [])
    .filter((x) => x && typeof x === "object" && x.id && !x.seat)
    .map((x) => ({ ...x, label: pickerLabel(x, type) }));
}

/** The path of one page of the holder picker: seat groups are left out (`seats=false`). */
export function holderPickerPath(type, { limit = 50, after = null, slot = {} } = {}) {
  const qs = new URLSearchParams({ limit: String(limit), seats: "false", ...(after ? { after } : {}), ...slot });
  return `/v1/types/${encodeURIComponent(type)}/objects?${qs}`;
}

/** The path of one page of candidates for a text: with the search slot (`q`, `prefix`) where the
 *  server's lists take it (`search`), else the first page only (filtered in the browser). */
export function candidatesPath(type, text, { limit = 50, search = true } = {}) {
  return holderPickerPath(type, { limit, slot: search ? slotParams(text) : {} });
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
/** The name of a principal or object as shown: pickerLabel, but never its id or any UUID ("" then:
 *  the caller shows a text for an entry without a name). */
export function principalName(x, type = "") {
  const s = pickerLabel(x, type);
  return !s || s === str(x?.id) || UUID.test(s.trim()) ? "" : s;
}

/** The hits of several lists (one per type) as one list, in the order of the lists, each id once. */
export function mergeHits(lists) {
  const seen = new Set(), out = [];
  for (const list of lists ?? []) for (const x of list ?? []) if (x?.id && !seen.has(x.id)) { seen.add(x.id); out.push(x); }
  return out;
}

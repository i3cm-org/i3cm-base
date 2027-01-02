// Choosing people, groups and drones (and other objects): what does not need a DOM (pure, testable
// with node --test). The holder picker of <base-room-seats> and <base-principal-picker> share it.
//   PRINCIPAL_TYPES                 the type a kind of principal is listed by (person, group, drone)
//   principalTypes(include)         [{kind, type}] for a list of kinds (default person and group)
//   holderKind(h)                   what kind of carrier an entry is (account, person, group, carrier)
//   pickerLabel(x, type)            the name an entry is shown by, else its id
//   pickerCandidates(page, type)    the entries of one page, without seat groups, with `label`
//   namedCandidates(api, page, type) the same, named from their objects (read in one batch)
//   holderPickerPath(type, opts)    the path of one page of the picker (`seats=false`)
//   principalName(x, type, object)  the name of a principal, never an id ("" when it has none)
//   mergeHits(lists)                the hits of several types in one list, each id once
import { slotParams, aborted } from "./search-slot.js";
import { displayNameOf } from "./display-name.js";
import { loadBatches } from "./fetching.js";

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
 * The name an entry of a picker is shown by: displayNameOf (its `displayName` unless that is a
 * type text, else a name from its object's parts, its title, name or login), else its id.
 */
export function pickerLabel(x, type = "") {
  return displayNameOf(x, { type }) || str(x?.id);
}

/**
 * The candidates of one page of a picker: without seat groups (`seat`), each with its `label`
 * (principalName: "" for an entry without a name, never its id). A module's carrier account may
 * be listed: the kernel has announced that it will refuse such accounts as holders and leave them
 * out of this list; until then the frame offers them like any account, and any refusal shows its
 * text at the row.
 */
export function pickerCandidates(page, type = "") {
  return (Array.isArray(page) ? page : [])
    .filter((x) => x && typeof x === "object" && x.id && !x.seat)
    .map((x) => ({ ...x, label: principalName(x, type) }));
}

/**
 * The candidates of one page (pickerCandidates), named from their objects: a list names an entry
 * only by the attributes of the listed type (`base:PersonAccount` "Login", `base:Room` "Room",
 * `base:Carrier` its type name), so the objects are read with `POST /v1/objects/batch` (one
 * request for the page) and each entry is named by principalName with its object. Where that read
 * fails, the entries keep the names of the list (an abort is passed on).
 */
export async function namedCandidates(api, page, type = "") {
  const list = pickerCandidates(page, type);
  if (!list.length || typeof api !== "function") return list;
  const objects = new Map();
  try {
    for (const o of await loadBatches(api, list.map((x) => String(x.id)))) if (o?.id) objects.set(String(o.id).toLowerCase(), o);
  } catch (e) {
    if (aborted(e)) throw e;
    return list;
  }
  return list.map((x) => {
    const o = objects.get(String(x.id).toLowerCase());
    return o ? { ...x, label: principalName(x, type, o) } : x;
  });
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

/** The name of a principal or object as shown (displayNameOf, with its object where it was read),
 *  never its id or any UUID ("" then: the caller shows a text for an entry without a name). */
export function principalName(x, type = "", object = null) {
  return displayNameOf(x, { type, object });
}

/** The hits of several lists (one per type) as one list, in the order of the lists, each id once. */
export function mergeHits(lists) {
  const seen = new Set(), out = [];
  for (const list of lists ?? []) for (const x of list ?? []) if (x?.id && !seen.has(x.id)) { seen.add(x.id); out.push(x); }
  return out;
}

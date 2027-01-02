// The name an entry of a list or an object is shown by, from what the kernel answers (pure,
// testable with node --test). The pickers of people, groups, objects and holders use it.
//   isTypeName(s, types)                 whether a text is one of the type names known for it
//   partsName(obj)                       the name from the parts of an object answer
//   displayNameOf(x, {type, object})     the name of a list entry or an object answer ("" without one)
//
// Where the names come from. A list (`GET /v1/types/{t}/objects`) names each entry by the name
// rule of the listed type, rendered with the attributes of that type and of its guaranteed hosts
// (`@requires`, `@imprintsOn`); an attribute of a supertype or of another attached type is not
// among them. So the list of `base:PersonAccount` says only "Login" (its rule names `login`, an
// attribute of `base:Account`), `base:Room` only "Room" (the name is an attribute of
// `base:Structure`), and a type without a name rule its type name (`base:Carrier`,
// `base:Account`). The answer of `GET /v1/objects/{id}` (and of `POST /v1/objects/batch`) carries
// no name of its own, only `types` (each with the `displayName` of that type, rendered with all
// readable attributes) and the readable `parts`.

const str = (v) => (typeof v === "string" ? v : v == null ? "" : String(v));
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// a person is named as a person, whatever type it was listed by (its account, a module's type)
const PERSON = "base:Person";
// the types of the kinds of principals: an entry listed by a supertype (the holders' picker lists
// `base:Carrier`) is named by the type of its kind, as the picker of that kind names it
const KINDS = ["base:PersonAccount", "base:Group", "base:DroneAccount"];

/** The type names an entry or object names (`types` as names or `{type}`, `parts[].type`). */
function typeNames(x) {
  const out = [];
  for (const t of Array.isArray(x?.types) ? x.types : []) out.push(typeof t === "string" ? t : t?.type);
  for (const p of Array.isArray(x?.parts) ? x.parts : []) out.push(p?.type);
  return out.filter((t) => typeof t === "string" && t);
}

/** Whether `s` is one of the type names `types` (the listed or asked type, the types of the entry
 *  and of its object, the types of its parts). A text of the form `ns:Name` that is none of them
 *  is a name (`acme:Main`, a carrier's key `tasks:system`). */
export function isTypeName(s, types = []) {
  const k = str(s).trim();
  return !!k && Array.isArray(types) && types.includes(k);
}

/** A text that may be shown as a name: not empty, not a type name, not an id (`ids`) or any UUID. */
function nameText(v, types, ids) {
  const s = str(v).trim();
  if (!s || UUID.test(s) || ids.includes(s.toLowerCase()) || isTypeName(s, types)) return "";
  return s;
}

/**
 * Whether the display name a type is given (`shown`) is its name rule rendered without the
 * attributes it names ("Login", "Room"): one word, while the parts name the object by words among
 * which it is not. The rule itself is not known to the frame (no route serves it), so the text is
 * judged by the object alone; a preset id (no list) and a hit (a list) are thus judged alike.
 */
function typeText(shown, parts) {
  if (!parts || /\s/.test(shown)) return false;
  return !parts.toLowerCase().split(/\s+/).includes(shown.toLowerCase());
}

/**
 * The name from the parts of an object answer (`parts: [{type, attributes}]`, the readable ones):
 * the `name` of `base:Structure` (a room or a folder; also read at `base:Room` and
 * `base:Folder`), the first and last name of `base:Person`, the `name` of `base:Company` or of
 * `base:Group`, the `key` of `base:Registered` (a module's carrier: `<module>:<name>`), the
 * `login` of an account (any part that carries one). "" when none of them is there.
 */
export function partsName(obj) {
  const parts = Array.isArray(obj?.parts) ? obj.parts.filter((p) => p && typeof p === "object") : [];
  if (!parts.length) return "";
  const types = typeNames(obj), ids = [str(obj?.id).toLowerCase()].filter(Boolean);
  const attr = (ty, k) => nameText(parts.find((p) => p.type === ty)?.attributes?.[k], types, ids);
  const person = ["firstName", "lastName"].map((k) => attr("base:Person", k)).filter(Boolean).join(" ");
  const login = parts.map((p) => nameText(p.attributes?.login, types, ids)).find(Boolean) ?? "";
  return attr("base:Structure", "name") || attr("base:Room", "name") || attr("base:Folder", "name") || person
    || attr("base:Company", "name") || attr("base:Group", "name") || attr("base:Registered", "key") || login;
}

/**
 * The name a list entry (`{id, displayName, types}`) or an object answer (`{id, types, parts}`)
 * is shown by; never a type name, the id or any UUID ("" when it has no name: the caller shows a
 * text for that). `type`: the type the entry was listed or asked by (a name or a list of names).
 * `object`: the entry's object as `GET /v1/objects/{id}` or `POST /v1/objects/batch` answer it,
 * where it was read. Where the object was read, the name comes from it alone, so an entry has the
 * same name in a search, as a preset id and in the holders' picker.
 *
 * 1. The display name the object's answer gives a type, unless it is a type text (a type name, or
 *    the rule rendered without its attributes, see typeText): `base:Person` first, then the asked
 *    type, then the type of a principal's kind (`base:PersonAccount`, `base:Group`,
 *    `base:DroneAccount`).
 * 2. The name from the parts of the object (partsName).
 * 3. The entry's `displayName` (the list's text), unless it is a type name.
 * 4. A `title`, `name` or `login` of the entry itself (the holders of the seats answer).
 * 5. The display name the object's answer gives any type: one of its own (not implied) first.
 */
export function displayNameOf(x, { type = "", object = null } = {}) {
  if (!x || typeof x !== "object") return "";
  const obj = object && typeof object === "object" ? object : Array.isArray(x.parts) ? x : null;
  const asked = [].concat(type ?? []).filter((t) => typeof t === "string" && t);
  const types = [...asked, ...typeNames(x), ...typeNames(obj)];
  const ids = [str(x.id).toLowerCase(), str(obj?.id).toLowerCase()].filter(Boolean);
  const ok = (v) => nameText(v, types, ids);
  const shown = (obj && Array.isArray(obj.types) ? obj.types : []).filter((t) => t && typeof t === "object" && typeof t.type === "string");
  const parts = partsName(obj);
  const of = (t) => ok(t?.displayName);
  for (const t of [PERSON, ...asked, ...KINDS]) {
    const n = of(shown.find((s) => s.type === t));
    if (n && !typeText(n, parts)) return n;
  }
  if (parts) return parts;
  const own = ok(x.displayName) || ok(x.title) || ok(x.name) || ok(x.login);
  if (own) return own;
  return shown.filter((t) => !t.implied).map(of).find(Boolean) || shown.map(of).find(Boolean) || "";
}

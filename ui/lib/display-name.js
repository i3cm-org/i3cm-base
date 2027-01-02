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
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;
// a person is named as a person, whatever type it was listed by (its account, a module's type)
const PERSON = "base:Person";
// the types of the kinds of principals: an entry listed by a supertype (the holder picker lists
// `base:Carrier`) is named by the type of its kind, as the picker of that kind names it
const KINDS = ["base:PersonAccount", "base:Group", "base:DroneAccount"];
// the kernel's principal types: their rules have the form "word { $attribute }", so a single word
// is the rule rendered without its attribute (see typeText); the person goes first when one of them
// (or no type) is asked
const PRINCIPALS = [...KINDS, "base:AgentAccount", "base:Account", "base:Carrier"];
// the kernel's structure types: a room or folder is named by `base:Structure.name` when asked by one
const STRUCTURES = ["base:Room", "base:Folder", "base:Structure"];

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

/** A text that may be shown as a name: not empty, not a type name, not one of the ids (`ids`) and
 *  containing no UUID ("Room <uuid>" is no name). An id that is no UUID only rules out the text
 *  that is exactly it, so a short id ("1") does not rule out "Room 1". */
function nameText(v, types, ids) {
  const s = str(v).trim(), low = s.toLowerCase();
  if (!s || UUID.test(s) || ids.includes(low) || isTypeName(s, types)) return "";
  return s;
}

/**
 * Whether the display name a principal type of the kernel is given (`shown`) is its name rule
 * rendered without the attribute it names ("Login"): one word, while the parts name the object by
 * words among which it is not. Only asked for the types in PRINCIPALS, whose rules are known to have
 * the form "word { $attribute }"; a module's type keeps its display name whatever its form. The
 * text is judged by the object alone, so a preset id (no list) and a hit (a list) are judged alike.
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
 * where it was read. Where the object was read and names the entry (steps 1 to 3), the name comes
 * from the object alone, so an entry has the same name in a search, as a preset id and in the
 * holder picker; steps 4 and 5 use the entry itself (the list's text, or a seats answer's holder).
 *
 * 1. Asked by a structure type (`base:Room`, `base:Folder`, `base:Structure`): the readable `name`
 *    of `base:Structure`, or of `base:Room` or `base:Folder` where `base:Structure` carries none.
 * 2. The display name the object's answer gives a type, in this order: with no type asked, or a
 *    principal type (PRINCIPALS), `base:Person` first, then the asked type; with another asked
 *    type, that type first, then `base:Person`; then the types of the principals' kinds
 *    (`base:PersonAccount`, `base:Group`, `base:DroneAccount`). A type name is never taken, nor the
 *    text of a principal type that is its rule without the attribute (typeText).
 * 3. The name from the parts of the object (partsName).
 * 4. The entry's `displayName` (the list's text), unless it is a type name.
 * 5. A `title`, `name` or `login` of the entry itself (the holders of the seats answer).
 * 6. The display name the object's answer gives any type: one of its own (not implied) first.
 */
export function displayNameOf(x, { type = "", object = null } = {}) {
  if (!x || typeof x !== "object") return "";
  const obj = object && typeof object === "object" ? object : Array.isArray(x.parts) ? x : null;
  const asked = [].concat(type ?? []).filter((t) => typeof t === "string" && t);
  const types = [...asked, ...typeNames(x), ...typeNames(obj)];
  const ids = [str(x.id).toLowerCase(), str(obj?.id).toLowerCase()].filter(Boolean);
  const ok = (v) => nameText(v, types, ids);
  if (asked.some((t) => STRUCTURES.includes(t))) {
    const parts = Array.isArray(obj?.parts) ? obj.parts : [];
    for (const t of ["base:Structure", "base:Room", "base:Folder"]) {
      const n = ok(parts.find((p) => p?.type === t)?.attributes?.name);
      if (n) return n;
    }
  }
  const shown = (obj && Array.isArray(obj.types) ? obj.types : []).filter((t) => t && typeof t === "object" && typeof t.type === "string");
  const parts = partsName(obj);
  const of = (t) => ok(t?.displayName);
  const personFirst = !asked.length || asked.some((t) => PRINCIPALS.includes(t));
  const order = personFirst ? [PERSON, ...asked, ...KINDS] : [...asked, PERSON, ...KINDS];
  for (const t of order) {
    const n = of(shown.find((s) => s.type === t));
    if (n && !(PRINCIPALS.includes(t) && typeText(n, parts))) return n;
  }
  if (parts) return parts;
  const own = ok(x.displayName) || ok(x.title) || ok(x.name) || ok(x.login);
  if (own) return own;
  return shown.filter((t) => !t.implied).map(of).find(Boolean) || shown.map(of).find(Boolean) || "";
}

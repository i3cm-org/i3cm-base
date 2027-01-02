// The name an entry of a list or an object is shown by, from what the kernel answers (pure,
// testable with node --test). The pickers of people, groups, objects and holders use it.
//   isTypeName(s, types)                 whether a text is a type name (`ns:Type`)
//   partsName(obj)                       the name from the parts of an object answer
//   displayNameOf(x, {type, object})     the name of a list entry or an object answer ("" without one)
//
// Where the names come from. A list (`GET /v1/types/{t}/objects`) names each entry by the name
// rule of the listed type, rendered with the attributes of that type and of its guaranteed hosts;
// an attribute of a supertype or of an attached type is not among them. So the list of
// `base:PersonAccount` says only "Login" (its rule names `login`, an attribute of `base:Account`),
// `base:Room` only "Room" (the name is an attribute of `base:Structure`), and a type without a
// name rule its type name (`base:Carrier`, `base:Account`). The answer of `GET /v1/objects/{id}`
// (and of `POST /v1/objects/batch`) carries no name of its own, only `types` (each with the
// `displayName` of that type, rendered with all readable attributes) and the readable `parts`.

const str = (v) => (typeof v === "string" ? v : v == null ? "" : String(v));
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// the form of a type name: a namespace in lower case, a colon, a type name in upper camel case
const TYPE_NAME = /^[a-z][a-z0-9_-]*:[A-Z][A-Za-z0-9_]*$/;

/** The type names an entry or object names (`types` as names or `{type}`, `parts[].type`). */
function typeNames(x) {
  const out = [];
  for (const t of Array.isArray(x?.types) ? x.types : []) out.push(typeof t === "string" ? t : t?.type);
  for (const p of Array.isArray(x?.parts) ? x.parts : []) out.push(p?.type);
  return out.filter((t) => typeof t === "string" && t);
}

/** Whether `s` is a type name: one of `types`, or of the form `ns:Type`. */
export function isTypeName(s, types = []) {
  const k = str(s).trim();
  return !!k && (types.includes(k) || TYPE_NAME.test(k));
}

/** A text that may be shown as a name: not empty, not a type name, not an id (`ids`) or any UUID. */
function nameText(v, types, ids) {
  const s = str(v).trim();
  if (!s || UUID.test(s) || ids.includes(s.toLowerCase()) || isTypeName(s, types)) return "";
  return s;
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
 * text for that). `type`: the type the entry was listed by. `object`: the entry's object as
 * `GET /v1/objects/{id}` or `POST /v1/objects/batch` answer it, where it was read.
 *
 * 1. The entry's `displayName`, unless it is a type text: a type name, or, where the object was
 *    read, a text other than the one the object's answer gives the listed type (then the list
 *    rendered the name rule without the attributes it names, "Login" for "Login anna").
 * 2. The name from the parts of the object (partsName).
 * 3. A `title`, `name` or `login` of the entry itself (the holders of the seats answer).
 * 4. The `displayName` the object's answer gives a type: the listed type, else a type of its
 *    own (not implied), else any.
 */
export function displayNameOf(x, { type = "", object = null } = {}) {
  if (!x || typeof x !== "object") return "";
  const obj = object && typeof object === "object" ? object : Array.isArray(x.parts) ? x : null;
  const types = [type, ...typeNames(x), ...typeNames(obj)].filter(Boolean);
  const ids = [str(x.id).toLowerCase(), str(obj?.id).toLowerCase()].filter(Boolean);
  const ok = (v) => nameText(v, types, ids);
  const shown = (obj && Array.isArray(obj.types) ? obj.types : []).filter((t) => t && typeof t === "object" && typeof t.type === "string");
  let dn = ok(x.displayName);
  if (dn && obj && type) {
    const own = shown.find((t) => t.type === type);
    if (own && str(own.displayName).trim() !== dn) dn = "";
  }
  if (dn) return dn;
  const parts = partsName(obj);
  if (parts) return parts;
  const own = ok(x.title) || ok(x.name) || ok(x.login);
  if (own) return own;
  const of = (t) => ok(t?.displayName);
  return of(shown.find((t) => t.type === type)) || shown.filter((t) => !t.implied).map(of).find(Boolean) || shown.map(of).find(Boolean) || "";
}

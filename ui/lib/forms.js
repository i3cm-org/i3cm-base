// Logic of the generic object form without DOM: fields from type definitions (GET /v1/types/{t}),
// values between the API and form inputs, the order for create or edit, errors by field, and a
// three-way merge after a conflict. The server checks everything again; nothing here is the
// last word.

/** The input widget for a value type ({kind, ...} as GET /v1/types/{t} names it). */
export function widgetOf(vt, list = false) {
  if (list) return "lines";
  switch (vt?.kind) {
    case "boolean": return "checkbox";
    case "int": case "decimal": return "number";
    case "text": return "textarea";
    case "date": return "date";
    case "datetime": return "datetime";
    case "time": return "time";
    case "enum": return "select";
    case "money": return "money";
    case "struct": return "json";
    default: return "text"; // string, formatted, duration, recurrence
  }
}

/**
 * The fields of a type definition (`{type: {name, attributes}, references}`): one per attribute
 * in declaration order, then one per reference whose holder end is this type (`ref`, with the
 * target type, end names and cardinality). References where this type is the target are left to
 * the other side.
 */
export function fieldsOf(def) {
  const t = def?.type;
  if (!t) return [];
  const out = (t.attributes ?? []).map((a) => ({
    key: `${t.name}.${a.name}`, type: t.name, name: a.name, kind: "attr", vt: a.vt, list: !!a.list,
    required: !!a.required, widget: widgetOf(a.vt, !!a.list),
  }));
  for (const r of def.references ?? []) {
    if (r.holder?.type !== t.name) continue;
    out.push({ key: `ref:${r.name}`, type: t.name, name: r.holder.end, kind: "ref", reference: r.name,
      target: r.target.type, targetEnd: r.target.end, min: r.holder.min ?? 0, max: r.holder.max ?? null,
      required: (r.holder.min ?? 0) > 0, partOf: !!r.partOf, ordered: !!r.ordered, widget: "ref" });
  }
  return out;
}

const pad = (n) => String(n).padStart(2, "0");
/** A UTC date-time as the value of <input type="datetime-local"> in local time. */
function toLocal(iso) {
  const d = new Date(iso);
  if (isNaN(d)) return "";
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** The value of an attribute as the form shows it (strings; money as {amount, currency}; boolean as is). */
export function toInput(field, v) {
  if (field.widget === "checkbox") return !!v;
  if (v == null) return field.widget === "money" ? { amount: "", currency: "" } : "";
  switch (field.widget) {
    case "lines": return (Array.isArray(v) ? v : [v]).map((x) => (typeof x === "object" ? JSON.stringify(x) : String(x))).join("\n");
    case "textarea": return typeof v === "object" ? v.content ?? "" : String(v);
    case "datetime": return toLocal(v);
    case "money": return { amount: String(v.amount ?? ""), currency: String(v.currency ?? "") };
    case "json": return JSON.stringify(v, null, 2);
    default: return String(v);
  }
}

/**
 * A form input back to an API value: `{value}` or `{error}` (a text key of the frame). Empty is
 * `null` (the attribute is cleared; required attributes are left to the server). Formats are only
 * checked where a wrong value cannot be sent at all; everything else is the server's to decide.
 */
export function fromInput(field, raw) {
  const vt = field.vt ?? {};
  if (field.widget === "checkbox") return { value: !!raw };
  if (field.widget === "money") {
    const amount = String(raw?.amount ?? "").trim().replace(",", "."), currency = String(raw?.currency ?? "").trim().toUpperCase();
    if (!amount && !currency) return { value: null };
    if (!/^-?\d+(\.\d+)?$/.test(amount)) return { error: "Enter an amount like 12.50." };
    if (!/^[A-Z]{3}$/.test(currency)) return { error: "Enter a currency code like EUR." };
    return { value: { amount, currency } };
  }
  const s = typeof raw === "string" ? raw : String(raw ?? "");
  if (field.widget === "lines") {
    const items = s.split("\n").map((x) => x.trim()).filter(Boolean);
    const one = { ...field, list: false, widget: widgetOf(vt) };
    const out = [];
    for (const x of items) { const r = fromInput(one, x); if (r.error) return r; out.push(r.value); }
    return { value: out.length ? out : null };
  }
  if (!s.trim()) return { value: null };
  switch (field.widget) {
    case "number":
      if (vt.kind === "int") return /^-?\d+$/.test(s.trim()) ? { value: Number(s.trim()) } : { error: "Enter a whole number." };
      return /^-?\d+([.,]\d+)?$/.test(s.trim()) ? { value: s.trim().replace(",", ".") } : { error: "Enter a number." };
    case "textarea": return { value: { format: (vt.formats ?? ["TXT"])[0], content: s } };
    case "datetime": { const d = new Date(s); return isNaN(d) ? { error: "Enter a date and time." } : { value: d.toISOString().replace(/\.\d{3}Z$/, "Z") }; }
    case "json": try { return { value: JSON.parse(s) }; } catch { return { error: "Enter valid JSON." }; }
    default: return { value: s };
  }
}

/** Stable text of a value for comparing (key order of records does not count). */
export function same(a, b) {
  const canon = (v) => (v === undefined || v === null ? "null" : typeof v !== "object" ? JSON.stringify(v)
    : Array.isArray(v) ? `[${v.map(canon).join(",")}]` : `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon(v[k])}`).join(",")}}`);
  return canon(a) === canon(b);
}

/** The attribute values of an object (GET /v1/objects/{id}) by field key `type.attr`. */
export function valuesOf(obj) {
  const out = {};
  for (const p of obj?.parts ?? []) for (const [k, v] of Object.entries(p.attributes ?? {})) out[`${p.type}.${k}`] = v;
  return out;
}

/** Group `{ "ns:T.attr": v }` into `{ "ns:T": { attr: v } }`; with `only` just those keys. */
export function byType(values, only = null) {
  const out = {};
  for (const [k, v] of Object.entries(values)) {
    if (only && !only.includes(k)) continue;
    const i = k.lastIndexOf(".");
    (out[k.slice(0, i)] ??= {})[k.slice(i + 1)] = v;
  }
  return out;
}

/**
 * The order of a form.
 *  create: `{ mode: "create", room, types: ["ns:T", ...], values, refs }` — one create, then a link
 *          per chosen reference target (`refs: { "ref:ns:T.end": [ids] }`).
 *  edit:   `{ mode: "edit", id, version, original, values, refs, links }` — an update with the
 *          changed attributes only, links for added targets and unlinks (by link id from `links`:
 *          `{ "ref:…": [{id, link}] }`) for removed ones, the version read as expected version.
 * `locks` (ids) are presented and released with the order. Answers `{ order, changed }`.
 */
export function buildOrder(f) {
  const ops = [], changed = [];
  const refOps = (from, key, chosen, before = []) => {
    const reference = key.slice(4);
    const had = new Set(before.map((x) => x.id));
    for (const id of chosen ?? []) if (!had.has(id)) { ops.push({ op: "link", reference, from, to: id }); changed.push(key); }
    for (const x of before) if (!(chosen ?? []).includes(x.id)) { ops.push({ op: "unlink", reference, id: x.link }); changed.push(key); }
  };
  if (f.mode === "create") {
    const types = {};
    for (const t of f.types) types[t] = {};
    for (const [k, v] of Object.entries(f.values ?? {})) { if (v == null || (Array.isArray(v) && !v.length)) continue; const i = k.lastIndexOf("."); (types[k.slice(0, i)] ??= {})[k.slice(i + 1)] = v; changed.push(k); }
    ops.push({ op: "create", ref: "new", room: f.room, types });
    for (const [k, ids] of Object.entries(f.refs ?? {})) refOps("new", k, ids);
    const order = { ops };
    if (f.locks?.length) Object.assign(order, { locks: f.locks, release: true });
    return { order, changed: [...new Set(changed)] };
  }
  const diff = Object.keys(f.values ?? {}).filter((k) => !same(f.values[k], f.original?.[k]));
  if (diff.length) { ops.push({ op: "update", id: f.id, types: byType(f.values, diff) }); changed.push(...diff); }
  for (const [k, ids] of Object.entries(f.refs ?? {})) refOps(f.id, k, ids, f.links?.[k] ?? []);
  const order = { ops, expectVersions: { [f.id]: f.version } };
  if (f.locks?.length) Object.assign(order, { locks: f.locks, release: true });
  return { order, changed: [...new Set(changed)] };
}

/**
 * An error answer by field: `{ fields: { key: [messages] }, general: [messages] }`. Attribute
 * errors name `type` and `attribute`; integrity violations name `reference` (and `end`). The
 * messages are the server's description and hint; `params.reason` and `allowed` are added.
 */
export function errorsByField(e) {
  const out = { fields: {}, general: [] };
  if (!e) return out;
  const p = e.params ?? {};
  const add = (key, msg) => { if (key) (out.fields[key] ??= []).push(msg); else out.general.push(msg); };
  if (Array.isArray(p.violations) && p.violations.length) {
    for (const v of p.violations) {
      const key = v.reference ? `ref:${v.reference}` : v.type && v.attribute ? `${v.type}.${v.attribute}` : null;
      const span = v.min != null ? ` (${v.min}..${v.max ?? "n"}, ${v.count ?? 0})` : "";
      add(key, `${v.error_id ?? e.error_id}${span}`);
    }
    if (e.hint) out.general.push(e.hint);
    return out;
  }
  const detail = [e.description, p.reason, p.allowed ? `(${p.allowed})` : null].filter(Boolean).join(": ");
  const key = p.type && p.attribute ? `${p.type}.${p.attribute}` : p.reference ? `ref:${p.reference}` : null;
  add(key, e.hint ? `${detail} — ${e.hint}` : detail);
  return out;
}

/**
 * Three-way merge after `version.changed`: `base` (values read), `theirs` (current state),
 * `mine` (the form). A field only I changed keeps mine; one only they changed takes theirs;
 * one both changed differently is a conflict (form keeps mine until the person decides).
 * Answers `{ values, conflicts: [{key, base, theirs, mine}], theirsChanged: [keys] }`.
 */
export function merge(base, theirs, mine) {
  const keys = new Set([...Object.keys(base ?? {}), ...Object.keys(theirs ?? {}), ...Object.keys(mine ?? {})]);
  const values = {}, conflicts = [], theirsChanged = [];
  for (const k of keys) {
    const b = base?.[k], t = theirs?.[k], m = k in (mine ?? {}) ? mine[k] : b;
    const iChanged = !same(m, b), theyChanged = !same(t, b);
    if (theyChanged) theirsChanged.push(k);
    if (iChanged && theyChanged && !same(m, t)) { conflicts.push({ key: k, base: b, theirs: t, mine: m }); values[k] = m; }
    else values[k] = iChanged ? m : t;
  }
  return { values, conflicts, theirsChanged };
}

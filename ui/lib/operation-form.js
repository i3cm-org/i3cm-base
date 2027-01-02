// The form of one operation (<base-operation-form>): what does not need a DOM (pure, testable with
// node --test).
//   FIELD_KINDS                       the kinds of a field
//   operationPath(operation)          POST path of "<ns>:<op>" (also "<ns>/<op>"); throws for anything else
//   parseSchema(text)                 the schema of the attribute `schema` (JSON), null when it is not JSON
//   readSchema(raw)                   the schema normalized: fields with a name, a known kind and options
//   startValues(schema, values)       the raw values of the form: the given values over the defaults
//   checkValues(schema, raw, T)       what is missing or malformed, by field name (before sending)
//   operationBody(schema, raw, opts)  the JSON body: only fields that are set, booleans always
//   shownValues(schema, raw)          the values to read back (`values`): without secrets
//   clearedValues(schema, raw, keep)  the values after sending: empty, secrets emptied also with `keep`
//   errorDetail(e)                    the detail of `failed`: { id, params, hint }
//   errorField(e, schema)             the field an error names in `params.field`, else null
//   fieldText(key, fallback, mt)      a text of a field: its key in the module's texts, else the text
import { splitOp } from "./actions.js";
import { moduleText } from "./templates.js";

export const FIELD_KINDS = Object.freeze(["text", "textarea", "number", "boolean", "enum", "date", "secret", "principals", "ref"]);
const PICKED = new Set(["principals", "ref"]);
const str = (v) => (typeof v === "string" ? v : v == null ? "" : String(v));

/** The path of an operation `"<ns>:<op>"` (also `"<ns>/<op>"`): `/v1/modules/{ns}/ops/{op}`.
 *  Throws a TypeError for anything else. */
export function operationPath(operation) {
  const m = splitOp(operation);
  if (!m) throw new TypeError(`not an operation: ${operation}`);
  return `/v1/modules/${encodeURIComponent(m[0])}/ops/${encodeURIComponent(m[1])}`;
}

/** The schema of the attribute `schema`: parsed JSON, or null when the text is not JSON. */
export function parseSchema(text) {
  if (text == null || text === "") return [];
  try { return JSON.parse(text); } catch { return null; }
}

const option = (o) => (o && typeof o === "object" ? { value: str(o.value), label: o.label == null ? undefined : str(o.label), labelKey: o.labelKey == null ? undefined : str(o.labelKey) }
  : { value: str(o), label: str(o), labelKey: undefined });

/**
 * The schema normalized: a list of fields `{name, kind, label, labelKey, required, default, hint,
 * hintKey, options, multiple, refType, include}`. An entry without a name is left out, a name
 * given twice counts once (the first); an unknown kind is `text`; a `ref` without `refType` is
 * left out (it could list nothing).
 */
export function readSchema(raw) {
  const seen = new Set(), out = [];
  for (const f of Array.isArray(raw) ? raw : []) {
    if (!f || typeof f !== "object" || typeof f.name !== "string" || !f.name || seen.has(f.name)) continue;
    const kind = FIELD_KINDS.includes(f.kind) ? f.kind : "text";
    if (kind === "ref" && !(typeof f.refType === "string" && f.refType)) continue;
    seen.add(f.name);
    out.push({
      name: f.name, kind,
      label: f.label == null ? undefined : str(f.label), labelKey: f.labelKey == null ? undefined : str(f.labelKey),
      required: f.required === true,
      default: f.default,
      hint: f.hint == null ? undefined : str(f.hint), hintKey: f.hintKey == null ? undefined : str(f.hintKey),
      options: kind === "enum" ? (Array.isArray(f.options) ? f.options.map(option).filter((o) => o.value !== "") : []) : [],
      multiple: f.multiple === true && (kind === "enum" || PICKED.has(kind)),
      refType: kind === "ref" ? f.refType : undefined,
      include: kind === "principals" ? (Array.isArray(f.include) ? f.include.filter((x) => typeof x === "string") : undefined) : undefined,
    });
  }
  return out;
}

/** An id of a chosen entry (an id, or `{id, …}`). */
const idOf = (v) => (typeof v === "string" ? v : v && typeof v === "object" && typeof v.id === "string" ? v.id : "");
/** A raw value of a field from a given value: text as text, a boolean, a list of ids or values. */
function rawOf(f, v) {
  if (f.kind === "boolean") return v === true || v === "true";
  if (PICKED.has(f.kind)) return [].concat(v ?? []).filter((x) => idOf(x));
  if (f.kind === "enum" && f.multiple) return [].concat(v ?? []).map(str).filter(Boolean);
  if (f.kind === "secret") return "";
  return v == null ? "" : str(v);
}

/** The raw values of the form: `values` over each field's default (a secret always starts empty). */
export function startValues(schema, values = {}) {
  const given = values && typeof values === "object" ? values : {};
  return Object.fromEntries(schema.map((f) => [f.name, rawOf(f, Object.hasOwn(given, f.name) ? given[f.name] : f.default)]));
}

/** Whether a raw value counts as not set (an empty text, an empty list; a boolean is always set). */
export function isEmpty(f, v) {
  if (f.kind === "boolean") return false;
  if (Array.isArray(v)) return v.length === 0;
  return str(v).trim() === "";
}

/**
 * What stops sending, by field name: "required" for a required field that is not set, "number" for
 * a number field that holds no number, "option" for a value outside the options. The texts are the
 * frame's (`T`). Empty object: nothing stops.
 */
export function checkValues(schema, raw, T = (s) => s) {
  const out = {};
  for (const f of schema) {
    const v = raw?.[f.name];
    if (isEmpty(f, v)) { if (f.required) out[f.name] = T("Fill in this field."); continue; }
    if (f.kind === "number" && !Number.isFinite(Number(str(v).trim().replace(",", ".")))) out[f.name] = T("Enter a number.");
    if (f.kind === "enum" && f.options.length) {
      const known = new Set(f.options.map((o) => o.value));
      if ([].concat(v).some((x) => !known.has(x))) out[f.name] = T("Choose one of the options.");
    }
  }
  return out;
}

/**
 * The JSON body of the operation: every field that is set, each as its kind sends it (text as
 * written, a number as a number, a date as `YYYY-MM-DD`, a choice as its value, a picked field as
 * one id or, with `multiple`, a list of ids); fields not set are left out. A boolean is always sent.
 * `dryRunParam` (a parameter name) goes with `dryRun` (true for a dry run, false otherwise) unless a
 * field of that name is in the schema.
 */
export function operationBody(schema, raw, { dryRunParam = null, dryRun = false } = {}) {
  const body = {};
  for (const f of schema) {
    const v = raw?.[f.name];
    if (f.kind === "boolean") { body[f.name] = v === true; continue; }
    if (isEmpty(f, v)) continue;
    if (PICKED.has(f.kind)) { const ids = [].concat(v).map(idOf).filter(Boolean); body[f.name] = f.multiple ? ids : ids[0]; }
    else if (f.kind === "enum") body[f.name] = f.multiple ? [].concat(v) : str(v);
    else if (f.kind === "number") body[f.name] = Number(str(v).trim().replace(",", "."));
    else if (f.kind === "secret") body[f.name] = str(v);
    else if (f.kind === "date") body[f.name] = str(v).trim();
    else body[f.name] = str(v);
  }
  if (dryRunParam && !schema.some((f) => f.name === dryRunParam)) body[dryRunParam] = dryRun === true;
  return body;
}

/** The values to read back (`values`): the raw values of the form, secrets left out, picked fields
 *  as ids (a list with `multiple`, one id or null otherwise). */
export function shownValues(schema, raw) {
  const out = {};
  for (const f of schema) {
    if (f.kind === "secret") continue;
    const v = raw?.[f.name];
    if (PICKED.has(f.kind)) { const ids = [].concat(v ?? []).map(idOf).filter(Boolean); out[f.name] = f.multiple ? ids : ids[0] ?? null; }
    else if (f.kind === "enum" && f.multiple) out[f.name] = [].concat(v ?? []);
    else out[f.name] = v;
  }
  return out;
}

/** The values after sending: the start values again (defaults), or with `keep` the values as they
 *  are; secrets are emptied either way. */
export function clearedValues(schema, raw, keep = false) {
  if (!keep) return startValues(schema, {});
  return Object.fromEntries(schema.map((f) => [f.name, f.kind === "secret" ? "" : raw?.[f.name]]));
}

/** The detail of the event `failed`: `{ error: { id, params, hint } }` (id null for a failure
 *  without an error body, e.g. no answer). */
export function errorDetail(e) {
  return { error: { id: e?.error_id ?? null, params: e?.params && typeof e.params === "object" ? e.params : {}, hint: e?.hint ?? null } };
}

/** The field an error names in `params.field`, if it is a field of the schema; else null. */
export function errorField(e, schema) {
  const name = e?.params?.field;
  return typeof name === "string" && schema.some((f) => f.name === name) ? name : null;
}

/** A text of a field (or an option): `key` in the module's texts `mt`, else `fallback`. */
export function fieldText(key, fallback, mt) {
  return moduleText(key, mt) ?? (fallback == null ? null : str(fallback));
}

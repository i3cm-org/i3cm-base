// Logic of the version history without DOM: an object state (GET /v1/objects/{id}[?at=v]) as
// comparable rows, and the differences between two states.

/** A value as text for display and comparison (money, lists, records, null). */
export function showValue(v) {
  if (v === undefined) return "";
  if (v === null) return "∅";
  if (Array.isArray(v)) return v.map(showValue).join(", ");
  if (typeof v === "object") {
    if (v.amount != null && v.currency) return `${v.amount} ${v.currency}`;
    return JSON.stringify(v);
  }
  return String(v);
}

/** Stable text of a value for comparing (key order of records does not count). */
function canon(v) {
  if (v === undefined) return undefined;
  if (v === null || typeof v !== "object") return JSON.stringify(v);
  if (Array.isArray(v)) return `[${v.map(canon).join(",")}]`;
  return `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon(v[k])}`).join(",")}}`;
}

/**
 * The rows of a state: system fields (`_room`, `_deleted`, `_content`, `_texts`), one row per
 * type the object carries (`type`, value: implied or own) and one per attribute (`attr`).
 * Keys are unique: `@room`, `type:ns:T`, `ns:T.attr`.
 */
export function rows(state) {
  if (!state) return [];
  const out = [
    { key: "@room", group: "system", label: "_room", value: state.room ?? null },
    { key: "@deleted", group: "system", label: "_deleted", value: !!state.deleted },
    { key: "@content", group: "system", label: "_content", value: state.content ? { filename: state.content.filename ?? null, mediaType: state.content.mediaType ?? null, size: state.content.size ?? null, sha256: state.content.sha256 ?? null } : null },
    { key: "@texts", group: "system", label: "_texts", value: [...(state.texts ?? [])].map((t) => (typeof t === "string" ? t : t.textType ?? t.type ?? JSON.stringify(t))).sort() },
  ];
  for (const t of [...(state.types ?? [])].sort((a, b) => a.type.localeCompare(b.type)))
    out.push({ key: `type:${t.type}`, group: "type", type: t.type, label: t.type, value: t.implied ? "implied" : "own" });
  for (const p of [...(state.parts ?? [])].sort((a, b) => a.type.localeCompare(b.type)))
    for (const k of Object.keys(p.attributes ?? {}).sort())
      out.push({ key: `${p.type}.${k}`, group: "attr", type: p.type, attr: k, label: k, value: p.attributes[k] });
  return out;
}

/**
 * Differences from state `a` (older) to `b` (newer): every row of either side with `kind`
 * `added`, `removed`, `changed` or `same`, `before` and `after`. Order: system, types, then
 * attributes by type and name. A null attribute counts as absent.
 */
export function diffStates(a, b) {
  const clean = (rs) => new Map(rs.filter((r) => !(r.group === "attr" && r.value == null)).map((r) => [r.key, r]));
  const ra = clean(rows(a)), rb = clean(rows(b));
  const order = { system: 0, type: 1, attr: 2 };
  const keys = [...new Set([...ra.keys(), ...rb.keys()])];
  const out = keys.map((k) => {
    const x = ra.get(k), y = rb.get(k), r = y ?? x;
    const kind = !x ? "added" : !y ? "removed" : canon(x.value) === canon(y.value) ? "same" : "changed";
    return { key: k, group: r.group, type: r.type ?? null, attr: r.attr ?? null, label: r.label, kind, before: x?.value, after: y?.value };
  });
  out.sort((p, q) => order[p.group] - order[q.group] || String(p.type ?? "").localeCompare(String(q.type ?? "")) || p.label.localeCompare(q.label));
  return out;
}

/** Count of changes by kind ({added, removed, changed}). */
export function changeCount(diff) {
  const c = { added: 0, removed: 0, changed: 0 };
  for (const d of diff) if (d.kind in c) c[d.kind]++;
  return c;
}

/**
 * Versions newest first, each with the version before it (`previous`, null for the first one in
 * the list: also when older versions are on a page not read yet).
 */
export function versionList(list) {
  const asc = [...(list ?? [])].sort((a, b) => a.version - b.version);
  return asc.map((v, i) => ({ ...v, previous: i ? asc[i - 1].version : null })).reverse();
}

// Logic of the module console without DOM: what an activation will grant, in which order
// modules have to be activated, and what the registry offers next to what is installed.
// The preview is read from the catalog (GET /v1/catalog lists installed modules, active or not) and
// checked with a dry run of the activation where the server can run one (POST
// /v1/modules/{m}/activate?dry_run=true); the answer of the activation itself stays what counts.

/** The module a qualified name belongs to (`dms:Document` → `dms`), as the kernel reads it. */
export const moduleOf = (name) => String(name ?? "").split(":")[0];

/**
 * Every right the profiles of module `name` would bring, coloured as the kernel colours the
 * answer of the activation: `red` for a plus right outside the module's own rooms or on types of
 * other modules (`*` included), `green` otherwise. Profiles of other modules are not touched.
 * Returns null when the catalog does not know the module.
 */
export function rightsPreview(catalog, name) {
  const m = (catalog?.modules ?? []).find((x) => x.name === name);
  if (!m) return null;
  const rooms = new Set(m.rooms ?? []);
  const out = [];
  // what the server does not list as rights but grants all the same: a guardian profile may do
  // everything, an included profile of another module brings that module's rights, a carrier
  // of the module may get a profile of another module. Marked `extra` (not compared with the answer)
  for (const p of m.profiles ?? []) {
    if (p.guardian) out.push({ profile: p.name, sign: "+", art: ["guardian"], types: ["*"], room: "root", when: null, color: "red", reasons: ["guardian"], extra: true });
    for (const inc of p.includes ?? []) if (moduleOf(inc) !== name)
      out.push({ profile: p.name, sign: "+", art: ["includes"], types: [inc], room: "—", when: null, color: "red", reasons: ["foreign-include"], extra: true });
  }
  for (const c of m.carriers ?? []) for (const prof of c.profiles ?? []) if (moduleOf(prof) !== name)
    out.push({ profile: `${c.name} (carrier)`, sign: "+", art: ["assigned"], types: [prof], room: "—", when: null, color: "red", reasons: ["foreign-carrier-profile"], extra: true });
  for (const p of m.profiles ?? []) {
    for (const r of p.rights ?? []) {
      const types = r.types ?? [];
      const foreign = !rooms.has(r.room) || types.some((t) => t === "*" || moduleOf(t) !== name);
      const reasons = [];
      if (!rooms.has(r.room)) reasons.push(r.room === "root" ? "root" : "room");
      if (types.some((t) => t === "*")) reasons.push("any-type");
      else if (types.some((t) => moduleOf(t) !== name)) reasons.push("foreign-type");
      out.push({ profile: p.name, sign: r.sign, art: r.art ?? [], types, room: r.room, when: r.when ?? null,
        color: foreign && r.sign === "+" ? "red" : "green", reasons: foreign ? reasons : [] });
    }
  }
  return out;
}

/**
 * What else an activation of `name` creates: rooms, profiles (with their includes), carriers
 * (agent accounts of the module with their profiles) and types that imprint themselves on
 * existing objects (the activation attaches them to every matching object).
 */
export function activationPlan(catalog, name) {
  const m = (catalog?.modules ?? []).find((x) => x.name === name);
  if (!m) return null;
  return {
    module: name,
    requires: m.requires ?? [],
    rooms: m.rooms ?? [],
    profiles: (m.profiles ?? []).map((p) => ({ name: p.name, includes: p.includes ?? [], guardian: !!p.guardian })),
    carriers: (m.carriers ?? []).map((c) => ({ name: c.name, profiles: c.profiles ?? [] })),
    imprints: (catalog.types ?? []).filter((t) => moduleOf(t.name) === name && (t.imprintsOn ?? []).length)
      .map((t) => ({ type: t.name, on: t.imprintsOn })),
    developmentOnly: !!m.developmentOnly,
  };
}

/**
 * Modules that must be active before `name`, in an order that works (dependencies first):
 * only those not active yet, `name` itself last. `modules` is the answer of GET /v1/modules.
 * A module that is not installed is listed under `missing`; a cycle under `cycle`.
 */
export function activationOrder(modules, name) {
  const by = new Map((modules ?? []).map((m) => [m.name, m]));
  const order = [], missing = [], seen = new Set(), stack = new Set();
  let cycle = null;
  const visit = (n) => {
    if (seen.has(n)) return;
    if (stack.has(n)) { if (!cycle) { const path = [...stack]; cycle = [...path.slice(path.indexOf(n)), n]; } return; }
    const m = by.get(n);
    if (!m) { if (!missing.includes(n)) missing.push(n); return; }
    if (m.active && n !== name) { seen.add(n); return; }
    stack.add(n);
    for (const r of m.requires ?? []) visit(r);
    stack.delete(n);
    seen.add(n);
    order.push(n);
  };
  visit(name);
  return { order, missing, cycle };
}

/** Compare two dotted version strings numerically where they are numbers (`0.10.0` > `0.9.2`). */
export function compareVersions(a, b) {
  // SemVer: build metadata (+…) does not count; a prerelease (-…) sorts below its release and
  // compares by dot-separated identifiers, numbers numerically
  const split = (v) => { const [core, pre] = String(v ?? "").split("+")[0].split(/-(.*)/s); return { core: core.split("."), pre: pre ? pre.split(".") : null }; };
  const A = split(a), B = split(b);
  const c = compareIds(A.core, B.core, true);
  if (c) return c;
  if (!A.pre || !B.pre) return A.pre === B.pre ? 0 : A.pre ? -1 : 1;
  return compareIds(A.pre, B.pre, false);
}
function compareIds(pa, pb, core) {
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const x = pa[i], y = pb[i];
    if (x === undefined || y === undefined) { if (core) { if (Number(x ?? 0) !== Number(y ?? 0)) return Number(x ?? 0) < Number(y ?? 0) ? -1 : 1; continue; } return x === undefined ? -1 : 1; }
    const nx = /^\d+$/.test(x), ny = /^\d+$/.test(y);
    const c = nx && ny ? Number(x) - Number(y) : x.localeCompare(y);
    if (c) return c < 0 ? -1 : 1;
  }
  return 0;
}

/**
 * The registry (GET /v1/operator/registry: [{name, version, requires, …}]) by module, newest
 * version first, with whether the module is installed (GET /v1/modules). `installed` says only that
 * a module of that name is there; the operator page has no tenant session to ask for versions.
 */
export function registryView(registry, installed) {
  const have = new Set((installed ?? []).map((m) => m.name));
  const by = new Map();
  for (const e of registry ?? []) {
    if (!e?.name) continue;
    (by.get(e.name) ?? by.set(e.name, []).get(e.name)).push(e);
  }
  return [...by.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, list]) => {
    const versions = list.map((e) => e.version).sort((a, b) => compareVersions(b, a));
    const latest = list.find((e) => e.version === versions[0]);
    return { name, versions, latest: versions[0], requires: latest?.requires ?? [], installed: have.has(name), signedBy: latest?.key ?? null };
  });
}

/**
 * The rights of the catalog preview as the server's dry run answered them: rows the server lists
 * take its colour (sign, condition and reasons stay from the catalog, which the answer does not
 * carry), rows only the server lists are added, rows the server does not list are left out.
 * Rows marked `extra` (not listed by the server) are kept as they are. Each row says where its
 * colour comes from (`source`: "server" or "catalog").
 */
export function mergeRights(preview, answered) {
  const key = (r) => JSON.stringify([r.profile, [...(r.art ?? [])].sort(), [...(r.types ?? [])].sort(), r.room]);
  const left = new Map();
  for (const r of answered ?? []) (left.get(key(r)) ?? left.set(key(r), []).get(key(r))).push(r);
  const out = [];
  for (const r of preview ?? []) {
    if (r.extra) { out.push({ ...r, source: "catalog" }); continue; }
    const y = left.get(key(r))?.shift();
    // red by the server's judgement: the catalog's reasons, or that the server says so
    if (y) out.push({ ...r, color: y.color === "red" ? "red" : "green", reasons: y.color === "red" ? (r.reasons?.length ? r.reasons : ["server"]) : [], source: "server" });
  }
  for (const list of left.values()) for (const y of list)
    out.push({ profile: y.profile, sign: null, art: y.art ?? [], types: y.types ?? [], room: y.room, when: null, color: y.color === "red" ? "red" : "green", reasons: y.color === "red" ? ["server"] : [], source: "server" });
  return out;
}

/**
 * The version state of an installed module (GET /v1/modules): the version loaded, and a later
 * installed one that takes effect after the next start (`pending`).
 */
export function versionOf(m) {
  return { version: m?.version ?? null, sha256: m?.sha256 ?? null, bundled: !!m?.bundled,
    // another package installed after the loaded one (also the same version, built anew)
    pending: m?.latest?.version && (m.latest.version !== m.version || (m.latest.sha256 && m.sha256 && m.latest.sha256 !== m.sha256)) ? m.latest.version : null };
}

/**
 * Differences between the preview and the rights the server reports after the activation
 * (`rights: [{profile, art, types, room, color}]`): entries only on one side, or with another
 * colour. Empty when the preview was right.
 */
export function compareRights(preview, answered) {
  preview = (preview ?? []).filter((r) => !r.extra);
  const key = (r) => JSON.stringify([r.profile, [...(r.art ?? [])].sort(), [...(r.types ?? [])].sort(), r.room]);
  const count = (list) => { const m = new Map(); for (const r of list ?? []) { const k = key(r); (m.get(k) ?? m.set(k, []).get(k)).push(r); } return m; };
  const a = count(preview), b = count(answered), out = [];
  for (const k of new Set([...a.keys(), ...b.keys()])) {
    const xs = a.get(k) ?? [], ys = b.get(k) ?? [];
    const n = Math.max(xs.length, ys.length);
    for (let i = 0; i < n; i++) {
      const x = xs[i], y = ys[i];
      if (!x) out.push({ kind: "server-only", right: y });
      else if (!y) out.push({ kind: "preview-only", right: x });
      else if (x.color !== y.color) out.push({ kind: "color", right: y, preview: x.color, server: y.color });
    }
  }
  return out;
}

/**
 * The modules loaded in this page whose version changed since `before` (name -> version, from an
 * earlier GET /v1/modules) according to `mods` (a new answer): their code cannot be loaded beside
 * the old one, so the page has to be reloaded.
 */
export function updatedModules(before, mods, loaded) {
  return (Array.isArray(mods) ? mods : []).filter((m) => m && loaded.has(m.name) && before.get(m.name) != null && m.version != null && m.version !== before.get(m.name)).map((m) => m.name);
}

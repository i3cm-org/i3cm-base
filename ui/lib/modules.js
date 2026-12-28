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
export function rightsPreview(catalog, name, opts = {}) {
  const m = (catalog?.modules ?? []).find((x) => x.name === name);
  if (!m) return null;
  const rooms = new Set((m.rooms ?? []).map((r) => (r && typeof r === "object" ? r.path : r)));
  // a server with room kinds and seats (opts.rooms): profiles at seats have no room of their own,
  // rights may stand without types (in the whole room), and a missing sign is a plus
  const seated = opts.rooms ? seatProfiles(m) : new Set();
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
    const seat = seated.has(p.name);
    for (const r of p.rights ?? []) {
      const types = r.types ?? [], art = r.art ?? [];
      const reasons = [];
      // the room of a seat is a room of the module's kind: no reason by the room
      if (!seat && !rooms.has(r.room)) reasons.push(r.room === "root" ? "root" : "room");
      if (types.some((t) => t === "*")) reasons.push("any-type");
      else if (types.some((t) => moduleOf(t) !== name)) reasons.push("foreign-type");
      const typeless = !!opts.rooms && !types.length && art.some((a) => ROOM_ARTS.includes(a));
      if (opts.rooms) {
        if (seat && art.some((a) => RESERVED_SEAT_ARTS.includes(a))) reasons.push("reserved-art");
        if (typeless) reasons.push("rights.room_art_broad");
        if (art.includes("write") && types.includes("base:Folder")) reasons.push("rights.folder_broad");
      }
      const plus = opts.rooms ? (r.sign ?? "+") === "+" : r.sign === "+";
      const row = { profile: p.name, sign: r.sign, art, types, room: seat ? null : r.room, when: r.when ?? null,
        color: reasons.length && plus ? "red" : "green", reasons };
      if (seat) row.seat = true;
      if (typeless) row.typeless = true;
      out.push(row);
    }
  }
  return out;
}

/** Kinds of rights that stand without types for the whole room (a room right). */
export const ROOM_ARTS = ["place", "remove", "delete", "freeze"];
/** Kinds of rights reserved at seats: red in a profile of a seat. */
export const RESERVED_SEAT_ARTS = ["grant", "place", "remove"];

/** The profiles of module `m` that stand at a seat of one of its room kinds (qualified names). */
export function seatProfiles(m) {
  const out = new Set();
  for (const k of m?.roomKinds ?? []) for (const s of k?.seats ?? []) for (const p of s?.profiles ?? [])
    if (typeof p === "string") out.add(p.includes(":") ? p : `${m.name}:${p}`);
  return out;
}

/** A title of the catalog in `lang`: a string as it is; `{de, en}` in `lang`, else English, else the first. */
export function titleOf(t, lang = "en") {
  if (t == null) return "";
  if (typeof t !== "object") return String(t);
  return String(t[lang] ?? t.en ?? Object.values(t)[0] ?? "");
}

/**
 * Whether the columns sign and condition are needed: only when a row carries `-` or `block` as
 * its sign, or a condition. `+` and no sign (rows only the server lists) do not count.
 */
export function showsConditions(rows) {
  return (rows ?? []).some((r) => r?.sign === "-" || r?.sign === "block" || (r?.when != null && r.when !== ""));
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
    // room kinds with their seats (titles as the catalog gives them, in both languages)
    roomKinds: (Array.isArray(m.roomKinds) ? m.roomKinds : []).filter((k) => k && typeof k === "object").map((k) => ({
      name: k.name, title: k.title ?? k.name, retired: !!k.retired,
      seats: (Array.isArray(k.seats) ? k.seats : []).filter((x) => x && typeof x === "object").map((x) => ({
        name: x.name, title: x.title ?? x.name, profiles: x.profiles ?? [], fill: x.fill ?? null, single: !!x.single, operation: x.operation ?? null })),
    })),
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
    // red by the server's judgement: its own reasons, the catalog's, or that the server says so
    if (y) out.push({ ...r, color: y.color === "red" ? "red" : "green", reasons: y.color === "red" ? (reasonsOf(y) ?? (r.reasons?.length ? r.reasons : ["server"])) : [], source: "server" });
  }
  for (const list of left.values()) for (const y of list) {
    const row = { profile: y.profile, sign: null, art: y.art ?? [], types: y.types ?? [], room: y.room, when: null, color: y.color === "red" ? "red" : "green", reasons: y.color === "red" ? (reasonsOf(y) ?? ["server"]) : [], source: "server" };
    if (y.seat === true || y.room === null) row.seat = true;
    out.push(row);
  }
  return out;
}
/** The reasons a server row names itself (`reasons: [...]` or `reason`), or null. */
const reasonsOf = (y) => {
  const list = (Array.isArray(y?.reasons) ? y.reasons : y?.reason != null ? [y.reason] : []).filter((x) => typeof x === "string" && x);
  return list.length ? list : null;
};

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

// ---- reports of a module sync: withdrawals and notices ----------------------------------------
// A dry run of an installation and the report of a sync list entries
// `{tenant, module, id, params, description, hint, withdraws}`. The ids below are known and
// grouped in this order; others are shown as the server names them, after the known ones.

/** Ids that always withdraw something (unless the entry says `withdraws: false`). */
export const WITHDRAWAL_IDS = ["seats.removed", "seats.profile_removed", "profiles.retired", "rooms.retired",
  "rooms.retire_not_empty", "carriers.retired", "block_removed", "block_held"];
/** The order of known ids. */
export const REPORT_ORDER = ["seats.removed", "seats.profile_removed", "seats.single_violated", "profiles.retired",
  "rooms.retired", "rooms.retire_not_empty", "carriers.retired", "block_removed", "block_held",
  "folders.compartment_added", "folders.compartment_released", "types.supertype_added"];

/** Whether a report entry withdraws something (rights, seats, profiles, rooms, carriers). */
export function isWithdrawal(e) {
  if (e?.withdraws === true) return true;
  return e?.withdraws !== false && WITHDRAWAL_IDS.includes(e?.id);
}

/**
 * The well-formed entries of a report: an array of entries, or an object carrying one under
 * `report`, `entries` or `withdrawals`. Entries without an id are dropped.
 */
export function reportEntries(answer) {
  const list = Array.isArray(answer) ? answer
    : ["report", "entries", "withdrawals"].map((k) => answer?.[k]).find(Array.isArray) ?? [];
  return list.filter((e) => e && typeof e === "object" && typeof e.id === "string" && e.id);
}

/**
 * A report grouped for display: `withdrawals` first, then `notices`; in each, one group per id,
 * known ids in REPORT_ORDER, unknown ones after them in the order they came. Each group:
 * `{id, known, entries}`.
 */
export function reportView(entries) {
  const group = (list) => {
    const by = new Map();
    for (const e of list) (by.get(e.id) ?? by.set(e.id, []).get(e.id)).push(e);
    const known = REPORT_ORDER.filter((id) => by.has(id)).map((id) => ({ id, known: true, entries: by.get(id) }));
    const other = [...by.keys()].filter((id) => !REPORT_ORDER.includes(id)).map((id) => ({ id, known: false, entries: by.get(id) }));
    return [...known, ...other];
  };
  const all = reportEntries(entries);
  return { withdrawals: group(all.filter(isWithdrawal)), notices: group(all.filter((e) => !isWithdrawal(e))) };
}

/** The parameters of an entry as lines `key: value` (objects as JSON). */
export function paramLines(params) {
  if (!params || typeof params !== "object") return [];
  return Object.entries(params).map(([k, v]) => `${k}: ${v != null && typeof v === "object" ? JSON.stringify(v) : String(v)}`);
}

/**
 * The last sync report of a module (`lastSync` of GET /v1/modules): `{at, entries}`, or null when
 * the server names none. `lastSync` is a list of entries or an object with them (and a time `at`).
 */
export function lastSyncOf(m) {
  const s = m?.lastSync;
  if (s == null) return null;
  if (Array.isArray(s)) return { at: null, entries: reportEntries(s) };
  if (typeof s !== "object") return null;
  return { at: typeof s.at === "string" ? s.at : null, entries: reportEntries(s) };
}

/**
 * The module an error comes from, when its id is in the namespace of one of `modules` (names of
 * installed modules other than base): such an error is a module's refusal, for example from a
 * hook. Null for errors of the server (`lock.held`, `seat.…`).
 */
export function moduleOfError(e, modules) {
  const id = typeof e?.error_id === "string" ? e.error_id : "";
  const i = id.indexOf(".");
  if (i <= 0) return null;
  const ns = id.slice(0, i);
  return ns !== "base" && (modules ?? []).includes(ns) ? ns : null;
}

/** The features a server names in GET /v1/version (an empty list when it names none). */
export function featuresOf(version) {
  return Array.isArray(version?.features) ? version.features.filter((f) => typeof f === "string") : [];
}
/** Whether the features name room kinds or seats: the activation preview shows seats and the new reasons. */
export const roomFeatures = (features) => (features ?? []).some((f) => f === "room-kinds" || f === "seats");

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
  // profiles only the module's carriers hold (and no seat) are no profiles of people
  const carried = new Set((m.carriers ?? []).flatMap((c) => (Array.isArray(c?.profiles) ? c.profiles : [])));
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
    const atSeat = seated.has(p.name);
    const person = !carried.has(p.name) || atSeat;
    for (const r of p.rights ?? []) {
      const types = r.types ?? [], art = r.art ?? [];
      // a right of a seat profile without a room acts at the room of the seat (a room of the
      // module's kind): no reason by the room; one that names a room is judged by it
      const seat = atSeat && (r.room == null || r.room === "");
      // on such a server a right without a room has no fixed room: it acts only where its profile
      // is assigned, so it names no room of another module either
      const unfixed = !seat && !!opts.rooms && (r.room == null || r.room === "");
      const reasons = [];
      if (!seat && !unfixed && !rooms.has(r.room)) reasons.push(r.room === "root" ? "root" : "room");
      if (types.some((t) => t === "*")) reasons.push("any-type");
      else if (types.some((t) => moduleOf(t) !== name)) reasons.push("foreign-type");
      const typeless = !!opts.rooms && !types.length && art.some((a) => ROOM_ARTS.includes(a));
      if (opts.rooms) {
        if (atSeat && art.some((a) => RESERVED_SEAT_ARTS.includes(a))) reasons.push("reserved-art");
        if (typeless) reasons.push("rights.room_art_broad");
        if (person && art.includes("write") && types.includes("base:Folder")) reasons.push("rights.folder_broad");
      }
      const plus = opts.rooms ? (r.sign ?? "+") === "+" : r.sign === "+";
      const row = { profile: p.name, sign: r.sign, art, types, room: seat || unfixed ? null : r.room, when: r.when ?? null,
        color: reasons.length && plus ? "red" : "green", reasons };
      if (seat) row.seat = true;
      if (unfixed) row.unfixed = true;
      if (typeless) row.typeless = true;
      out.push(row);
    }
  }
  return out;
}

/**
 * Reasons only the browser judges (the server's dry run does not mark them yet): a row red for one
 * of them stays red when the server answers it green, and that is no deviation of the answer.
 */
export const BROWSER_REASONS = ["reserved-art", "rights.room_art_broad", "rights.folder_broad"];
/** Kinds of rights that stand without types for the whole room (a room right). */
export const ROOM_ARTS = ["place", "remove", "delete", "freeze"];
/** Kinds of rights reserved at seats: red in a profile of a seat. */
export const RESERVED_SEAT_ARTS = ["grant", "place", "remove"];

/**
 * The profiles of module `m` that stand at a seat of one of its room kinds (qualified names), with
 * the module's own profiles they include: those act at the room of the seat as well.
 */
export function seatProfiles(m) {
  const out = new Set();
  const list = (x) => (Array.isArray(x) ? x : []);
  const q = (p) => (p.includes(":") ? p : `${m.name}:${p}`);
  for (const k of list(m?.roomKinds)) for (const s of list(k?.seats)) for (const p of list(s?.profiles))
    if (typeof p === "string") out.add(q(p));
  const byName = new Map(list(m?.profiles).filter((p) => typeof p?.name === "string").map((p) => [q(p.name), p]));
  for (const name of out) for (const inc of list(byName.get(name)?.includes))
    if (typeof inc === "string" && byName.has(q(inc))) out.add(q(inc));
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
    // a fixed room may carry a kind: `{path, kind}`, shown as "path (kind)"
    rooms: (m.rooms ?? []).map((r) => (r && typeof r === "object" ? (r.kind ? `${r.path} (${r.kind})` : String(r.path ?? "")) : r)),
    profiles: (m.profiles ?? []).map((p) => ({ name: p.name, includes: p.includes ?? [], guardian: !!p.guardian })),
    carriers: (m.carriers ?? []).map((c) => ({ name: c.name, profiles: c.profiles ?? [] })),
    imprints: (catalog.types ?? []).filter((t) => moduleOf(t.name) === name && (t.imprintsOn ?? []).length)
      .map((t) => ({ type: t.name, on: t.imprintsOn })),
    developmentOnly: !!m.developmentOnly,
    // room kinds with their seats (titles as the catalog gives them, in both languages)
    roomKinds: (Array.isArray(m.roomKinds) ? m.roomKinds : []).filter((k) => k && typeof k === "object").map((k) => ({
      name: k.name, title: k.title ?? k.name, retired: !!k.retired,
      seats: (Array.isArray(k.seats) ? k.seats : []).filter((x) => x && typeof x === "object").map((x) => ({
        name: x.name, title: x.title ?? x.name, profiles: Array.isArray(x.profiles) ? x.profiles.filter((y) => typeof y === "string") : [], fill: x.fill ?? null, single: !!x.single, operation: x.operation ?? null })),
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

/** A right without a room of its own (at the room of the seat, or where its profile is assigned) comes as null, "" or not at all. */
const roomOf = (v) => (v === "" || v === undefined ? null : v);
/** What tells rights apart when the catalog and the server are compared: profile, arts, types, room. */
const rightKey = (r) => JSON.stringify([r.profile, [...(r.art ?? [])].sort(), [...(r.types ?? [])].sort(), roomOf(r.room)]);

/**
 * The rights of the catalog preview as the server's dry run answered them: rows the server lists
 * take its colour (sign, condition and reasons stay from the catalog, which the answer does not
 * carry), except that a row red in the catalog for a reason only the browser judges
 * (`BROWSER_REASONS`) stays red with those reasons when the server answers green, marked
 * `browserRed`; a red row of the server keeps those reasons beside its own. Rows only the server
 * lists are added, rows the server does not list are left out.
 * Rows marked `extra` (not listed by the server) are kept as they are. Each row says where its
 * colour comes from (`source`: "server" or "catalog"). A right the server names with `room: ""`
 * counts as one without a room (`null`, the room of the seat for a seat profile).
 */
export function mergeRights(preview, answered) {
  const key = rightKey;
  const left = new Map();
  for (const r of answered ?? []) (left.get(key(r)) ?? left.set(key(r), []).get(key(r))).push(r);
  const out = [];
  for (const r of preview ?? []) {
    if (r.extra) { out.push({ ...r, source: "catalog" }); continue; }
    const y = left.get(key(r))?.shift();
    if (!y) continue;
    // the catalog's reasons the server does not judge
    const own = r.color === "red" ? (r.reasons ?? []).filter((x) => BROWSER_REASONS.includes(x)) : [];
    // red by the server's judgement: its own reasons (with the browser's), the catalog's, or that the server says so
    if (y.color === "red") {
      const named = reasonsOf(y);
      out.push({ ...r, color: "red", reasons: named ? [...new Set([...named, ...own])] : (r.reasons?.length ? r.reasons : ["server"]), source: "server" });
      continue;
    }
    // green by the server, but red in the catalog for a reason the server does not judge: stays red
    out.push({ ...r, color: own.length ? "red" : "green", reasons: own, source: "server", ...(own.length ? { browserRed: true } : {}) });
  }
  // the catalog's profiles: those with a row at the seat, and all it knows (a right without a room
  // that only the server lists acts at the room of the seat, or, for a known profile at no seat,
  // where the profile is assigned; an unknown profile is taken as at a seat, as before)
  const own = (preview ?? []).filter((r) => !r.extra);
  const atSeat = new Set(own.filter((r) => r.seat).map((r) => r.profile)), known = new Set(own.map((r) => r.profile));
  for (const list of left.values()) for (const y of list) {
    const row = { profile: y.profile, sign: null, art: y.art ?? [], types: y.types ?? [], room: roomOf(y.room), when: null, color: y.color === "red" ? "red" : "green", reasons: y.color === "red" ? (reasonsOf(y) ?? ["server"]) : [], source: "server" };
    if (y.seat !== true && roomOf(y.room) === null && known.has(y.profile) && !atSeat.has(y.profile)) row.unfixed = true;
    else if (y.seat === true || roomOf(y.room) === null) row.seat = true;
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

// red only by the browser: kept red over the server's green (merged rows), or a catalog row red for
// such reasons alone; a row the server coloured red is the server's, and a green answer differs
const browserOnlyRed = (x) => x.color === "red" && (x.browserRed || (x.source !== "server" && !!x.reasons?.length && x.reasons.every((r) => BROWSER_REASONS.includes(r))));
/**
 * Differences between the preview and the rights the server reports after the activation
 * (`rights: [{profile, art, types, room, color}]`): entries only on one side, or with another
 * colour. Empty when the preview was right. A row red only by the browser's own reasons that the
 * answer lists green is no difference.
 */
export function compareRights(preview, answered) {
  preview = (preview ?? []).filter((r) => !r.extra);
  const key = rightKey;
  const count = (list) => { const m = new Map(); for (const r of list ?? []) { const k = key(r); (m.get(k) ?? m.set(k, []).get(k)).push(r); } return m; };
  const a = count(preview), b = count(answered), out = [];
  for (const k of new Set([...a.keys(), ...b.keys()])) {
    const xs = a.get(k) ?? [], ys = b.get(k) ?? [];
    const n = Math.max(xs.length, ys.length);
    for (let i = 0; i < n; i++) {
      const x = xs[i], y = ys[i];
      if (!x) out.push({ kind: "server-only", right: y });
      else if (!y) out.push({ kind: "preview-only", right: x });
      else if (x.color !== y.color && !(browserOnlyRed(x) && y.color !== "red")) out.push({ kind: "color", right: y, preview: x.color, server: y.color });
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

// ---- reports of a module sync: withdrawals, changes and warnings ------------------------------
// The operator's dry run of an installation (per tenant), the result of a sync (per tenant) and
// `lastSync` of GET /v1/modules carry a report `{changes, withdraws, warnings}`: withdrawals are
// the list `withdraws` (`{id, params}`); changes and warnings are texts or entries with an id.

/** The order of known ids in a report; other ids come after them. */
export const REPORT_ORDER = ["seats.removed", "seats.profile_removed", "seats.single_violated", "profiles.retired",
  "rooms.retired", "rooms.retire_not_empty", "carriers.retired", "block_removed", "block_held",
  "folders.compartment_added", "folders.compartment_released", "types.supertype_added"];

/** An item of a report: a text (`{text}`) or an entry with id, params, description, hint. */
const reportItem = (x) => (typeof x === "string" ? { text: x }
  : x && typeof x === "object" ? { id: typeof x.id === "string" ? x.id : null, params: x.params && typeof x.params === "object" ? x.params : null,
    description: typeof x.description === "string" ? x.description : null, hint: typeof x.hint === "string" ? x.hint : null, text: typeof x.text === "string" ? x.text : null }
  : null);

/**
 * A report in its fixed form `{changes, withdraws, warnings}`, each a list of items; null when
 * `r` is not such an object (none of the three is a list).
 */
export function normalizeReport(r) {
  if (!r || typeof r !== "object" || Array.isArray(r)) return null;
  if (!["changes", "withdraws", "warnings"].some((k) => Array.isArray(r[k]))) return null;
  const list = (k) => (Array.isArray(r[k]) ? r[k].map(reportItem).filter(Boolean) : []);
  return { changes: list("changes"), withdraws: list("withdraws"), warnings: list("warnings") };
}

/** Whether a report has nothing in it. */
export const reportEmpty = (r) => !r || (!r.changes.length && !r.withdraws.length && !r.warnings.length);

/**
 * Items grouped by id: known ids in REPORT_ORDER, other ids after them in the order they came,
 * items without an id last (one group with id null). Each group: `{id, known, items}`.
 */
export function groupById(items) {
  const by = new Map();
  for (const x of items ?? []) { const k = x?.id ?? null; (by.get(k) ?? by.set(k, []).get(k)).push(x); }
  const known = REPORT_ORDER.filter((id) => by.has(id)).map((id) => ({ id, known: true, items: by.get(id) }));
  const other = [...by.keys()].filter((id) => id !== null && !REPORT_ORDER.includes(id)).map((id) => ({ id, known: false, items: by.get(id) }));
  return [...known, ...other, ...(by.has(null) ? [{ id: null, known: false, items: by.get(null) }] : [])];
}

/**
 * The answer of the operator's dry run of an installation
 * (`{dry_run: true, module, version, tenants: [{tenant, name, report}]}`), or null when the answer
 * has another form (then the console cannot say what the installation withdraws).
 */
export function dryRunView(answer) {
  if (!answer || typeof answer !== "object" || answer.dry_run !== true || !Array.isArray(answer.tenants)) return null;
  const tenants = answer.tenants.filter((t) => t && typeof t === "object")
    // a tenant whose report cannot be read has none (null), shown as such
    .map((t) => ({ tenant: t.tenant ?? null, name: t.name ?? t.tenant ?? "", report: normalizeReport(t.report) }));
  return { module: answer.module ?? null, version: answer.version ?? null, tenants };
}

/** The withdrawals of several tenants' reports, each item named with its tenant, grouped by id. */
export function withdrawalsOf(tenants) {
  return groupById((tenants ?? []).flatMap((t) => (t.report?.withdraws ?? []).map((x) => ({ ...x, tenant: t.name || t.tenant }))));
}

/**
 * The result of a forced sync (GET /v1/operator/modules/sync/{job}): `{status, error, tenants}`;
 * per tenant its changes and warnings (texts, or those of its `report`), the modules that failed
 * (errors, the module in `params.module`), `frozenSkipped`, `requiresUnmet` and the report.
 */
export function syncResultView(res) {
  if (!res || typeof res !== "object") return null;
  const tenants = (Array.isArray(res.tenants) ? res.tenants : []).filter((t) => t && typeof t === "object").map((t) => {
    const report = normalizeReport(t.report);
    const list = (k) => (report ? report[k] : Array.isArray(t[k]) ? t[k].map(reportItem).filter(Boolean) : []);
    return { tenant: t.tenant ?? null, name: t.name ?? t.tenant ?? "", changes: list("changes"), warnings: list("warnings"),
      withdraws: report?.withdraws ?? [], report: report ? { ...report } : { changes: list("changes"), withdraws: [], warnings: list("warnings") },
      failed: (Array.isArray(t.failed) ? t.failed : []).filter((f) => f && (typeof f === "object" || typeof f === "string")),
      frozenSkipped: t.frozenSkipped ?? null, requiresUnmet: t.requiresUnmet ?? null };
  });
  return { status: typeof res.status === "string" ? res.status : null, error: res.error ?? null, tenants };
}

/** The parameters of an entry as lines `key: value` (objects as JSON). */
export function paramLines(params) {
  if (!params || typeof params !== "object") return [];
  return Object.entries(params).map(([k, v]) => `${k}: ${v != null && typeof v === "object" ? JSON.stringify(v) : String(v)}`);
}

/** The last sync of a module (`lastSync: {at, report}` of GET /v1/modules), or null. */
export function lastSyncOf(m) {
  const s = m?.lastSync;
  if (!s || typeof s !== "object" || Array.isArray(s)) return null;
  const report = normalizeReport(s.report);
  if (!report) return null;
  return { at: typeof s.at === "string" ? s.at : null, report };
}

/**
 * Namespaces of the server's own error ids, never taken for a module's (see moduleOfError). An
 * approximation: the namespaces of the server's table of hints, and those of rooms, folders and
 * seats.
 */
export const KERNEL_ERROR_NAMESPACES = ["account", "after", "agent", "aspect", "assignment", "assurance", "attribute", "auth",
  "backup", "base", "blockers", "bridge", "carrier", "carriers", "catalog", "check", "claim", "clone", "color", "config", "content",
  "create", "database", "deployment", "device", "drone", "droneconfig", "ends", "events", "failure", "filter", "folder", "folders",
  "generator", "grant", "group", "hide", "host", "i18n", "icon", "idempotency", "index", "install", "instance", "integrity",
  "invitation", "list", "lock", "membership", "module", "module_sync", "move", "object", "objects", "operation", "operator", "order",
  "page", "pane", "park", "path", "personal", "placement", "precondition", "profile", "profiles", "purge", "qr", "query", "redact",
  "reference", "registry", "repair", "report", "request", "restore", "rights", "room", "roomkind", "rooms", "search", "seat", "seats",
  "server", "settings", "signin", "tab", "template", "tenant", "text", "ticket", "time", "token", "tool", "tools", "tx", "type",
  "types", "upgrade", "upload", "value", "version", "via", "wopi", "worker", "write"];

/**
 * The module an error comes from, or null for errors of the server. An error whose id is in a
 * namespace of the server's own errors is the server's, even when it names a module in
 * `params.module` (the server does so on refusing an activation). Otherwise `params.module`
 * names the module, or (a guess) the namespace of the id when that is an installed module other
 * than base.
 */
export function moduleOfError(e, modules) {
  const id = typeof e?.error_id === "string" ? e.error_id : "";
  const i = id.indexOf(".");
  const ns = i > 0 ? id.slice(0, i) : "";
  if (ns && KERNEL_ERROR_NAMESPACES.includes(ns)) return null;
  if (typeof e?.params?.module === "string" && e.params.module) return e.params.module;
  return ns && ns !== "base" && (modules ?? []).includes(ns) ? ns : null;
}

/** The features a server names in GET /v1/version (an empty list when it names none; see lib/features.js). */
export { featuresOf } from "./features.js";
/** Whether the features name room kinds or seats: the activation preview shows seats and the new reasons. */
export const roomFeatures = (features) => (features ?? []).some((f) => f === "room-kinds" || f === "seats");

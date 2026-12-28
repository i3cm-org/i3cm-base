// Seats of a room with a room kind (<base-room-seats>) and fields derived from seats: what does not
// need a DOM (pure, testable with node --test).
//   seatsAnswer(raw)                   the answer of GET /v1/rooms/{id}/seats, normalized
//   may(m, key)                        a right in `_may`: only an explicit false says no
//   seatView(seat, opts, T)            one row: holders, the hidden-holders line, the actions offered
//   needsProfiles(seat)                whether the picker must ask GET /v1/profiles for `assign`
//   holderPickerType(seat, assignOf, module)  the type the holder picker lists (base:Carrier or base:Account)
//   seatRequest(kind, args)            the request of an action: { path, init }
//   replaceOrder(room, seat, old, new) "Replace…": unseat and seat in one order
//   confirmTexts(kind, args, T)        the question before removing a holder or leaving a seat
//   seatRefusal(e)                     what to do after an error: reload, offer the operation
//   servingKinds(catalog, types)       room kinds whose `serves.type` is one of these types
//   roomOfObject(obj, via)             the room an object names in its attribute `via`, if any
//   derivedSeats(field)                the seats a derived field follows ("kind/seat" keys)
//   derivedNote(field, titles, T)      "through seat {title}" / "through the seats {list}"
//   seatGroupIcon(item)                the icon of an entry of a list: a seat group shows as a seat
//   mySeatsAnswer(raw)                 the answer of GET /v1/me/seats ({seats}), normalized ("My seats")
//   mySeatView(row, T)                 one row of "My seats": links, via, whether "Leave seat" is offered
//   focusAfterLeave(rows, key, left)   where the focus goes after leaving a seat in "My seats"
import { fill, plural } from "./frame-texts.js";

const id = (T) => (typeof T === "function" ? T : (s) => s);

/** A right in `_may`: true unless the server said false. Absent (not sent, not read yet) is
 *  unknown: the action is offered and the server decides when it runs. */
export const may = (m, key) => !(m && typeof m === "object" && m[key] === false);

const str = (v) => (typeof v === "string" ? v : v == null ? "" : String(v));
const num = (v) => (Number.isFinite(v) && v > 0 ? Math.floor(v) : 0);

/** The name a holder is shown by: its display name, title or name, else its id. */
export function holderName(h) {
  return str(h?.displayName || h?.title || h?.name || h?.id);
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

/** A profile of a seat as the answer names it (an object with name, title, rights, assign; a bare
 *  name is taken too). `assign` is undefined when the answer does not carry it (then the picker
 *  asks `GET /v1/profiles`), null when it carries none. */
function profileOf(p) {
  if (typeof p === "string") return { name: p, title: p, rights: [], assign: undefined };
  const name = str(p?.name);
  const assign = p && typeof p === "object" && Object.hasOwn(p, "assign") ? p.assign ?? null : undefined;
  return { name, title: str(p?.title || name), rights: Array.isArray(p?.rights) ? p.rights : [], assign };
}

/** The operation of a seat: `{name, title}` in the answer (`"<module>:<op>"`); a bare name is taken too. */
function operationOf(s) {
  const o = s?.operation;
  if (typeof o === "string" && o) return { name: o, title: str(s.operationTitle) };
  if (o && typeof o === "object" && typeof o.name === "string" && o.name) return { name: o.name, title: str(o.title || s.operationTitle) };
  return { name: null, title: "" };
}

/**
 * The answer of `GET /v1/rooms/{id}/seats`, normalized: `{ room, kind, kindTitle, module,
 * retired, absent, serves: [{id, title}], seats: [...] }`, each seat `{ name, title,
 * description, profiles, single, fill, operation, operationTitle, retired, holders, hiddenHolders,
 * _may }` (`operation` the name `"<module>:<op>"` of the answer's `{name, title}`, its title as
 * `operationTitle`). Declared seats come in the order of the answer, vacant ones too. Anything not
 * shaped as expected is left out. `absent`: the room has no kind (`kind: null`) or one of a module
 * that is not active (`unknownKind`): the block shows nothing. A holder that is the caller carries
 * `me: true`.
 */
export function seatsAnswer(raw) {
  const a = raw && typeof raw === "object" ? raw : {};
  const seats = (Array.isArray(a.seats) ? a.seats : []).filter((s) => s && typeof s === "object" && s.name).map((s) => ({
    name: str(s.name),
    title: str(s.title || s.name),
    description: str(s.description),
    profiles: (Array.isArray(s.profiles) ? s.profiles : []).map(profileOf).filter((p) => p.name),
    single: s.single === true,
    fill: s.fill === "operation" ? "operation" : "grant",
    operation: operationOf(s).name,
    operationTitle: operationOf(s).title,
    retired: s.retired === true,
    holders: (Array.isArray(s.holders) ? s.holders : []).filter((h) => h && typeof h === "object" && h.id),
    hiddenHolders: num(s.hiddenHolders),
    _may: s._may && typeof s._may === "object" ? s._may : {},
  }));
  return {
    room: str(a.room),
    absent: !a.kind || a.unknownKind === true,
    kind: str(a.kind), kindTitle: str(a.kindTitle || a.kind), module: str(a.module || str(a.kind).split(":")[0]),
    retired: a.retired === true,
    serves: (Array.isArray(a.serves) ? a.serves : []).filter((s) => s && s.id).map((s) => ({ id: str(s.id), title: str(s.title || s.displayName || s.id) })),
    seats,
  };
}

/** The line for holders the caller may not read: "and {n} more you cannot read", none for 0. */
export function hiddenHoldersText(n, T) {
  return n > 0 ? plural(n, "and 1 more you cannot read", "and {n} more you cannot read", id(T)) : null;
}

/**
 * One row of the table: what it shows and which actions it offers.
 *   opts.me        the caller's account id, null when not known: a holder is the caller when it
 *                  carries `me: true` or has this id (for "Leave seat")
 *   opts.retired   the room kind is retired (or the seat says `retired`): no seating, no
 *                  operation, no "Replace…"; "Leave seat" for the caller and "Remove" (direct)
 *                  for others by `_may.unseat`
 *   opts.readonly  the block shows seats only (rooms above): no actions
 * Actions follow `fill`, `single` and `_may` (absent is unknown: offered):
 *   fill "grant":     "Fill seat…" (`_may.seat`), "Remove" per holder (`_may.unseat` of the holder,
 *                     else of the seat; for the caller only the holder's own),
 *                     "Leave seat" for the caller as a direct holder (instead of "Remove"),
 *                     "Replace…" only with `single` and exactly one readable holder; a declared
 *                     operation is offered as well, under its title (`_may.operation`)
 *   fill "operation": the operation under its title (else "Fill seat…") and "Remove" through it
 *                     (`_may.operation`), never "Replace…": the module decides; without an
 *                     operation only "filled by {module}", with "Remove" (direct) for others by
 *                     `_may.unseat`. `fill` governs seating only: the caller as a direct holder
 *                     gets "Leave seat" here too (its own `_may.unseat`)
 * A single seat that is taken offers no "Fill seat…" (the kernel would refuse it): "Replace…" where
 * the holder is readable. More holders than `single` allows (an update made it single) show all,
 * with "Remove" only: no "Fill seat…", no operation to add, no "Replace…".
 */
export function seatView(seat, { me = null, retired = false, readonly = false, module = "" } = {}, T) {
  const t = id(T);
  retired = retired || seat.retired === true;
  const holders = seat.holders.map((h) => {
    const self = h.me === true || (me != null && str(h.id) === str(me));
    const own = h._may && typeof h._may === "object" ? h._may : {};
    // the right to unseat: the holder's own; for others the seat's when the holder does not say
    const unseat = self || Object.hasOwn(own, "unseat") ? own : seat._may;
    return { id: str(h.id), name: holderName(h), kind: holderKind(h), self, _may: own, unseat: may(unseat, "unseat") };
  });
  const taken = holders.length + seat.hiddenHolders;
  const violated = seat.single && taken > 1;
  const view = {
    name: seat.name, title: seat.title, description: seat.description, profiles: seat.profiles, single: seat.single,
    holders: holders.map((h) => ({ ...h, remove: false, leave: false })),
    hidden: hiddenHoldersText(seat.hiddenHolders, t),
    vacant: !holders.length && !seat.hiddenHolders,
    violated,
    fill: null, operation: null, replace: false, filledBy: null,
  };
  if (readonly) return view;
  // the caller leaves a seat it holds directly, others are taken off directly (`_may.unseat`)
  const direct = () => { for (const h of view.holders) if (h.unseat) { if (h.self) h.leave = true; else h.remove = "grant"; } };
  // retired: nobody is seated any more; leaving and taking off go on as the kernel allows
  if (retired) { direct(); return view; }
  const opTitle = seat.operationTitle || t("Fill seat…");
  if (seat.fill === "grant") {
    const canSeat = may(seat._may, "seat");
    if (canSeat && !(seat.single && taken > 0)) view.fill = { via: "grant", label: t("Fill seat…"), aria: fill(t("Fill: {seat}"), { seat: seat.title }) };
    for (const h of view.holders) {
      if (!h.unseat) continue;
      if (h.self) h.leave = true; else h.remove = "grant";
    }
    view.replace = seat.single && !violated && holders.length === 1 && canSeat && holders[0].unseat;
    if (seat.operation && !violated && may(seat._may, "operation"))
      view.operation = { via: "operation", label: opTitle, aria: fill(t("{title}: {seat}"), { title: opTitle, seat: seat.title }) };
  } else {
    // `fill` governs seating only: the caller leaves any seat it holds directly, here too
    if (!seat.operation) {
      // no operation to go through: others are taken off directly, as the kernel allows
      direct();
      view.filledBy = fill(t("filled by {module}"), { module: module || "?" });
    } else for (const h of view.holders) if (h.self && h.unseat) h.leave = true;
    if (seat.operation && may(seat._may, "operation")) {
      if (!violated) view.fill = { via: "operation", label: opTitle, aria: fill(t("{title}: {seat}"), { title: opTitle, seat: seat.title }) };
      for (const h of view.holders) if (!h.leave) h.remove = "operation";
    }
  }
  return view;
}

/** Whether a profile of the seat does not say its `assign` (the picker then asks `GET /v1/profiles`). */
export function needsProfiles(seat) {
  return !seat.single && seat.profiles.some((p) => p.assign === undefined);
}

/**
 * The type the holder picker lists: `base:Account` for a single seat or when a profile of the seat
 * is meant for accounts (`assign: "account"`); else `base:Carrier` (people, accounts, groups). The
 * profile's own `assign` from the answer counts; only where it is missing `assignOf` (from
 * `GET /v1/profiles`, name → assign) is looked up, under the name and under "{module}:{name}".
 */
export function holderPickerType(seat, assignOf = {}, module = "") {
  const of = assignOf ?? {};
  const assign = (p) => (p.assign !== undefined ? p.assign : of[p.name] ?? (module && !p.name.includes(":") ? of[`${module}:${p.name}`] : undefined));
  const account = seat.single || seat.profiles.some((p) => assign(p) === "account");
  return account ? "base:Account" : "base:Carrier";
}

/**
 * The name an entry of the holder picker is shown by: its `displayName`, unless that is missing or
 * only a type name (the listed `type` or one of the entry's `types`, as a server may answer for a
 * carrier without a name of its own); then its title, name or login, else its id.
 */
export function pickerLabel(x, type = "") {
  const dn = str(x?.displayName);
  const types = [type, ...(Array.isArray(x?.types) ? x.types : [])].filter(Boolean);
  if (dn && !(dn.includes(":") && types.includes(dn))) return dn;
  return str(x?.title || x?.name || x?.login || x?.id);
}

/** The module's own registered accounts (`base:Registered`: a module's carrier, a drone's account). */
export const REGISTERED = "base:Registered";

/**
 * The candidates of one page of the holder picker: without seat groups (`seat`) and without
 * registered accounts (`types` with `base:Registered`, a module's carrier), each with its `label`
 * (pickerLabel).
 */
export function pickerCandidates(page, type = "") {
  return (Array.isArray(page) ? page : [])
    .filter((x) => x && typeof x === "object" && x.id && !x.seat && !(Array.isArray(x.types) && x.types.includes(REGISTERED)))
    .map((x) => ({ ...x, label: pickerLabel(x, type) }));
}

/**
 * One right of a profile as text: its arts and its types ("read, write — tasks:Task"), "blocked:"
 * before a right with `sign: "block"`. The kernel names a right `{sign, art, types, room?}` (`art`
 * a list or one name, `*` for every art); `kinds`, `rights` and `kind` are read where `art` is missing.
 */
export function rightText(x, T) {
  const t = id(T);
  if (typeof x === "string") return x;
  const arts = [].concat(x?.art ?? x?.kinds ?? x?.rights ?? x?.right ?? x?.kind ?? []).map((a) => (a === "*" ? t("every right") : a)).join(", ");
  const types = [].concat(x?.types ?? x?.type ?? []).map((y) => (y === "*" ? t("all types") : y)).join(", ");
  return `${x?.sign === "block" ? `${t("blocked:")} ` : ""}${arts || "?"} — ${types || t("all types")}`;
}

/** The path of one page of the holder picker: seat groups are left out (`seats=false`). */
export function holderPickerPath(type, { limit = 50, after = null, slot = {} } = {}) {
  const qs = new URLSearchParams({ limit: String(limit), seats: "false", ...(after ? { after } : {}), ...slot });
  return `/v1/types/${encodeURIComponent(type)}/objects?${qs}`;
}

const enc = encodeURIComponent;
const jsonInit = (method, body, key) => ({ method, headers: { "Content-Type": "application/json", ...(key ? { "Idempotency-Key": key } : {}) }, body: JSON.stringify(body) });

/**
 * The request of an action, `{ path, init }`:
 *   "seat"     POST /v1/rooms/{room}/seats/{seat}/holders {holder}
 *   "unseat"   DELETE /v1/rooms/{room}/seats/{seat}/holders/{holder}
 *   "add", "remove"   the seat's operation: POST /v1/modules/{m}/ops/{op} {room, seat, holder, change},
 *                     `change` "seat" for "add" and "unseat" for "remove" (the operation's form)
 * `key` is the Idempotency-Key of an operation.
 */
export function seatRequest(kind, { room, seat, holder, operation = null, key = null }) {
  const base = `/v1/rooms/${enc(room)}/seats/${enc(seat)}/holders`;
  if (kind === "seat") return { path: base, init: jsonInit("POST", { holder }) };
  if (kind === "unseat") return { path: `${base}/${enc(holder)}`, init: { method: "DELETE" } };
  if (kind === "add" || kind === "remove") {
    // "<module>:<op>" (also "<module>/<op>"): neither part empty, none holds a separator or a space
    const m = /^([^\s:/]+)[:/]([^\s:/]+)$/.exec(operation ?? "");
    if (!m) throw new TypeError(`not an operation: ${operation}`);
    return { path: `/v1/modules/${enc(m[1])}/ops/${enc(m[2])}`, init: jsonInit("POST", { room, seat, holder, change: kind === "add" ? "seat" : "unseat" }, key) };
  }
  throw new TypeError(`unknown seat action: ${kind}`);
}

/** "Replace…": the old holder leaves and the new one takes the seat in one order (atomic). */
export function replaceOrder(room, seat, oldHolder, newHolder) {
  return { ops: [{ op: "unseat", room, seat, holder: oldHolder }, { op: "seat", room, seat, holder: newHolder }] };
}

/**
 * The question before an action that takes rights away: `{ title, text, confirm }`.
 *   "remove"  "Remove {holder} from {seat}?"; for the caller itself also "You lose the rights of this seat."
 *   "leave"   "Leave seat {seat}?" and "You lose the rights of this seat."
 */
export function confirmTexts(kind, { holder = "", seat = "", self = false } = {}, T) {
  const t = id(T);
  if (kind === "leave") return { title: fill(t("Leave seat {seat}?"), { seat }), text: t("You lose the rights of this seat."), confirm: t("Leave seat") };
  return { title: fill(t("Remove {holder} from {seat}?"), { holder, seat }), text: self ? t("You lose the rights of this seat.") : "", confirm: t("Remove") };
}

const RELOAD = new Set(["seat.not_holder", "seat.single_taken", "seat.retired", "seat.unknown"]);
/**
 * What to do after an action failed (the error is always shown with the server's text and hint):
 * `reload` the seats (`seat.not_holder`, `seat.single_taken`, `seat.retired`, `seat.unknown`:
 * what was shown is out of date), and
 * `operation`, the operation to offer instead (`seat.operation_only` with `params.operation`).
 */
export function seatRefusal(e) {
  const eid = e?.error_id ?? "";
  return {
    reload: RELOAD.has(eid),
    operation: eid === "seat.operation_only" && typeof e?.params?.operation === "string" && e.params.operation ? e.params.operation : null,
  };
}

/** Whether an error of reading the seats means "no section": the room has no kind or is not readable. */
export function seatsAbsent(e) {
  return e?.status === 404 || e?.error_id === "seat.unknown";
}

/**
 * The room kinds of the catalog (`modules[].roomKinds`) that serve one of `types`
 * (`serves: {type, via}`), in catalog order: `[{ kind: "<module>:<name>", type, via }]`.
 */
export function servingKinds(catalog, types) {
  const want = new Set((types ?? []).filter(Boolean));
  const out = [];
  for (const m of Array.isArray(catalog?.modules) ? catalog.modules : []) {
    for (const k of Array.isArray(m?.roomKinds) ? m.roomKinds : []) {
      const s = k?.serves;
      if (!k?.name || !s?.type || !s?.via || !want.has(s.type)) continue;
      out.push({ kind: String(k.name).includes(":") ? k.name : `${m.name}:${k.name}`, type: s.type, via: s.via });
    }
  }
  return out;
}

/** The type names of an object as `GET /v1/objects/{id}` answers it (its parts and types). */
export function typesOfObject(obj) {
  return [...new Set([...(obj?.parts ?? []).map((p) => p?.type), ...(obj?.types ?? []).map((t) => (typeof t === "string" ? t : t?.type))].filter(Boolean))];
}

const asId = (v) => (typeof v === "string" && v ? v : v && typeof v === "object" && typeof v.id === "string" ? v.id : null);
/**
 * The room an object names in `via`, where the object's answer carries it as a value of a part
 * (`parts[].attributes[via]` or `parts[].refs[via]`, an id or `{id}`); null when it does not (the
 * frame then reads the reference end `via`), undefined when the value is there but empty.
 */
export function roomOfObject(obj, via) {
  for (const p of obj?.parts ?? []) {
    for (const bag of [p?.attributes, p?.refs]) {
      if (!bag || !Object.hasOwn(bag, via)) continue;
      const v = Array.isArray(bag[via]) ? bag[via][0] : bag[via];
      return asId(v) ?? undefined;
    }
  }
  return null;
}

/** The seats a derived field follows, as "kind/seat" keys ("projects:project/manager"); [] for none. */
export function derivedSeats(field) {
  const s = field?.derived?.seat;
  return [].concat(s ?? []).filter((x) => typeof x === "string" && x.includes("/"));
}

/**
 * The note of a derived field: "through seat {title}" or "through the seats {list}", with the
 * seat titles the seats of its room carry (`titles`: "kind/seat" → title). Null when the field is
 * not derived or its room has none of these seats (a room of another kind or none): then the field
 * is only read-only, without a note and without a link.
 */
export function derivedNote(field, titles, T) {
  const t = id(T);
  const keys = derivedSeats(field);
  const known = titles instanceof Map ? titles : new Map(Object.entries(titles ?? {}));
  const shown = keys.filter((k) => known.has(k)).map((k) => known.get(k));
  if (!shown.length) return null;
  if (keys.length === 1) return { text: fill(t("through seat {title}"), { title: shown[0] }), kind: keys[0].split("/")[0] };
  return { text: fill(t("through the seats {list}"), { list: shown.join(", ") }), kind: keys[0].split("/")[0] };
}

/** The icon of an entry of a list: a seat group (it carries `seat`) shows as a seat; else its own. */
export function seatGroupIcon(item) {
  return item?.seat ? "seat" : item?.icon;
}

/** The objects served by the room other than `self` ("Also for:"), as `{id, title}`. */
export function alsoFor(serves, self) {
  return (serves ?? []).filter((s) => s.id !== self);
}

/** The rooms above a room from `GET /v1/rooms/{id}/path` (top first, the room itself last), nearest
 *  first, without the room itself and without rooms that say they have no kind. */
export function roomsAbove(path, room) {
  const list = (Array.isArray(path) ? path : Array.isArray(path?.path) ? path.path : []).filter((r) => r && r.id && r.id !== room);
  return list.filter((r) => !(Object.hasOwn(r, "kind") && !r.kind)).reverse();
}

/**
 * The answer of `GET /v1/me/seats` (`{seats}`), normalized: one entry per seat the caller holds,
 * itself or through a group: `{ key, room, readable, roomTitle, serves: [{id, title}], seat,
 * seatTitle, kind, kindTitle, module, via, viaTitle, holder, _may }`. `readable`: the answer
 * carries `roomTitle` (an empty one shows the room's id); a room the caller does not read comes
 * without it and without `serves`. `via` is the id of the group the seat is held through (`{id, title?}` in the
 * answer, the title only for a group the caller reads; null for a seat held directly), `viaTitle`
 * its title (the id for an empty one) or null. `holder` is the caller (the answer names it in every entry), `_may.unseat`
 * whether the caller leaves the seat here (false through a group). An entry without room or seat
 * is left out. `key` tells the rows apart (a seat held directly and through a group is two rows).
 */
export function mySeatsAnswer(raw) {
  const list = Array.isArray(raw?.seats) ? raw.seats : [];
  const out = [], seen = new Set();
  for (const r of list) {
    if (!r || typeof r !== "object") continue;
    const room = asId(r.room);
    const seatName = typeof r.seat === "string" && r.seat ? r.seat : null;
    if (!room || !seatName) continue;
    const viaRaw = r.via ?? null;
    // any via that is there counts as a group (fail closed: a seat held through a group never
    // offers "Leave seat"), also one without an id
    const via = viaRaw == null || viaRaw === "" || viaRaw === false ? null : asId(viaRaw) ?? "?";
    // a group the caller reads comes with `title` (an empty one shows the id), one it does not without
    const viaTitle = via == null || !(typeof viaRaw === "object" && Object.hasOwn(viaRaw, "title")) ? null : str(viaRaw.title) || via;
    const kind = str(r.kind);
    const key = `${room}|${seatName}|${via ?? ""}`;
    if (seen.has(key)) continue;
    seen.add(key);
    // a room the caller reads comes with `roomTitle` (an empty one shows the id), one it does not without
    const readable = Object.hasOwn(r, "roomTitle");
    out.push({
      key, room, readable, roomTitle: readable ? str(r.roomTitle) || room : "",
      serves: (Array.isArray(r.serves) ? r.serves : []).filter((s) => s && s.id).map((s) => ({ id: str(s.id), title: str(s.title || s.id) })),
      seat: seatName,
      seatTitle: str(r.seatTitle || seatName),
      kind, kindTitle: str(r.kindTitle || kind),
      module: str(r.module || kind.split(":")[0]),
      via, viaTitle,
      holder: asId(r.holder),
      _may: r._may && typeof r._may === "object" ? r._may : {},
    });
  }
  return out;
}

/**
 * One row of "My seats": `{ key, links: [{id, title}], roomText, seatTitle, label, kindTitle,
 * module, viaText, leave, aria }`. The room links to the objects it serves (`serves`), else to the
 * room itself; a room the caller does not read has no link, only `roomText` "a room you cannot
 * read". `label` names the seat with its room ("{seat} at {room}"; for a room the caller does not
 * read "a room you cannot read ({kind})") for the question and the announcement. `viaText` "via group {g}", or "via a group you cannot read" without its title.
 * "Leave seat" (`leave`) only for a direct seat (no `via`) that names its holder and whose
 * `_may.unseat` is not false: who sits through a group does not leave here.
 */
export function mySeatView(row, T) {
  const t = id(T);
  const links = row.serves.length ? row.serves : row.readable ? [{ id: row.room, title: row.roomTitle }] : [];
  const roomText = links.length ? null : t("a room you cannot read");
  // without the room's title the label names the room kind, so rows at such rooms stay apart
  const unread = row.kindTitle ? fill(t("a room you cannot read ({kind})"), { kind: row.kindTitle }) : roomText;
  const label = fill(t("{seat} at {room}"), { seat: row.seatTitle, room: links.length ? links.map((l) => l.title).join(", ") : unread });
  const leave = row.via == null && !!row.holder && may(row._may, "unseat");
  return {
    key: row.key, links, roomText, seatTitle: row.seatTitle, label, kindTitle: row.kindTitle, module: row.module,
    viaText: row.via == null ? null : row.viaTitle ? fill(t("via group {g}"), { g: row.viaTitle }) : t("via a group you cannot read"),
    leave, aria: leave ? fill(t("Leave seat: {seat}"), { seat: label }) : null,
  };
}

/**
 * Where the focus goes after the row `left` was left in "My seats": the "Leave seat" of the next
 * row (in the order shown before) that still offers it, else the heading (null). `before` are the
 * views shown before, `after` those shown now.
 */
export function focusAfterLeave(before, left, after) {
  const now = new Map((after ?? []).map((v) => [v.key, v]));
  const i = (before ?? []).findIndex((v) => v.key === left);
  for (const v of (before ?? []).slice(i + 1)) if (now.get(v.key)?.leave) return v.key;
  return null;
}

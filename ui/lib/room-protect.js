// Rooms protected against writing (feature `room-protect`): what does not need a DOM (pure,
// testable with node --test). <base-room-protect> and the marks in the trees use it.
//   protectionOf(answer)              the answer of GET /v1/rooms/{id}: { room, state, by, at, canProtect }
//   protectActions(view, above)       the buttons a caller with the right gets
//   protectRequest(action)            the request of an action: { path, init }
//   statusKey(view, {readable})       the text of the status line (English key), or null
//   splitAt(text, name)               a text cut at a placeholder (to put a link in its place)
//   timeText(at, lang)                the time of `protectedAt` as shown
//   roomTitle(obj)                    the title of a room from GET /v1/objects/{id}
//   roomTypes(catalog)                the types that are rooms (base:Room and what reaches it)
//   isRoomEntry(entry, rooms)         whether a tree entry is a room (its mark is read)
//   ProtectionCache                   at most one read per room until cleared, a few at a time
//   RoomMarks                         the locks on the rooms of trees, by generation

/** The feature of the server that offers protected rooms. */
export const PROTECT_FEATURE = "room-protect";

const enc = encodeURIComponent;
const str = (v) => (typeof v === "string" && v ? v : null);

/**
 * The answer of `GET /v1/rooms/{id}` (`{id, protected, protectedAt, protectedBy, _may: {protect}}`)
 * as the frame uses it: `room` (the room asked), `state` "none" (not protected), "own" (the room
 * itself is protected: `protectedBy` is the room) or "inherited" (a room above protects it: `by`),
 * `by` the protecting room (null for none), `at` since when (or null), `canProtect` the caller's
 * right `protect` at this room (only an explicit true). `room` is the id given when the answer
 * names none. Null for an answer without a room.
 */
export function protectionOf(answer, room = null) {
  if (!answer || typeof answer !== "object") return null;
  const id = str(answer.id) ?? str(room);
  if (!id) return null;
  const by = str(answer.protectedBy);
  const prot = answer.protected === true || !!by;
  const state = !prot ? "none" : !by || by.toLowerCase() === id.toLowerCase() ? "own" : "inherited";
  return {
    room: id, state, by: prot ? by ?? id : null, at: prot ? str(answer.protectedAt) : null,
    canProtect: answer._may?.protect === true,
  };
}

/**
 * The buttons for `view` (protectionOf): "Protect room" for a room not protected, "Remove
 * protection" for a room protected itself, both only with `canProtect`; for an inherited
 * protection "Protect room" too (with the right here: the room's own protection, which stays when
 * the room above lifts its own; its `note` says so) and "Remove protection of {room}" (with a
 * confirmation) when `above`, the protection read at the protecting room (`view.by`), says the
 * caller may protect there. Each action: `{ op: "protect"|"unprotect", room, label (English key),
 * confirm, note (English key or null) }`.
 */
/** The note of "Protect room" under a protection of a room above. */
export const PROTECT_STAYS = "The protection then stays even after the room above lifts its own.";
export function protectActions(view, above = null) {
  if (!view) return [];
  const protect = { op: "protect", room: view.room, label: "Protect room", confirm: false, note: null };
  if (view.state === "none") return view.canProtect ? [protect] : [];
  if (view.state === "own") return view.canProtect ? [{ op: "unprotect", room: view.room, label: "Remove protection", confirm: false, note: null }] : [];
  // inherited: the room's own protection may be added (it stays when the room above lifts its own)
  const out = view.canProtect ? [{ ...protect, note: PROTECT_STAYS }] : [];
  const at = above && str(above.room) && view.by && above.room.toLowerCase() === view.by.toLowerCase() ? above : null;
  if (at?.canProtect) out.push({ op: "unprotect", room: view.by, label: "Remove protection of {room}", confirm: true, note: null });
  return out;
}

/** The request of an action: `POST /v1/rooms/{room}/protect` or `/unprotect`. */
export function protectRequest(action) {
  const op = action?.op;
  if (op !== "protect" && op !== "unprotect") throw new TypeError(`not a protection action: ${op}`);
  if (!str(action.room)) throw new TypeError("no room");
  return { path: `/v1/rooms/${enc(action.room)}/${op}`, init: { method: "POST" } };
}

/**
 * The status line (English key with `{time}`, and `{room}` when inherited and the protecting room
 * is `readable`), or null when not protected. Without `at` the line names no time.
 */
export function statusKey(view, { readable = true } = {}) {
  if (!view || view.state === "none") return null;
  const t = !!str(view.at);
  if (view.state === "own") return t ? "This room has been write-protected since {time}." : "This room is write-protected.";
  if (!readable) return t ? "Write-protected by a room above that you cannot read, since {time}." : "Write-protected by a room above that you cannot read.";
  return t ? "Write-protected by the room above, {room}, since {time}." : "Write-protected by the room above, {room}.";
}

/** A text cut at `{name}`: `[before, after]`, or `[text, null]` when it holds no such placeholder. */
export function splitAt(text, name) {
  const s = String(text ?? ""), mark = `{${name}}`, i = s.indexOf(mark);
  return i < 0 ? [s, null] : [s.slice(0, i), s.slice(i + mark.length)];
}

/** The time of `protectedAt` in the person's language; "" for none, the value itself when it cannot be read. */
export function timeText(at, lang) {
  if (!str(at)) return "";
  const d = new Date(at);
  if (Number.isNaN(d.getTime())) return String(at);
  try { return d.toLocaleString(lang || undefined); } catch { return d.toLocaleString(); }
}

/** The title of a room from its object (`GET /v1/objects/{id}`): its display name, else null. */
export function roomTitle(obj) {
  if (!obj || typeof obj !== "object") return null;
  const types = Array.isArray(obj.types) ? obj.types.filter((t) => t && typeof t === "object") : [];
  return str(obj.displayName) ?? str(types.find((t) => !t.implied && str(t.displayName))?.displayName) ?? str(types.find((t) => str(t.displayName))?.displayName);
}

/** The type of rooms. */
export const ROOM_TYPE = "base:Room";
/** The room types when the catalog cannot be read: base:Room alone. */
export const ROOM_ONLY = new Set([ROOM_TYPE]);

/**
 * The types that are rooms, from a catalog (`GET /v1/catalog`, `types: [{name, extends, brings,
 * imprintsOn}]`): base:Room and every type that reaches it through `extends`, `brings` or
 * `imprintsOn`, also over several steps (a module's room type). Cycles do no harm.
 */
export function roomTypes(catalog) {
  const below = new Map();
  for (const t of Array.isArray(catalog?.types) ? catalog.types : []) {
    if (!t || !str(t.name)) continue;
    for (const up of [t.extends, ...(Array.isArray(t.brings) ? t.brings : []), ...(Array.isArray(t.imprintsOn) ? t.imprintsOn : [])]) {
      if (!str(up)) continue;
      if (!below.has(up)) below.set(up, []);
      below.get(up).push(t.name);
    }
  }
  const out = new Set([ROOM_TYPE]), todo = [ROOM_TYPE];
  while (todo.length) for (const n of below.get(todo.pop()) ?? []) if (!out.has(n)) { out.add(n); todo.push(n); }
  return out;
}

/** The type names of an entry or object: its list `types` (names or `{type}`) when it has one, else its `type`. */
export function entryTypes(entry) {
  const list = Array.isArray(entry?.types) ? entry.types.map((t) => (typeof t === "string" ? t : t?.type)) : [entry?.type];
  return list.filter((t) => !!str(t));
}

/**
 * Whether an entry of a tree is a room whose protection is worth reading: an object entry (with
 * `id`, not a file) of one of the `rooms` (roomTypes; default base:Room alone), by its list
 * `types` when it has one, else by its `type`; or a folder that is also a room (`coincident`).
 */
export function isRoomEntry(entry, rooms = ROOM_ONLY) {
  if (!entry || typeof entry !== "object" || entry.file || !str(entry.id)) return false;
  if (entry.coincident === true) return true;
  const set = rooms instanceof Set ? rooms : ROOM_ONLY;
  return entryTypes(entry).some((t) => set.has(t));
}

/**
 * The protection of rooms shown in a list, read at most once per room until `clear()`: `get(id)`
 * resolves to protectionOf the answer, or null when the server lacks the feature or the read
 * failed (a room the caller cannot read, say; nothing is shown then). `api` is the frame's api;
 * `has(api)` tells whether the server has the feature (a Promise of a boolean). At most `limit`
 * reads run at once; the others wait their turn.
 */
export class ProtectionCache {
  #api;
  #has;
  #known = new Map();
  #feature = null;
  #limit;
  #active = 0;
  #waiting = [];
  #gen = 0;
  constructor(api, has, { limit = 6 } = {}) { this.#api = api; this.#has = has; this.#limit = Math.max(1, limit | 0); }
  /** The number of rooms read (or being read) since the last clear. */
  get size() { return this.#known.size; }
  /** Reads running now, and reads waiting for their turn. */
  get running() { return this.#active; }
  get waiting() { return this.#waiting.length; }
  /** Counts the clears: an answer asked for before the last clear belongs to an older showing. */
  get generation() { return this.#gen; }
  /** What was read for `id` (protectionOf, or null), or undefined while not read. Null for no id. */
  peek(id) {
    const key = str(id)?.toLowerCase();
    if (!key) return null;
    const v = this.#known.get(key);
    return v instanceof Promise ? undefined : v;
  }
  get(id) {
    const key = str(id)?.toLowerCase();
    if (!key) return Promise.resolve(null);
    if (this.#known.has(key)) { const v = this.#known.get(key); return v instanceof Promise ? v : Promise.resolve(v); }
    // nothing to ask with: kept as "nothing to show", so that peek does not wait for ever
    if (typeof this.#api !== "function") { this.#known.set(key, null); return Promise.resolve(null); }
    this.#feature ??= Promise.resolve().then(() => this.#has(this.#api)).then((x) => x === true, () => false);
    const p = this.#feature
      .then((yes) => (yes ? this.#turn(() => this.#api(`/v1/rooms/${enc(id)}`).then((r) => r.json()).then((a) => protectionOf(a, id))) : null))
      .catch(() => null)
      .then((v) => { if (this.#known.get(key) === p) this.#known.set(key, v); return v; });
    this.#known.set(key, p);
    return p;
  }
  /** Run `fn` when fewer than `limit` reads run; one dropped by clear() resolves to null unasked. */
  #turn(fn) {
    return new Promise((resolve, reject) => {
      const run = () => {
        this.#active++;
        Promise.resolve().then(fn).then(resolve, reject).finally(() => { this.#active--; this.#next(); });
      };
      if (this.#active < this.#limit) run(); else this.#waiting.push({ run, resolve });
    });
  }
  #next() { while (this.#active < this.#limit && this.#waiting.length) this.#waiting.shift().run(); }
  /** Forget what was read for one room (it is read again when asked next). */
  drop(id) { const key = str(id)?.toLowerCase(); if (key) this.#known.delete(key); }
  /** Forget what was read (the list is shown anew); the feature is asked again too; reads still waiting are not sent. */
  clear() {
    this.#gen++;
    this.#known.clear(); this.#feature = null;
    const waiting = this.#waiting;
    this.#waiting = [];
    for (const w of waiting) w.resolve(null);
  }
}

/**
 * The locks on the rooms of trees: `mark(item, entry)` reads the protection of the entry's room
 * (when it is one of `rooms()`, the room types, a Promise or a Set) and calls `put(item, on)` with
 * the answer, unless a newer mark of the item, or `remark`/`reset`, came meanwhile (answers of an
 * older generation are dropped). `remark(items)` reads every item anew, except those `hidden(item)`
 * says are not shown (under a collapsed entry): they are kept and marked by `reveal(items)` once
 * shown. `entryOf(item)` gives the entry of an item (or null).
 */
export class RoomMarks {
  #cache;
  #rooms;
  #put;
  #entryOf;
  #hidden;
  #gen = 0;
  #pending = new WeakSet();
  #last = new WeakMap();
  constructor(cache, { put, entryOf = () => null, rooms = () => ROOM_ONLY, hidden = () => false }) {
    this.#cache = cache; this.#put = put; this.#entryOf = entryOf; this.#rooms = rooms; this.#hidden = hidden;
  }
  /** Counts remark and reset: answers of an older generation are dropped. */
  get generation() { return this.#gen; }
  /** Mark one item; resolves to whether a lock is shown, or null when the answer was dropped or the entry is no room. */
  mark(item, entry = this.#entryOf(item)) {
    if (!entry || typeof entry !== "object" || entry.file || !str(entry.id)) return Promise.resolve(null);
    const gen = this.#gen, token = {};
    this.#last.set(item, token);
    this.#pending.delete(item);
    return Promise.resolve()
      .then(() => this.#rooms())
      .then((s) => (s instanceof Set ? s : ROOM_ONLY), () => ROOM_ONLY)
      .then((set) => (isRoomEntry(entry, set) ? this.#cache.get(entry.id).then((v) => ({ v })) : null))
      .then((r) => {
        if (!r || gen !== this.#gen || this.#last.get(item) !== token) return null;
        const on = !!r.v && r.v.state !== "none";
        this.#put(item, on);
        return on;
      });
  }
  /** Everything is read anew (a protection changed): the items shown now; the hidden ones once shown. */
  remark(items) {
    this.reset();
    const out = [];
    for (const item of items ?? []) {
      const entry = this.#entryOf(item);
      if (!entry) continue;
      if (this.#hidden(item)) this.#pending.add(item); else out.push(this.mark(item, entry));
    }
    return Promise.all(out);
  }
  /** Items now shown (their entry was expanded): those a remark passed over are marked. */
  reveal(items) {
    const out = [];
    for (const item of items ?? []) if (this.#pending.has(item) && !this.#hidden(item)) out.push(this.mark(item));
    return Promise.all(out);
  }
  /** Whether a remark passed over this item (it is marked when shown). */
  pending(item) { return this.#pending.has(item); }
  /** Forget the protection of one room (it is read again at its next mark). */
  drop(id) { this.#cache.drop(id); }
  /** A new generation: what was read is forgotten, answers still coming are dropped. */
  reset() { this.#gen++; this.#cache.clear(); this.#pending = new WeakSet(); }
}

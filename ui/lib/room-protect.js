// Rooms protected against writing (feature `room-protect`): what does not need a DOM (pure,
// testable with node --test). <base-room-protect> and the marks in the trees use it.
//   protectionOf(answer)              the answer of GET /v1/rooms/{id}: { room, state, by, at, canProtect }
//   protectActions(view, above)       the buttons a caller with the right gets
//   protectRequest(action)            the request of an action: { path, init }
//   statusKey(view)                   the text of the status line (English key), or null
//   splitAt(text, name)               a text cut at a placeholder (to put a link in its place)
//   timeText(at, lang)                the time of `protectedAt` as shown
//   roomTitle(obj)                    the title of a room from GET /v1/objects/{id}
//   isRoomEntry(entry)                whether a tree entry is a room (its mark is read)
//   ProtectionCache                   at most one read per room until cleared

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
 * protection "Remove protection of {room}" (with a confirmation) when `above`, the protection read
 * at the protecting room (`view.by`), says the caller may protect there. Each action:
 * `{ op: "protect"|"unprotect", room, label (English key), confirm }`.
 */
export function protectActions(view, above = null) {
  if (!view) return [];
  if (view.state === "none") return view.canProtect ? [{ op: "protect", room: view.room, label: "Protect room", confirm: false }] : [];
  if (view.state === "own") return view.canProtect ? [{ op: "unprotect", room: view.room, label: "Remove protection", confirm: false }] : [];
  const at = above && str(above.room) && view.by && above.room.toLowerCase() === view.by.toLowerCase() ? above : null;
  return at?.canProtect ? [{ op: "unprotect", room: view.by, label: "Remove protection of {room}", confirm: true }] : [];
}

/** The request of an action: `POST /v1/rooms/{room}/protect` or `/unprotect`. */
export function protectRequest(action) {
  const op = action?.op;
  if (op !== "protect" && op !== "unprotect") throw new TypeError(`not a protection action: ${op}`);
  if (!str(action.room)) throw new TypeError("no room");
  return { path: `/v1/rooms/${enc(action.room)}/${op}`, init: { method: "POST" } };
}

/** The status line (English key with `{time}`, and `{room}` when inherited), or null when not protected. */
export function statusKey(view) {
  if (!view || view.state === "none") return null;
  return view.state === "own" ? "Write-protected since {time}." : "Write-protected through {room} since {time}.";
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

/**
 * Whether an entry of a tree is a room whose protection is worth reading: an object entry
 * (with `id`, not a file) of type `base:Room`, or a folder that is also a room (`coincident`).
 */
export function isRoomEntry(entry) {
  if (!entry || typeof entry !== "object" || entry.file || !str(entry.id)) return false;
  return entry.type === "base:Room" || entry.coincident === true;
}

/**
 * The protection of rooms shown in a list, read at most once per room until `clear()`: `get(id)`
 * resolves to protectionOf the answer, or null when the server lacks the feature or the read
 * failed (a room the caller cannot read, say; nothing is shown then). `api` is the frame's api;
 * `has(api)` tells whether the server has the feature (a Promise of a boolean).
 */
export class ProtectionCache {
  #api;
  #has;
  #known = new Map();
  #feature = null;
  constructor(api, has) { this.#api = api; this.#has = has; }
  /** The number of rooms read (or being read) since the last clear. */
  get size() { return this.#known.size; }
  /** What was read for `id` (protectionOf, or null), or undefined while not read. */
  peek(id) { const v = this.#known.get(String(id).toLowerCase()); return v instanceof Promise ? undefined : v; }
  get(id) {
    const key = str(id)?.toLowerCase();
    if (!key || typeof this.#api !== "function") return Promise.resolve(null);
    if (this.#known.has(key)) { const v = this.#known.get(key); return v instanceof Promise ? v : Promise.resolve(v); }
    this.#feature ??= Promise.resolve().then(() => this.#has(this.#api)).then((x) => x === true, () => false);
    const p = this.#feature
      .then((yes) => (yes ? this.#api(`/v1/rooms/${enc(id)}`).then((r) => r.json()).then((a) => protectionOf(a, id)) : null))
      .catch(() => null)
      .then((v) => { if (this.#known.get(key) === p) this.#known.set(key, v); return v; });
    this.#known.set(key, p);
    return p;
  }
  /** Forget what was read (the list is shown anew); the feature is asked again too. */
  clear() { this.#known.clear(); this.#feature = null; }
}

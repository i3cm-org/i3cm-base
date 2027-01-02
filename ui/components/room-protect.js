import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { hasFeature } from "../lib/features.js";
import { describeFailure } from "../lib/failure.js";
import { objectHref } from "../lib/i3cm-ui.js";
import { PROTECT_FEATURE, protectionOf, protectActions, protectRequest, statusKey, splitAt, timeText, roomTitle, objectStatusKey, protectedRoomOf, unreadable } from "../lib/room-protect.js";

const enc = encodeURIComponent;
const LOCK = "🔒";
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const STALE = Symbol("stale");
/** Numbers the blocks, for the ids of their parts (two blocks may show the same room). */
let blocks = 0;

/**
 * <base-room-protect>: the write protection of a room (GET /v1/rooms/{id}, feature `room-protect`):
 * a line with a lock when the room is protected, by itself ("This room has been write-protected
 * since …") or through a room above ("Write-protected by a room above, <room>, since …", the room
 * as a link when the caller reads it; "a room above" without a title, never its id), and the
 * buttons the caller's right `protect` allows: "Protect room", "Remove protection", under a
 * protection from above "Protect this room itself" (the room's own protection, which stays when
 * the protection above is removed; a note after the button says so), and "Remove protection of
 * <room>" (asked first: it removes what that room gives to everything below it), when the caller
 * may protect at the protecting room.
 * Attribute: `room` (the room's id, required). Properties: `api`, `t` (texts; default the frame's),
 * `lang` (for the time; default the browser's), `disabled` (the protect and remove buttons do not
 * work, e.g. while a form is open). A server without the feature is asked nothing but its version;
 * a room the caller cannot ask about shows nothing (`hidden`, `absent`, event `protect-absent`); a
 * room not protected without a button for the caller is hidden too (`absent`), without the event.
 * After a change it reads the room again and shows the new state in its line (focusable, also
 * "no longer write-protected") until it is loaded anew from outside; the
 * focus goes to the button now offered (and the live region says the new state) or else to the
 * line; it dispatches `i3cm-changed` and `room-protect-changed` (detail: the new state, null when
 * the room could not be read again: then an error says so, with "Try again"). A refusal is shown
 * at once under the buttons, or in the question, (role alert) with the server's text, and the room
 * is read again behind it; the focus then goes back to the button (or the confirmation) only when
 * the same action is still offered, else to the refusal (or, when a load from outside cleared it
 * meanwhile, to the line).
 */
export class BaseRoomProtect extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #lang = null;
  #view = null;          // protectionOf the room's answer
  #above = null;         // protectionOf the protecting room (inherited only), or null
  #byTitle = null;       // the title of the protecting room (inherited only; null when it has none or cannot be read)
  #byReadable = false;   // the object of the protecting room could be read (inherited only)
  #uid = ++blocks;
  #absent = false;
  #busy = false;
  #disabled = false;
  #confirm = null;       // the action waiting for its confirmation
  #error = null;         // { e, node }: the refusal shown (the same node while it stays)
  #after = null;         // after a change: { ok: true } (the line stays shown) or { failed: node }
  #gen = 0;
  #latest = null;
  #live = null;
  #body = null;

  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; if (this.#view) this.render(); }
  get api() { return this.#api; }
  set api(fn) { this.#api = fn; if (this.isConnected) this.load(); }
  get lang() { return this.#lang ?? globalThis.navigator?.language ?? "en"; }
  set lang(v) { this.#lang = v || null; if (this.#view) this.render(); }
  get disabled() { return this.#disabled; }
  set disabled(v) { this.#disabled = !!v; if (this.#view || this.#after) this.render(); }
  get room() { return this.getAttribute("room"); }
  /** The state last read (protectionOf), or null. */
  get view() { return this.#view; }
  /** Nothing to show: the server lacks the feature, the room cannot be asked about, or there is nothing to say. */
  get absent() { return this.#absent; }
  /** The actions offered now (lib/room-protect.js). */
  get actions() { return protectActions(this.#view, this.#above, { titled: !!this.#byTitle }); }

  connectedCallback() {
    if (!this.#body) {
      this.#body = el("div", { class: "rp-body" });
      this.#live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
      this.append(this.#body, this.#live);
    }
    if (this.#api && !this.#view && !this.#absent) this.load();
  }

  #T = (s) => this.#t(s);

  /**
   * Read the room's protection anew (from outside: a question, a refusal and the line of the last
   * change go). Resolves to "ok" or "absent"; a read overtaken by a newer one to the newer one's result.
   */
  load() {
    this.#error = null; this.#confirm = null; this.#after = null;
    if (this.#live) this.#live.textContent = "";
    return this.#reading({ after: false });
  }
  #reading(opts) {
    const p = this.#read(opts).then((s) => (s !== STALE ? s : this.#latest !== p ? this.#latest : undefined));
    this.#latest = p;
    return p;
  }
  /** `after`: the read after a change; one that fails then is "failed" (the state stays, an error is shown). */
  async #read({ after }) {
    const room = this.room, api = this.#api;
    if (!room || typeof api !== "function") return undefined;
    const gen = ++this.#gen;
    const absent = () => {
      this.#view = null; this.#above = null; this.#absent = true; this.hidden = true;
      this.#body?.replaceChildren();
      this.dispatchEvent(new CustomEvent("protect-absent", { bubbles: true }));
      return "absent";
    };
    const feature = await hasFeature(api, PROTECT_FEATURE);
    if (gen !== this.#gen) return STALE;
    if (!feature) return after ? "failed" : absent();
    let view;
    try { view = protectionOf(await (await api(`/v1/rooms/${enc(room)}`)).json(), room); }
    catch { view = null; }
    if (gen !== this.#gen) return STALE;
    if (!view) return after ? "failed" : absent();
    let above = null, byObject = null;
    if (view.state === "inherited") {
      const by = view.by;
      [above, byObject] = await Promise.all([
        api(`/v1/rooms/${enc(by)}`).then((r) => r.json()).then((a) => protectionOf(a, by), () => null),
        // read, or not readable (a title is not claimed then, and no id is shown either way)
        api(`/v1/objects/${enc(by)}`).then((r) => r.json()).then((o) => ({ title: roomTitle(o, by) }), () => null),
      ]);
      if (gen !== this.#gen) return STALE;
    }
    this.#view = view; this.#above = above; this.#byTitle = byObject?.title ?? null; this.#byReadable = !!byObject;
    this.#absent = false;
    this.render();
    return "ok";
  }

  /** The status line as text (what a screen reader is told after a change), or null when not protected. */
  statusText() {
    const v = this.#view, key = statusKey(v, this.#byKind());
    if (!key) return null;
    return fill(this.#T(key), { time: timeText(v.at, this.lang), room: this.#byTitle ?? "" });
  }

  /** How the protecting room is named: readable or not, with a title or without. */
  #byKind() { return { readable: this.#byReadable, titled: !!this.#byTitle }; }

  /** Press an action: one with a confirmation asks first; `confirmed` sends it. */
  async act(action, confirmed = false) {
    if (!action || this.#busy || this.#disabled) return;
    if (action.confirm && !confirmed) {
      this.#confirm = action; this.#error = null;
      this.render();
      this.#focusKey("question");
      return;
    }
    const { path, init } = protectRequest(action);
    // whether the room was protected before: only then can a refusal end in "no longer write-protected"
    const was = !!this.#view && this.#view.state !== "none";
    if (this.#live) this.#live.textContent = "";
    this.#busy = true; this.#error = null; this.render();
    try {
      await this.#api(path, init);
    } catch (e) {
      // the refusal is shown at once; the room is read again behind it (the state may have changed
      // meanwhile); a read that fails keeps what is shown; the refusal stays (the same node: it is
      // not said twice)
      this.#error = { e, node: el("div", { class: "error", role: "alert", tabindex: "-1", "data-focus": "error" }, describeFailure(e, this.#T)) };
      this.render();
      await this.#reading({ after: true });
      this.#busy = false;
      // the focus goes back to a button only when the same action (op and room) is still offered:
      // after the state flipped, the button in that place may do the opposite
      const same = (x) => !!x && x.op === action.op && String(x.room).toLowerCase() === String(action.room).toLowerCase();
      const q = this.#confirm;
      if (q && !this.actions.some((x) => x.op === q.op && x.room === q.room)) this.#confirm = null;
      const again = this.actions.find(same);
      this.render();
      const key = !again ? null : this.#confirm ? "confirm" : again.focus ?? "act";
      // an outside load() may have cleared the refusal meanwhile: then the line takes the focus; a
      // room no longer protected shows its line for that ("no longer write-protected")
      if (!key || !this.#focusKey(key)) {
        if (!this.#focusKey("error") && !this.#focusKey("line") && was) { this.#after = { ok: true }; this.render(); this.#focusKey("line"); }
      }
      return;
    }
    this.#busy = false; this.#confirm = null; this.#error = null;
    // the line of the new state stays shown (also "no longer write-protected") until the next load()
    this.#after = { ok: true };
    this.#settle(await this.#reading({ after: true }));
    const detail = this.#view;
    this.dispatchEvent(new CustomEvent("i3cm-changed", { bubbles: true, composed: true }));
    this.dispatchEvent(new CustomEvent("room-protect-changed", { bubbles: true, composed: true, detail }));
  }

  /** After a change was made: the state read again (`read`, what #reading gave) is shown and said. */
  #settle(read) {
    if (read === "failed") {
      // the change was made, but what it left is not known: no state is claimed
      this.#view = null; this.#above = null; this.#byTitle = null; this.#byReadable = false;
      if (!this.#after?.failed) this.#after = { failed: el("div", { class: "error", role: "alert", tabindex: "-1", "data-focus": "line" }, this.#T("The change was made, but the room could not be read again.")) };
      this.render();
      this.#focusKey("line");
      return;
    }
    // overtaken by a read from outside that found nothing to show: nothing is said
    if (read !== "ok") return;
    // a read from outside may have overtaken this one (and dropped the line): the line of the new
    // state is shown again, so that "no longer write-protected" stays there and takes the focus
    if (!this.#after) this.#after = { ok: true };
    this.render();
    const v = this.#view;
    const said = v?.state === "none" ? this.#T("The room is no longer write-protected.") : this.statusText();
    // the focus on the button now offered, and the new state said there; else on the line, which says it itself
    if (this.#focusKey("act") || this.#focusKey("lift")) { if (this.#live) this.#live.textContent = said ?? ""; }
    else { if (this.#live) this.#live.textContent = ""; this.#focusKey("line"); }
  }

  /** The room could not be read again after a change: read it once more. */
  async retry() {
    if (this.#busy || !this.#after?.failed) return;
    this.#busy = true; this.render();
    const read = await this.#reading({ after: true });
    this.#busy = false;
    if (read === "ok" && this.#after?.failed) this.#after = { ok: true };
    this.#settle(read);
  }

  /** Close the question without changing anything; the focus goes back to the button. */
  cancel() {
    if (this.#busy) return;
    this.#confirm = null; this.#error = null;
    this.render();
    // back on the button that asked
    if (!this.#focusKey("lift")) this.#focusKey("act");
  }

  #focusKey(key) {
    const e = this.querySelector?.(`[data-focus="${key}"]`);
    if (!e) return false;
    e.focus?.();
    return true;
  }

  #label(a) { return fill(this.#T(a.label), { room: this.#byTitle ?? "" }); }

  render() {
    if (!this.#body) return;
    const T = this.#T, v = this.#view, after = this.#after;
    const section = (...kids) => el("section", { class: "rp", "aria-label": T("Write protection") }, ...kids);
    if (after?.failed) {
      this.hidden = false; this.#absent = false;
      this.#body.replaceChildren(section(after.failed,
        el("div", { class: "of-bar" }, el("fluent-button", { size: "small", "data-focus": "retry", disabled: this.#busy, onclick: () => this.retry() }, T("Try again")))));
      return;
    }
    if (!v) { this.#body.replaceChildren(); return; }
    const actions = this.actions;
    if (v.state === "none" && !actions.length && !this.#error && !after) {
      this.hidden = true; this.#absent = true; this.#body.replaceChildren();
      return;
    }
    this.hidden = false; this.#absent = false;
    const kids = [];
    const ids = `rp${this.#uid}`;
    const key = statusKey(v, this.#byKind());
    if (key) {
      const time = timeText(v.at, this.lang);
      const [before, rest] = splitAt(fill(T(key), { time }), "room");
      const link = rest == null ? null : UUID.test(String(v.by)) ? el("a", { href: objectHref(v.by) }, this.#byTitle) : this.#byTitle;
      kids.push(el("p", { class: "rp-line", tabindex: "-1", "data-focus": "line" },
        el("span", { class: "rp-lock", "aria-hidden": "true" }, LOCK), " ", before, link, rest ?? ""));
    } else if (after) {
      kids.push(el("p", { class: "rp-line", tabindex: "-1", "data-focus": "line" }, T("The room is no longer write-protected.")));
    }
    if (actions.length) {
      const off = this.#busy || !!this.#confirm || this.#disabled;
      const button = (a, nid) => el("fluent-button", { size: "small", "data-focus": a.focus, "aria-describedby": nid,
        disabled: off, onclick: () => this.act(a) }, this.#label(a));
      if (actions.some((a) => a.note)) {
        // a button with a note: the note right after it
        for (const a of actions) {
          const nid = a.note ? `${ids}-n-${a.focus}` : null;
          kids.push(el("div", { class: "of-bar" }, button(a, nid)), nid ? el("p", { class: "rp-note", id: nid }, T(a.note)) : null);
        }
      } else kids.push(el("div", { class: "of-bar" }, ...actions.map((a) => button(a, null))));
    }
    if (this.#confirm) {
      const a = this.#confirm, room = this.#byTitle ?? "";
      const escape = (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); this.cancel(); } };
      const qid = `${ids}-q`, did = `${ids}-d`;
      kids.push(el("div", { class: "rp-panel", role: "group", tabindex: "-1", "data-focus": "question", "aria-labelledby": qid, "aria-describedby": did, onkeydown: escape },
        el("strong", { id: qid }, fill(T(a.question), { room })),
        el("div", { id: did }, fill(T(a.describe), { room })),
        el("div", { class: "of-bar" },
          el("fluent-button", { size: "small", appearance: "primary", disabled: this.#busy || this.#disabled, "data-focus": "confirm", onclick: () => this.act(a, true) }, this.#label(a)),
          el("fluent-button", { size: "small", disabled: this.#busy, "data-focus": "cancel", onclick: () => this.cancel() }, T("Cancel"))),
        this.#error ? this.#error.node : null));
    } else if (this.#error) kids.push(this.#error.node);
    this.#body.replaceChildren(section(...kids));
  }
}

customElements.define("base-room-protect", BaseRoomProtect);

/**
 * <base-protected-by room="<id>">: the line of an object that a protected room keeps from being
 * written (`protectedBy` of the object's answer; the frame never works it out itself): a lock and
 * "Write-protected by the room <room> since …", the room's title as a link to its object (read
 * with GET /v1/objects/{room}, the time with GET /v1/rooms/{room}); "a room" when it has no title
 * or its object could not be read for another reason, "a room you cannot read" when that read is
 * refused (403, 404); never its id. The line is inline content (it may stand in a span). No buttons: the
 * protection is changed on the room's page. Attribute `refusal`: the line under a refusal
 * `room.protected`, without the time (only the object is read) and only when there is a link to
 * give (the refusal says the rest). Properties: `api`, `t`, `lang`, `state` (read only: `{ room,
 * readable, title, at }` or null). Methods: `load()` (reads the room again), `show(room)` (another
 * room, or none: the line goes; the old room is not named while the new one is read). Not a live
 * region: it is read where it stands. While nothing is shown it is hidden and empty.
 */
export class BaseProtectedBy extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #lang = null;
  #state = null;
  #reading = null;
  #gen = 0;

  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; if (this.#state) this.render(); }
  get api() { return this.#api; }
  set api(fn) { this.#api = fn; if (this.isConnected) this.load(); }
  get lang() { return this.#lang ?? globalThis.navigator?.language ?? "en"; }
  set lang(v) { this.#lang = v || null; if (this.#state) this.render(); }
  get room() { return this.getAttribute("room"); }
  get refusal() { return this.hasAttribute("refusal"); }
  /** What was read: `{ room, readable, title, at }`, or null. */
  get state() { return this.#state; }

  // moved within a form that is drawn anew: what was read (or is being read) stays
  connectedCallback() {
    if (!this.#state) this.hidden = true;
    if (this.#api && !this.#state && !this.#reading) this.load();
  }

  /** Another protecting room (the object was read again), or none: the line goes. */
  show(room) {
    if (!room) { this.removeAttribute("room"); this.#gen++; this.#state = null; this.#reading = null; this.render(); return Promise.resolve(); }
    // another room: the old one is not named (nor linked) while the new one is read
    if (this.#state && String(this.#state.room).toLowerCase() !== String(room).toLowerCase()) { this.#state = null; this.render(); }
    this.setAttribute("room", room);
    return this.load();
  }

  /** Read the protecting room (its title and, unless for a refusal, since when). */
  load() {
    const room = this.room, api = this.#api;
    if (!room || typeof api !== "function") return Promise.resolve();
    const gen = ++this.#gen;
    const p = Promise.all([
      // read; refused (not readable); or failed otherwise (named without a title). The id is never shown.
      api(`/v1/objects/${enc(room)}`).then((r) => r.json()).then((o) => ({ title: roomTitle(o, room) }), (e) => (unreadable(e) ? null : { title: null })),
      this.refusal ? null : api(`/v1/rooms/${enc(room)}`).then((r) => r.json()).then((a) => protectionOf(a, room)?.at ?? null, () => null),
    ]).then(([obj, at]) => {
      if (gen !== this.#gen) return;
      this.#state = { room, readable: !!obj, title: obj?.title ?? null, at: at ?? null };
      this.#reading = null;
      this.render();
    });
    this.#reading = p;
    return p;
  }

  /** The line as text, or null when nothing is shown. */
  statusText() {
    const s = this.#state;
    if (!s || (this.refusal && !this.#linked())) return null;
    return fill(this.#t(objectStatusKey({ ...this.#kind(), at: s.at, refusal: this.refusal })), { time: timeText(s.at, this.lang), room: s.title ?? "" });
  }

  #kind() { return { readable: !!this.#state?.readable, titled: !!this.#state?.title }; }
  /** A link is given for a room with a title and an id that is one. */
  #linked() { return !!this.#state?.title && UUID.test(String(this.#state.room)); }

  render() {
    const s = this.#state;
    // under a refusal the line only adds the way to the room: without a link it says nothing
    if (!s || (this.refusal && !this.#linked())) { this.hidden = true; this.replaceChildren(); return; }
    this.hidden = false;
    const key = objectStatusKey({ ...this.#kind(), at: s.at, refusal: this.refusal });
    const [before, rest] = splitAt(fill(this.#t(key), { time: timeText(s.at, this.lang) }), "room");
    const link = rest == null ? null : this.#linked() ? el("a", { href: objectHref(s.room) }, s.title) : s.title;
    this.replaceChildren(el("span", { class: "rp-line" },
      el("span", { class: "rp-lock", "aria-hidden": "true" }, LOCK), " ", before, link, rest ?? ""));
  }
}

customElements.define("base-protected-by", BaseProtectedBy);

/**
 * The line under a refusal `room.protected`: a <base-protected-by refusal> of `params.room`, which
 * links the protecting room when the caller reads it (else it stays empty and hidden), or null for
 * any other failure and when the room is `self`, the object at hand. The refusal's own text
 * (description and hint) is shown as before.
 */
export function protectedRefusal(e, { api, t, lang, self = null } = {}) {
  const room = protectedRoomOf(e, self);
  if (!room || typeof api !== "function") return null;
  const b = document.createElement("base-protected-by");
  b.setAttribute("room", room);
  b.setAttribute("refusal", "");
  b.hidden = true;
  b.t = t; b.lang = lang;
  b.api = api;
  return b;
}

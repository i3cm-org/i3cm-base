import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { hasFeature } from "../lib/features.js";
import { describeFailure } from "../lib/failure.js";
import { objectHref } from "../lib/i3cm-ui.js";
import { PROTECT_FEATURE, protectionOf, protectActions, protectRequest, statusKey, splitAt, timeText, roomTitle } from "../lib/room-protect.js";

const enc = encodeURIComponent;
const LOCK = "🔒";
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const STALE = Symbol("stale");

/**
 * <base-room-protect>: the write protection of a room (GET /v1/rooms/{id}, feature `room-protect`):
 * a line with a lock when the room is protected, by itself ("This room has been write-protected
 * since …") or through a room above ("Write-protected by the room above, <room>, since …", the room
 * as a link when the caller reads it), and the buttons the caller's right `protect` allows:
 * "Protect room" (also under a protection from above: the room's own protection, which stays when
 * the room above lifts its own), "Remove protection", and for an inherited protection "Remove
 * protection of <room>" (asked first: it lifts what that room gives to everything below it), when
 * the caller may protect at the protecting room.
 * Attribute: `room` (the room's id, required). Properties: `api`, `t` (texts; default the frame's),
 * `lang` (for the time; default the browser's), `disabled` (no button works, e.g. while a form is open).
 * A server without the feature is asked nothing but its version; a room not protected without a
 * button for the caller, or one the caller cannot ask about, shows nothing (`hidden`, `absent`,
 * event `protect-absent`). After a change it reads the room again and shows the new state in its
 * line (focusable, also "no longer write-protected") until it is loaded anew from outside, says it
 * through its live region, and dispatches `i3cm-changed` and `room-protect-changed` (detail: the
 * new state, null when the room could not be read again: then an error says so). A refusal is
 * shown under the buttons, or in the question, (role alert) with the server's text.
 */
export class BaseRoomProtect extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #lang = null;
  #view = null;          // protectionOf the room's answer
  #above = null;         // protectionOf the protecting room (inherited only), or null
  #byTitle = null;       // the title of the protecting room (inherited only; null when it cannot be read)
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
  get actions() { return protectActions(this.#view, this.#above); }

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
    let above = null, byTitle = null;
    if (view.state === "inherited") {
      const by = view.by;
      [above, byTitle] = await Promise.all([
        api(`/v1/rooms/${enc(by)}`).then((r) => r.json()).then((a) => protectionOf(a, by), () => null),
        api(`/v1/objects/${enc(by)}`).then((r) => r.json()).then(roomTitle, () => null),
      ]);
      if (gen !== this.#gen) return STALE;
    }
    this.#view = view; this.#above = above; this.#byTitle = byTitle;
    this.#absent = false;
    this.render();
    return "ok";
  }

  /** The status line as text (what a screen reader is told after a change), or null when not protected. */
  statusText() {
    const v = this.#view, key = statusKey(v, { readable: !!this.#byTitle });
    if (!key) return null;
    return fill(this.#T(key), { time: timeText(v.at, this.lang), room: this.#byTitle ?? "" });
  }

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
    this.#busy = true; this.#error = null; this.render();
    try {
      await this.#api(path, init);
    } catch (e) {
      this.#busy = false;
      this.#error = { e, node: el("div", { class: "error", role: "alert" }, describeFailure(e, this.#T)) };
      this.render();
      this.#focusKey(this.#confirm ? "confirm" : "act");
      return;
    }
    this.#busy = false; this.#confirm = null; this.#error = null;
    // the line of the new state stays shown (also "no longer write-protected") until the next load()
    this.#after = { ok: true };
    const read = await this.#reading({ after: true });
    if (read === "failed") {
      // the change was made, but what it left is not known: no state is claimed
      this.#view = null; this.#above = null; this.#byTitle = null;
      this.#after = { failed: el("div", { class: "error", role: "alert", tabindex: "-1", "data-focus": "line" }, this.#T("The change was made, but the room could not be read again.")) };
      this.render();
      this.#focusKey("line");
    } else {
      this.render();
      if (this.#live) this.#live.textContent = this.statusText() ?? this.#T("The room is no longer write-protected.");
      if (!this.#focusKey("act")) this.#focusKey("line");
    }
    const detail = this.#view;
    this.dispatchEvent(new CustomEvent("i3cm-changed", { bubbles: true, composed: true }));
    this.dispatchEvent(new CustomEvent("room-protect-changed", { bubbles: true, composed: true, detail }));
  }

  /** Close the question without changing anything; the focus goes back to the button. */
  cancel() {
    if (this.#busy) return;
    this.#confirm = null; this.#error = null;
    this.render();
    this.#focusKey("act");
  }

  #focusKey(key) {
    const e = this.querySelector?.(`[data-focus="${key}"]`);
    if (!e) return false;
    e.focus?.();
    return true;
  }

  #label(a) { return fill(this.#T(a.label), { room: this.#byTitle ?? a.room }); }

  render() {
    if (!this.#body) return;
    const T = this.#T, v = this.#view, after = this.#after;
    const section = (...kids) => el("section", { class: "rp", "aria-label": T("Write protection") }, ...kids);
    if (after?.failed) {
      this.hidden = false; this.#absent = false;
      this.#body.replaceChildren(section(after.failed));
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
    const ids = String(this.room ?? "").replace(/[^\w-]/g, "_");
    const readable = !!this.#byTitle;
    const key = statusKey(v, { readable });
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
      const notes = [];
      const buttons = actions.map((a, i) => {
        const nid = a.note ? `rp-n-${ids}-${i}` : null;
        if (nid) notes.push(el("p", { class: "rp-note", id: nid }, T(a.note)));
        return el("fluent-button", { size: "small", "data-focus": i === 0 ? "act" : `act${i}`, "aria-describedby": nid,
          disabled: off, onclick: () => this.act(a) }, this.#label(a));
      });
      kids.push(el("div", { class: "of-bar" }, ...buttons), ...notes);
    }
    if (this.#confirm) {
      const a = this.#confirm, room = this.#byTitle ?? a.room;
      const escape = (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); this.cancel(); } };
      const qid = `rp-q-${ids}`, did = `rp-d-${ids}`;
      kids.push(el("div", { class: "rp-panel", role: "group", tabindex: "-1", "data-focus": "question", "aria-labelledby": qid, "aria-describedby": did, onkeydown: escape },
        el("strong", { id: qid }, fill(T("Remove the protection of {room}?"), { room })),
        el("div", { id: did }, fill(T("This lifts the write protection that {room} gives to everything below it. Rooms that are protected themselves, or through a room further up, stay protected."), { room })),
        el("div", { class: "of-bar" },
          el("fluent-button", { size: "small", appearance: "primary", disabled: this.#busy || this.#disabled, "data-focus": "confirm", onclick: () => this.act(a, true) }, this.#label(a)),
          el("fluent-button", { size: "small", disabled: this.#busy, "data-focus": "cancel", onclick: () => this.cancel() }, T("Cancel"))),
        this.#error ? this.#error.node : null));
    } else if (this.#error) kids.push(this.#error.node);
    this.#body.replaceChildren(section(...kids));
  }
}

customElements.define("base-room-protect", BaseRoomProtect);

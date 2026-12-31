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
 * a line with a lock when the room is protected, by itself ("Write-protected since …") or through a
 * room above ("Write-protected through <room> since …", the room as a link), and the buttons the
 * caller's right `protect` allows: "Protect room", "Remove protection", and for an inherited
 * protection "Remove protection of <room>" (asked first: it lifts the protection of that room and
 * of everything below it), when the caller may protect at the protecting room.
 * Attribute: `room` (the room's id, required). Properties: `api`, `t` (texts; default the frame's),
 * `lang` (for the time; default the browser's).
 * A server without the feature is asked nothing but its version; a room not protected without a
 * button for the caller, or one the caller cannot ask about, shows nothing (`hidden`, `absent`,
 * event `protect-absent`). After a change it reads the room again, says the new state through its
 * live region, and dispatches `i3cm-changed` and `room-protect-changed` (detail: the new state);
 * a refusal is shown under the buttons (role alert) with the server's text.
 */
export class BaseRoomProtect extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #lang = null;
  #view = null;          // protectionOf the room's answer
  #above = null;         // protectionOf the protecting room (inherited only), or null
  #byTitle = null;       // the title of the protecting room (inherited only)
  #absent = false;
  #busy = false;
  #confirm = null;       // the action waiting for its confirmation
  #error = null;         // { e, node }: the refusal shown (the same node while it stays)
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

  /** Read the room's protection. Resolves to "ok" or "absent"; a read overtaken by a newer one to the newer one's result. */
  load() {
    const p = this.#read().then((s) => (s !== STALE ? s : this.#latest !== p ? this.#latest : undefined));
    this.#latest = p;
    return p;
  }
  async #read() {
    const room = this.room, api = this.#api;
    if (!room || typeof api !== "function") return undefined;
    const gen = ++this.#gen;
    const absent = () => {
      this.#view = null; this.#above = null; this.#absent = true; this.hidden = true;
      this.#body?.replaceChildren();
      this.dispatchEvent(new CustomEvent("protect-absent", { bubbles: true }));
      return "absent";
    };
    if (!(await hasFeature(api, PROTECT_FEATURE))) return gen === this.#gen ? absent() : STALE;
    let view;
    try { view = protectionOf(await (await api(`/v1/rooms/${enc(room)}`)).json(), room); }
    catch { view = null; }
    if (gen !== this.#gen) return STALE;
    if (!view) return absent();
    let above = null, byTitle = null;
    if (view.state === "inherited") {
      const by = view.by;
      [above, byTitle] = await Promise.all([
        api(`/v1/rooms/${enc(by)}`).then((r) => r.json()).then((a) => protectionOf(a, by), () => null),
        api(`/v1/objects/${enc(by)}`).then((r) => r.json()).then(roomTitle, () => null),
      ]);
      if (gen !== this.#gen) return STALE;
    }
    this.#view = view; this.#above = above; this.#byTitle = byTitle ?? view.by;
    this.#absent = false;
    this.render();
    return "ok";
  }

  /** The status line as text (what a screen reader is told after a change), or null when not protected. */
  statusText() {
    const v = this.#view, key = statusKey(v);
    if (!key) return null;
    return fill(this.#T(key), { time: timeText(v.at, this.lang), room: this.#byTitle ?? v.by });
  }

  /** Press an action: one with a confirmation asks first; `confirmed` sends it. */
  async act(action, confirmed = false) {
    if (!action || this.#busy) return;
    if (action.confirm && !confirmed) {
      this.#confirm = action;
      this.render();
      this.#focusKey("question");
      return;
    }
    const { path, init } = protectRequest(action);
    this.#busy = true; this.render();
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
    await this.load();
    this.render();
    // the new state is said; the focus goes to the button now offered, else to the line
    if (this.#live) this.#live.textContent = this.statusText() ?? this.#T("The room is no longer write-protected.");
    if (!this.#focusKey("act")) this.#focusKey("line");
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
    const v = this.#view;
    if (!v) { this.#body.replaceChildren(); return; }
    const T = this.#T, actions = this.actions;
    if (v.state === "none" && !actions.length && !this.#error) {
      this.hidden = true; this.#absent = true; this.#body.replaceChildren();
      return;
    }
    this.hidden = false; this.#absent = false;
    const kids = [];
    const key = statusKey(v);
    if (key) {
      const time = timeText(v.at, this.lang);
      const [before, after] = splitAt(fill(T(key), { time }), "room");
      const name = this.#byTitle ?? v.by;
      const link = after == null ? null : UUID.test(String(v.by)) ? el("a", { href: objectHref(v.by) }, name) : name;
      kids.push(el("p", { class: "rp-line", tabindex: "-1", "data-focus": "line" },
        el("span", { class: "rp-lock", "aria-hidden": "true" }, LOCK), " ", before, link, after ?? ""));
    }
    if (actions.length) {
      kids.push(el("div", { class: "of-bar" }, ...actions.map((a, i) => el("fluent-button", { size: "small", "data-focus": i === 0 ? "act" : `act${i}`,
        disabled: this.#busy || !!this.#confirm, onclick: () => this.act(a) }, this.#label(a)))));
    }
    if (this.#confirm) {
      const a = this.#confirm, room = this.#byTitle ?? a.room;
      const escape = (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); this.cancel(); } };
      const qid = `rp-q-${String(this.room ?? "").replace(/[^\w-]/g, "_")}`;
      kids.push(el("div", { class: "rp-panel", role: "group", tabindex: "-1", "data-focus": "question", "aria-labelledby": qid, onkeydown: escape },
        el("strong", { id: qid }, fill(T("Remove the protection of {room}?"), { room })),
        el("div", {}, fill(T("This lifts the write protection of {room} and of everything below it."), { room })),
        el("div", { class: "of-bar" },
          el("fluent-button", { size: "small", appearance: "primary", disabled: this.#busy, "data-focus": "confirm", onclick: () => this.act(a, true) }, this.#label(a)),
          el("fluent-button", { size: "small", disabled: this.#busy, "data-focus": "cancel", onclick: () => this.cancel() }, T("Cancel")))));
    }
    if (this.#error) kids.push(this.#error.node);
    this.#body.replaceChildren(el("section", { class: "rp", "aria-label": T("Write protection") }, ...kids));
  }
}

customElements.define("base-room-protect", BaseRoomProtect);

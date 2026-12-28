import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { hasFeature } from "../lib/features.js";
import { objectHref } from "../lib/i3cm-ui.js";
import { mySeatsAnswer, mySeatView, focusAfterLeave, seatRequest, confirmTexts, seatRefusal } from "../lib/seats.js";

const STALE = Symbol("stale");
/** A refusal after which the list is read again: what was shown is out of date. */
const stale = (e) => seatRefusal(e).reload || e?.status === 404;
let seq = 0;
const errorText = (e) => [e?.description || e?.message || String(e), e?.hint].filter(Boolean).join(" ");
const errorLine = (e) => el("div", { class: "error" }, e?.description || e?.message || String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null);

/**
 * <base-my-seats>: the seats the caller holds across rooms ("My seats", a tab of "My settings"),
 * from GET /v1/me/seats: direct seats and seats through a group. One row per seat: the room (a
 * link to the object it serves, else to the room; "a room you cannot read" without a link where
 * the answer names no title), the seat, its room kind, the module, "via group {g}" (or "via a
 * group you cannot read") for a seat held through a group, and "Leave seat" for a direct seat
 * that names its `holder` and whose `_may.unseat` is not false (the question of the seats block;
 * lib/seats.js).
 * Only where the server names the feature `seats`; otherwise it asks nothing more and stays hidden
 * (`unavailable`).
 * Attributes: `heading` (default "My seats"), `level` (of the heading, 2 to 6; default 3),
 * `hide-heading` (the heading only for a screen reader, where a tab names the block already; the
 * focus then goes to the table or the note "You hold no seats." instead).
 * Properties: `api`, `t` (texts; default the frame's).
 * After leaving it reads the list again and dispatches `i3cm-changed`; `i3cm-changed` from
 * elsewhere makes it read again. Event `my-seats-loaded` (detail: the normalized rows).
 */
export class BaseMySeats extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #notice = null;        // a refusal whose row is gone after reading again: shown above the table
  #held = null;          // the focus key to give back after loading
  #rows = null;          // the normalized answer (null before the first read)
  #error = null;
  #loading = false;
  #unavailable = false;
  #latest = null;
  #gen = 0;
  #panel = null;         // { key, panel: "confirm"|"error", busy, error, trigger }
  #errors = new WeakMap();
  #focus = null;
  #uid = `ms${++seq}`;
  #live = null;
  #alert = null;
  #body = null;
  #onChanged = (ev) => { if (ev.target !== this && !this.contains?.(ev.target) && this.isConnected && this.#rows) this.load(); };

  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; this.render(); }
  get api() { return this.#api; }
  set api(fn) { this.#api = fn; if (this.isConnected) this.load(); }
  /** The normalized rows last read (null before). */
  get rows() { return this.#rows; }
  /** The server does not name the feature `seats`: nothing is shown. */
  get unavailable() { return this.#unavailable; }
  /** The open panel (for tests): `{key, panel, …}` or null. */
  get panel() { return this.#panel; }

  connectedCallback() {
    if (!this.#live) {
      this.#live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
      this.#alert = el("div", { class: "sr-only", role: "alert" });
      this.#body = el("div", { class: "ms-body" });
      this.append(this.#body, this.#live, this.#alert);
    }
    globalThis.document?.addEventListener?.("i3cm-changed", this.#onChanged);
    if (this.#api && !this.#rows && !this.#loading && !this.#error && !this.#unavailable) this.load();
  }
  disconnectedCallback() { globalThis.document?.removeEventListener?.("i3cm-changed", this.#onChanged); }

  #T = (s) => this.#t(s);
  #say(text) { if (this.#live) { this.#live.textContent = ""; this.#live.textContent = text ?? ""; } }
  #views(rows = this.#rows) { return (rows ?? []).map((r) => mySeatView(r, this.#t)); }

  /** Read the list. Resolves to "ok", "error" or "unavailable"; a read a newer one overtakes resolves to the newer one's result. */
  load() {
    const p = this.#read().then((s) => (s !== STALE ? s : this.#latest !== p ? this.#latest : undefined));
    this.#latest = p;
    return p;
  }
  async #read() {
    const api = this.#api;
    if (typeof api !== "function") return undefined;
    const gen = ++this.#gen;
    // while loading the buttons are disabled and may drop the focus: it comes back afterwards
    // (a read that overtakes another keeps the key the first one took)
    this.#held ??= this.#focused();
    this.#loading = true; this.render();
    const seats = await hasFeature(api, "seats");
    if (gen !== this.#gen) return STALE;
    if (!seats) {
      this.#loading = false; this.#unavailable = true; this.hidden = true; this.#held = null; this.render();
      return "unavailable";
    }
    this.#unavailable = false; this.hidden = false;
    try {
      const rows = mySeatsAnswer(await (await api("/v1/me/seats")).json());
      if (gen !== this.#gen) return STALE;
      this.#rows = rows; this.#error = null; this.#notice = null;
      if (this.#alert) this.#alert.textContent = "";
      // a panel of a row that is gone closes
      if (this.#panel && !rows.some((r) => r.key === this.#panel.key)) this.#panel = null;
      this.dispatchEvent(new CustomEvent("my-seats-loaded", { detail: rows }));
    } catch (e) {
      if (gen !== this.#gen) return STALE;
      this.#error = e;
    }
    this.#loading = false;
    this.render();
    // the focus fell to nothing meanwhile (not moved by someone): back to where it was
    const held = this.#held, doc = globalThis.document, a = doc?.activeElement;
    this.#held = null;
    if (held && (!a || a === doc.body)) this.#focusKey(held);
    return this.#error ? "error" : "ok";
  }

  /** Focus the heading. */
  focusHeading() { this.#focusKey("head"); }
  /** Focus by key, else the heading; the heading is the table (or the note without seats) when it
   *  is hidden, also as the fallback of a key that is gone. */
  #focusKey(key) {
    const head = () => (this.hasAttribute("hide-heading") ? this.#find("list") : null) ?? this.#find("head");
    ((key === "head" ? null : this.#find(key)) ?? head())?.focus?.();
  }
  /** The `data-focus` of the element of this block that has the focus, else null. */
  #focused() {
    const a = globalThis.document?.activeElement;
    return a && a !== this && this.contains?.(a) ? a.getAttribute?.("data-focus") ?? null : null;
  }

  #row(key) { return this.#rows?.find((r) => r.key === key) ?? null; }

  /** "Leave seat": asks first ("Leave seat {seat}?", "You lose the rights of this seat."). */
  ask(key) {
    const row = this.#row(key);
    if (!row || this.#panel?.busy) return;
    const v = mySeatView(row, this.#t);
    if (!v.leave) return;
    this.#notice = null;
    this.#panel = { key, panel: "confirm", texts: confirmTexts("leave", { seat: v.label }, this.#t), trigger: `${key}|leave` };
    // the question takes the focus (read out with its text), not the button that takes rights away
    this.#focus = `${key}|question`;
    this.render();
  }

  /** Close the open panel; the focus goes back to what opened it. */
  closePanel() {
    const p = this.#panel;
    if (!p || p.busy) return;
    this.#panel = null;
    this.#focus = this.#row(p.key) ? p.trigger : "head";
    this.render();
  }

  /** Confirm the open question: leave the seat. Resolves to true when it was left. */
  async confirm() {
    const p = this.#panel, row = p && this.#row(p.key);
    if (p?.panel !== "confirm" || p.busy || !row) return false;
    const v = mySeatView(row, this.#t), before = this.#views();
    p.busy = true; this.render();
    try {
      const { path, init } = seatRequest("unseat", { room: row.room, seat: row.seat, holder: row.holder });
      await this.#api(path, init);
    } catch (e) {
      // what was shown is out of date (not a holder any more, the room or its kind gone): read again first
      if (stale(e)) await this.load();
      if (this.#row(p.key)) {
        this.#panel = { key: p.key, panel: "error", error: e, trigger: p.trigger };
        this.#focus = `${p.key}|close`;
      } else {
        this.#panel = null;
        this.#focus = "head";
        this.#notice = e;
      }
      this.render();
      return false;
    }
    this.#panel = null;
    this.#notice = null;
    // the row goes at once; reading again brings what is left (a failed read keeps the rest)
    this.#rows = this.#rows.filter((r) => r.key !== row.key);
    this.render();
    this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { room: row.room }, bubbles: true, composed: true }));
    await this.load();
    this.#say(fill(this.#T("You left {seat}."), { seat: v.label }));
    const next = focusAfterLeave(before, row.key, this.#views());
    this.#focus = next ? `${next}|leave` : "head";
    this.render();
    return true;
  }

  #showError(e) {
    if (this.#alert) { this.#alert.textContent = ""; this.#alert.textContent = errorText(e); }
  }

  // ---- rendering --------------------------------------------------------------------------
  #all() { return [...(this.querySelectorAll?.("[data-focus]") ?? [])]; }
  #find(key) { return this.#all().find((x) => x.getAttribute("data-focus") === key) ?? null; }
  #level() { const n = Number(this.getAttribute("level")); return n >= 2 && n <= 6 ? `h${n}` : "h3"; }
  /** The line of an error; a new error is said once by the alert region. */
  #error$(e) {
    if (!e || typeof e !== "object") return errorLine(e);
    let line = this.#errors.get(e);
    if (!line) { this.#errors.set(e, line = errorLine(e)); this.#showError(e); }
    return line;
  }

  /** Render; the focus stays where it was unless an action names where it goes. */
  render() {
    if (!this.#body) return;
    const active = globalThis.document?.activeElement;
    const keep = active && active !== this && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    this.#draw();
    const key = this.#focus ?? keep;
    this.#focus = null;
    if (key) this.#focusKey(key);
  }

  #draw() {
    const T = this.#T;
    this.setAttribute("aria-busy", this.#loading ? "true" : "false");
    if (this.#unavailable) { this.#body.replaceChildren(); return; }
    const headId = `${this.#uid}-head`;
    const head = el(this.#level(), { id: headId, tabindex: "-1", "data-focus": "head", class: this.hasAttribute("hide-heading") ? "sr-only" : null }, this.getAttribute("heading") || T("My seats"));
    const again = el("fluent-button", { size: "small", "data-focus": "again", onclick: () => this.load() }, T("Try again"));
    const rows = this.#rows;
    const status = [
      this.#loading && !rows ? el("p", { class: "gv-info" }, T("Loading…")) : null,
      this.#error ? this.#error$(this.#error) : null,
      this.#error ? again : null,
      this.#notice ? this.#error$(this.#notice) : null,
    ];
    if (!rows) { this.#body.replaceChildren(...[head, ...status].filter(Boolean)); return; }
    const views = this.#views(rows);
    this.#body.replaceChildren(...[
      head, ...status,
      views.length
        // a narrow screen scrolls the table in its own region
        ? el("div", { class: "rs-scroll", role: "region", tabindex: "0", "data-focus": "scroll", "aria-label": fill(T("{heading}: table, scrolls sideways"), { heading: this.getAttribute("heading") || T("My seats") }) },
          el("table", { class: "rs-table ms-table", "aria-labelledby": headId, tabindex: "-1", "data-focus": "list" },
            el("thead", {}, el("tr", {}, [T("Room"), T("Seat"), T("Kind"), T("Module"), T("Actions")].map((h) => el("th", { scope: "col" }, h)))),
            el("tbody", {}, views.map((v) => this.#tr(v)))))
        : this.#loading ? null : el("p", { class: "empty", tabindex: "-1", "data-focus": "list" }, T("You hold no seats.")),
    ].filter(Boolean));
  }

  #tr(v) {
    const T = this.#T, p = this.#panel?.key === v.key ? this.#panel : null;
    const busy = !!this.#panel?.busy || this.#loading;
    const link = (l) => { try { return el("a", { href: objectHref(l.id) }, l.title); } catch { return l.title; } };
    const room = el("td", {}, !v.links.length ? el("span", { class: "gv-info" }, v.roomText)
      : v.links.length === 1 ? link(v.links[0]) : el("ul", { class: "rs-serves" }, v.links.map((l) => el("li", {}, link(l)))));
    const seat = el("th", { scope: "row", tabindex: "-1", "data-focus": `${v.key}|head` }, v.seatTitle,
      v.viaText ? el("div", { class: "gv-info ms-via" }, v.viaText) : null);
    const actions = el("td", {},
      v.leave ? el("fluent-button", { size: "small", disabled: busy, "data-focus": `${v.key}|leave`, "aria-label": v.aria, onclick: () => this.ask(v.key) }, T("Leave seat")) : null,
      p ? this.#panelOf(v, p) : null);
    return el("tr", { "data-key": v.key }, room, seat, el("td", {}, v.kindTitle), el("td", {}, v.module), actions);
  }

  #panelOf(v, p) {
    const T = this.#T;
    const escape = (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); this.closePanel(); } };
    if (p.panel === "error") {
      return el("div", { class: "rs-panel", onkeydown: escape }, this.#error$(p.error),
        el("fluent-button", { size: "small", appearance: "subtle", "data-focus": `${v.key}|close`, onclick: () => this.closePanel() }, T("Close")));
    }
    const qid = `${this.#uid}-${v.key}-q`.replace(/[^\w-]/g, "_");
    return el("div", { class: "rs-panel", role: "group", tabindex: "-1", "data-focus": `${v.key}|question`, "aria-labelledby": qid, onkeydown: escape },
      el("strong", { id: qid }, p.texts.title), el("div", {}, p.texts.text),
      el("div", { class: "of-bar" },
        el("fluent-button", { size: "small", appearance: "primary", disabled: !!p.busy, "data-focus": `${v.key}|confirm`, onclick: () => this.confirm() }, p.texts.confirm),
        el("fluent-button", { size: "small", disabled: !!p.busy, "data-focus": `${v.key}|cancel`, onclick: () => this.closePanel() }, T("Cancel"))));
  }
}

customElements.define("base-my-seats", BaseMySeats);

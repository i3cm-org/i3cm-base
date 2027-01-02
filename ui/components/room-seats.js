import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { listSearch, slotParams, aborted } from "../lib/search-slot.js";
import { hasFeature } from "../lib/features.js";
import { objectHref } from "../lib/i3cm-ui.js";
import {
  seatsAnswer, seatView, rightText, needsProfiles, holderPickerType, seatRequest, replaceOrder, confirmTexts,
  seatRefusal, seatsAbsent, servingKinds, typesOfObject, roomOfObject, alsoFor, roomsAbove,
} from "../lib/seats.js";
// the search of holders, shared with <base-principal-picker>
import { holderKind, namedCandidates, holderPickerPath } from "../lib/principal-search.js";
import "./search-slot.js";

const PICK_PAGE = 50;
const uuid = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
const enc = encodeURIComponent;
/** The title with the toggletip after it, its last word and the button kept on one line. */
const tipWithTitle = (title, tip) => {
  const s = String(title ?? ""), cut = s.trimEnd().lastIndexOf(" ");
  return [cut < 0 ? "" : s.slice(0, cut + 1), el("span", { class: "rs-nowrap" }, cut < 0 ? s : s.slice(cut + 1), " ", tip)];
};
const ICON = { account: "👤", person: "👤", group: "👥", carrier: "•" };
// what a holder is, said to a screen reader (the symbol is hidden from it)
const KIND_TEXT = { account: "Account", person: "Person", group: "Group" };
const STALE = Symbol("stale");
const NO_KIND = Symbol("no kind");
let seq = 0;
const errorText = (e) => [e?.description || e?.message || String(e), e?.hint].filter(Boolean).join(" ");
// a message to say, or a function that gives it once the seats were read again
const spoken = (said) => (typeof said === "function" ? said() : said);
// `alert`: a line inserted once (a section of its own); the block itself says its errors through
// one alert region that stays, since it renders its rows anew
const errorLine = (e, extra = null, alert = true) => el("div", { class: "error", role: alert ? "alert" : null }, e?.description || e?.message || String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null, extra);

/**
 * <base-room-seats>: the seats of a room with a room kind (GET /v1/rooms/{id}/seats), one row per
 * declared seat, vacant ones too: title (description as a toggletip), profiles (their rights on
 * request), holders, and the actions the seat offers by `fill`, `single` and `_may` (lib/seats.js).
 * Attributes: `room` (the room's id, required), `object` (the object the room serves, when the
 * block stands at that object: "Also for:" names the others; without it "Room of:" names them),
 * `heading` (the heading; default "Seats"), `level` (of the heading, 2 to 6; default 3),
 * `readonly` (seats only, no actions, no rooms above).
 * Properties: `api`, `t` (texts; default the frame's), `me` (the caller's account id; normally not
 * needed: the holder that is the caller carries `me: true`). A room without a kind (`kind: null`
 * in the answer, or a kind of a module that is not active) or one the caller cannot read shows
 * nothing (`hidden`, `absent`, event `seats-absent`). After its own writes it reads the
 * seats again and dispatches `i3cm-changed`; `i3cm-changed` from elsewhere makes it read again.
 * Event `seats-loaded` (detail: the normalized answer) after every read; `seats-gone` when the
 * room is no longer readable after an own write (detail: { message }).
 */
export class BaseRoomSeats extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #me = null;            // set by the property: the caller's account id (the answer marks it with `me`)
  #answer = null;
  #error = null;
  #loading = false;
  #absent = false;
  #absentWhy = null;     // why the last read was absent: "kind" (no kind, a module not active) or "unreadable"
  #notice = null;        // a refusal whose row is gone after reading again: shown above the table
  #latest = null;        // the newest load(): an older one that is overtaken resolves to its result
  #rows = new Map();     // seat name → its open panel: { panel: "pick"|"confirm"|"error", busy, … }
  #flags = new Map();    // seat name → { tip, rights }: the toggletip and the rights shown
  #above = null;         // null: closed; { blocks, error, loading }
  #assign = null;        // profile name → assign (GET /v1/profiles), read for a picker when needed
  #idem = null;          // { what, key }: a repeat of the same request carries the same Idempotency-Key
  #errors = new WeakMap(); // error → its line: shown again, not inserted anew (a screen reader says it once)
  #focus = null;         // data-focus key to focus after the next render
  #gen = 0;
  #uid = `rs${++seq}`;
  #live = null;
  #alert = null;         // says each new error once (role="alert", stays for the block's life)
  #held = null;          // the focus key to give back after loading (kept over overlapping loads)
  #body = null;
  #onChanged = (ev) => { if (ev.target !== this && !this.contains?.(ev.target) && this.isConnected) this.load(); };

  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; if (this.#answer) this.render(); }
  get api() { return this.#api; }
  set api(fn) { this.#api = fn; if (this.isConnected) this.load(); }
  get me() { return this.#me; }
  set me(v) { this.#me = v; if (this.#answer) this.render(); }
  get room() { return this.getAttribute("room"); }
  get object() { return this.getAttribute("object"); }
  get readonly() { return this.hasAttribute("readonly"); }
  /** The normalized answer last read (null before). */
  get answer() { return this.#answer; }
  /** The room has no kind or is not readable: the block shows nothing. */
  get absent() { return this.#absent; }
  /** The state of a row (for tests): its open panel, its error. */
  rowState(name) { return this.#rows.get(name) ?? null; }

  connectedCallback() {
    if (!this.#live) {
      this.#live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
      this.#alert = el("div", { class: "sr-only", role: "alert" });
      this.#body = el("div", { class: "rs-body" });
      this.append(this.#body, this.#live, this.#alert);
    }
    globalThis.document?.addEventListener?.("i3cm-changed", this.#onChanged);
    // shown again (a block that renders anew appends its blocks again): read only what was never
    // read; a failed read waits for "Try again"
    if (this.#api && !this.#answer && !this.#loading && !this.#absent && !this.#error) this.load();
  }
  disconnectedCallback() { globalThis.document?.removeEventListener?.("i3cm-changed", this.#onChanged); }

  #T = (s) => this.#t(s);
  #say(text) { if (this.#live) this.#live.textContent = text ?? ""; }
  /** Empty the alert region (after a read or write that succeeded). */
  #quiet() { if (this.#alert) this.#alert.textContent = ""; }
  /** The caller's id for the rows, where the property gives it (else only `me: true` of a holder counts). */
  #mine() { return this.#me ?? null; }
  #view(seat, a = this.#answer) { return seatView(seat, { me: this.#mine(), retired: a?.retired, readonly: this.readonly, module: a?.module }, this.#t); }

  /**
   * Read the seats. Resolves to "ok", "error" or "absent" (no kind, not readable); a read that a
   * newer one overtakes resolves to the newer one's result.
   */
  load() { return this.#load(false); }
  /** `keep`: the notice of a refusal stays (the reading again right after that refusal). */
  #load(keep) {
    const p = this.#read(keep).then((s) => (s !== STALE ? s : this.#latest !== p ? this.#latest : undefined));
    this.#latest = p;
    return p;
  }
  async #read(keep = false) {
    const room = this.room, api = this.#api;
    if (!room || typeof api !== "function") return undefined;
    const gen = ++this.#gen;
    // while loading the buttons are disabled and may drop the focus: it comes back afterwards
    // (a load that overtakes another keeps the key the first one took)
    this.#held ??= this.#focused();
    this.#loading = true; this.render();
    try {
      const answer = seatsAnswer(await (await api(`/v1/rooms/${enc(room)}/seats`)).json());
      if (gen !== this.#gen) return STALE;
      // a room without a kind answers with no seats: no section, as for a room not readable
      if (answer.absent) throw NO_KIND;
      this.#answer = answer; this.#error = null; this.#absent = false; this.#absentWhy = null; this.hidden = false;
      // a read that succeeds ends the notice of an earlier refusal, unless it is that refusal's own
      if (!keep) this.#notice = null;
      this.#quiet();
      this.dispatchEvent(new CustomEvent("seats-loaded", { detail: this.#answer }));
    } catch (e) {
      if (gen !== this.#gen) return STALE;
      if (e === NO_KIND || seatsAbsent(e)) {
        this.#answer = null; this.#error = null; this.#loading = false; this.#absent = true; this.hidden = true; this.#held = null;
        this.#absentWhy = e === NO_KIND ? "kind" : "unreadable";
        this.render();
        this.dispatchEvent(new CustomEvent("seats-absent", { detail: { error: e === NO_KIND ? null : e } }));
        return "absent";
      }
      this.#error = e;
    }
    this.#loading = false;
    this.render();
    const held = this.#held;
    this.#held = null;
    this.#regain(held);
    return this.#error ? "error" : "ok";
  }
  /** The `data-focus` of the element of this block that has the focus, else null. */
  #focused() {
    const a = globalThis.document?.activeElement;
    return a && this.#owns(a) ? a.getAttribute?.("data-focus") ?? null : null;
  }
  /** Give the focus back to `key` if it fell to nothing meanwhile (not if someone moved it). */
  #regain(key) {
    const doc = globalThis.document, a = doc?.activeElement;
    if (key && !this.#focus && (!a || a === doc.body)) this.#focusKey(key, null);
  }

  /** Focus the heading of the block (a link "Seats" or "through seat …" leads here). */
  focusHeading() { const h = this.#find("head"); h?.focus?.(); h?.scrollIntoView?.({ block: "nearest" }); }

  // ---- actions ----------------------------------------------------------------------------
  #seat(name) { return this.#answer?.seats.find((s) => s.name === name) ?? null; }
  #busy(name) { return !!this.#rows.get(name)?.busy; }

  /** Open the holder picker of a row: `mode` "fill" (grant), "operation" or "replace". */
  async openPicker(name, mode, trigger = null) {
    const seat = this.#seat(name);
    if (!seat || this.#busy(name)) return;
    const p = { panel: "pick", mode, items: [], after: null, done: false, text: "", filter: "", slot: null, error: null, seq: 0, type: null, trigger,
      // "Replace…" replaces the holder shown when it was opened
      old: mode === "replace" ? seat.holders[0] ?? null : null };
    this.#rows.set(name, p);
    this.#focus = `${name}|filter`;
    this.render();
    // the profiles of the answer say `assign`; GET /v1/profiles only where one does not (a failed
    // read is not kept: the next picker asks again)
    if (!this.#assign && needsProfiles(seat)) {
      try {
        const list = await (await this.#api("/v1/profiles")).json();
        this.#assign = Object.fromEntries((Array.isArray(list) ? list : list?.profiles ?? []).filter((x) => x?.name).map((x) => [x.name, x.assign]));
      } catch { /* the picker lists carriers; the server refuses what does not fit */ }
      if (this.#rows.get(name) !== p) return;
    }
    p.type = holderPickerType(seat, this.#assign ?? {}, this.#answer?.module);
    const probe = listSearch(this.#api).then((ok) => {
      if (!ok || this.#rows.get(name) !== p) return;
      p.slot = this.#slot(name, p);
      // a text typed meanwhile into the filter field goes on in the slot
      if (p.filter.trim()) p.slot.value = p.filter;
      this.render();
    });
    await Promise.all([this.#page(name, p, true), probe]);
  }
  #slot(name, p) {
    const s = globalThis.document.createElement("base-search-slot");
    s.setAttribute("label", this.#T("Search"));
    s.t = this.#t;
    s.input?.setAttribute?.("data-focus", `${name}|filter`);
    s.search = async (text, signal) => { p.text = text; return this.#page(name, p, true, signal, true); };
    s.addEventListener("clear", () => { if (p.text) { p.text = ""; this.#page(name, p, true); } });
    s.addEventListener("leave", () => this.closePanel(name));
    s.addEventListener("keydown", (ev) => {
      if (ev.isComposing || ev.keyCode === 229) return;
      // from the field into the list
      if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.#firstOption(name)?.focus?.(); }
      // Escape on an empty slot closes the picker (its `leave`) and goes no further
      else if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); }
    });
    return s;
  }
  #firstOption(name) { return this.#all().find((x) => x.getAttribute("data-focus")?.startsWith(`${name}|opt|`)) ?? null; }
  async #page(name, p, fresh, signal = null, forSlot = false) {
    const mine = ++p.seq;
    if (fresh) { p.items = []; p.after = null; p.done = false; }
    try {
      const page = await (await this.#api(holderPickerPath(p.type ?? "base:Carrier", { limit: PICK_PAGE, after: fresh ? null : p.after, slot: slotParams(p.text) }), signal ? { signal } : {})).json();
      if (this.#rows.get(name) !== p || mine !== p.seq) return null;
      // named from their objects: the list names a carrier by its type name only
      const list = await namedCandidates(this.#api, page, p.type ?? "base:Carrier", { signal });
      if (this.#rows.get(name) !== p || mine !== p.seq) return null;
      p.items.push(...list);
      p.after = (Array.isArray(page) ? page.at(-1)?.id : null) ?? p.after;
      p.done = !Array.isArray(page) || page.length < PICK_PAGE;
      p.error = null;
      // a further page of hits: the slot's line counts what is loaded now
      if (!forSlot && p.text && p.slot) p.slot.report?.({ n: p.items.length, more: !p.done });
      this.render();
      return forSlot ? { items: list, more: !p.done } : null;
    } catch (e) {
      if (aborted(e)) return null;
      if (forSlot) throw e;
      if (this.#rows.get(name) === p) { p.error = e; this.render(); }
      return null;
    }
  }
  /** "Load more" of the picker. With the focus on the button and the list ending (the button goes),
   *  the focus moves to the first option that came. */
  async morePicker(name) {
    const p = this.#rows.get(name);
    if (p?.panel !== "pick" || p.done || p.busy) return;
    const before = p.items.length, onMore = this.#focused() === `${name}|more`;
    await this.#page(name, p, false);
    if (!onMore || this.#rows.get(name) !== p || this.#find(`${name}|more`)) return;
    const first = p.items.slice(before).map((x) => this.#find(`${name}|opt|${x.id}`)).find(Boolean);
    (first ?? this.#find(`${name}|filter`))?.focus?.();
  }

  /** Close the open panel of a row; the focus goes back to what opened it. */
  closePanel(name) {
    const r = this.#rows.get(name);
    if (r?.busy) return;
    this.#rows.delete(name);
    this.#focus = r?.trigger ?? `${name}|head`;
    this.render();
  }

  /** A holder was chosen in the picker of a row (once: while it is being written, nothing more). */
  choose(name, holder) {
    const p = this.#rows.get(name), seat = this.#seat(name);
    if (p?.panel !== "pick" || p.busy || !seat || !holder?.id) return;
    const label = holder.label || this.#T("(no name)");
    // said after reading again: named as the seats just read name the holder, else as in the picker
    const said = () => {
      const s = this.#seat(name), h = s && this.#view(s).holders.find((x) => x.id === String(holder.id));
      return fill(this.#T("{holder} now holds {seat}."), { holder: h?.name || label, seat: (s ?? seat).title });
    };
    const focus = `${name}|h|${holder.id}`;
    if (p.mode === "replace") {
      const old = p.old?.id ?? seat.holders[0]?.id;
      // replacing the caller: the room may be gone for them afterwards
      const self = p.old?.me === true || (old != null && old === this.#mine());
      return this.#run(name, () => this.#api("/v1/orders", { method: "POST",
        headers: { "Content-Type": "application/json", "Idempotency-Key": this.#key(`replace|${name}|${old}|${holder.id}`) },
        body: JSON.stringify(replaceOrder(this.room, name, old, holder.id)) }), { said, focus, self, input: holder });
    }
    return this.#act(name, p.mode === "operation" ? "add" : "seat", holder.id, { said, focus, input: holder });
  }

  /** "Remove" (a holder) or "Leave seat" (the caller): asks first. */
  ask(name, holderId, kind) {
    const seat = this.#seat(name);
    const v = seat && this.#view(seat).holders.find((x) => x.id === holderId);
    if (!v || this.#busy(name)) return;
    const who = v.name || this.#T("(no name)");
    const texts = confirmTexts(kind, { holder: who, seat: seat.title, self: v.self }, this.#t);
    this.#rows.set(name, { panel: "confirm", kind, holder: holderId, holderName: who, self: v.self, via: kind === "leave" ? "grant" : v.remove, texts, trigger: `${name}|${kind}|${holderId}` });
    // the question itself takes the focus (read out with its text), not the button that takes rights away
    this.#focus = `${name}|question`;
    this.render();
  }
  /** Confirm the open question of a row. */
  confirm(name) {
    const r = this.#rows.get(name), seat = this.#seat(name);
    if (r?.panel !== "confirm" || r.busy || !seat) return;
    const idx = seat.holders.findIndex((x) => x.id === r.holder);
    const after = seat.holders.slice(idx + 1).map((h) => h.id);
    const said = r.kind === "leave" ? fill(this.#T("You left {seat}."), { seat: seat.title }) : fill(this.#T("{holder} removed from {seat}."), { holder: r.holderName, seat: seat.title });
    // afterwards: the next holder with a button, else "Fill seat…", else the row header
    const focus = () => {
      const s = this.#seat(name);
      if (!s) return "head";
      const v = this.#view(s);
      for (const id of after) {
        const h = v.holders.find((x) => x.id === id);
        if (h?.remove) return `${name}|remove|${id}`;
        if (h?.leave) return `${name}|leave|${id}`;
      }
      return v.fill ? `${name}|fill` : `${name}|head`;
    };
    return this.#act(name, r.via === "operation" ? "remove" : "unseat", r.holder, { said, self: r.self, focus, input: { id: r.holder }, change: "remove" });
  }

  /** The Idempotency-Key of a request: the same for a repeat of the same request, new otherwise. */
  #key(what) {
    if (this.#idem?.what !== what) this.#idem = { what, key: uuid() };
    return this.#idem.key;
  }

  #act(name, kind, holder, opts) {
    const operation = opts.operation ?? this.#seat(name)?.operation;
    // built inside the call: a request that cannot be built (an operation without a valid name) is an error of the row
    return this.#run(name, () => {
      const { path, init } = seatRequest(kind, { room: this.room, seat: name, holder, operation, key: this.#key(`${kind}|${name}|${holder}|${operation}`) });
      return this.#api(path, init);
    }, opts);
  }

  async #run(name, call, { said, focus, self = false, input = null, change = "add" }) {
    const row = this.#rows.get(name);
    if (row?.busy) return false;
    if (row) { row.busy = true; this.render(); }
    this.#notice = null;
    try {
      await call();
    } catch (e) {
      const what = seatRefusal(e);
      // what was shown is out of date: read again. Nothing was written, so nobody left: a room
      // without seats now says the refusal, a room no longer readable says so
      if (what.reload && (await this.#load(true)) === "absent") {
        this.#gone(this.#absentWhy === "kind" ? errorText(e) : this.#T("The room is no longer readable for you."));
        return false;
      }
      if (!this.#seat(name)) {
        // the row is gone after reading again: the refusal is said above the table
        this.#rows.delete(name);
        this.#notice = e;
        this.#focus = "head";
        this.render();
        return false;
      }
      this.#rows.set(name, { panel: "error", error: e, retryOp: what.operation, input, change, said, focus, self, trigger: row?.trigger });
      this.#focus = what.operation ? `${name}|retry` : `${name}|close`;
      this.render();
      return false;
    }
    this.#idem = null;
    this.#quiet();
    this.#rows.delete(name);
    this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { room: this.room }, bubbles: true, composed: true }));
    if ((await this.load()) === "absent") {
      // written; the room has no seats any more (its kind gone): what was done, else not readable
      this.#gone(this.#absentWhy === "kind" ? spoken(said) : this.#T(self ? "You left the seat. The room is no longer readable for you." : "The room is no longer readable for you."));
      return true;
    }
    this.#say(spoken(said));
    this.#focus = typeof focus === "function" ? focus() : focus;
    this.render();
    return true;
  }

  /** After an own action the room shows no seats any more (no longer readable, or without a
   *  kind): the block says `message` and goes; the frame moves the focus (`seats-gone`). */
  #gone(message) {
    this.#rows.clear();
    this.#quiet();
    this.hidden = false; this.#body.replaceChildren(); this.#say(message);
    this.dispatchEvent(new CustomEvent("seats-gone", { detail: { message }, bubbles: true, composed: true }));
  }

  /** `seat.operation_only`: run the operation the server named with the same holder. */
  retryWithOperation(name) {
    const r = this.#rows.get(name), seat = this.#seat(name);
    if (r?.panel !== "error" || r.busy || !r.retryOp || !r.input?.id || !seat) return;
    return this.#act(name, r.change === "remove" ? "remove" : "add", r.input.id, { operation: r.retryOp, said: r.said, focus: r.focus, self: r.self, input: r.input, change: r.change });
  }

  async toggleAbove() {
    if (this.#above) { this.#above = null; this.#focus = "above"; this.render(); return; }
    const a = this.#above = { blocks: [], loading: true, error: null };
    this.render();
    try {
      const path = await (await this.#api(`/v1/rooms/${enc(this.room)}/path`)).json();
      if (this.#above !== a) return;
      // made once: the blocks keep their state while this block renders again
      a.blocks = roomsAbove(path, this.room).map((room) => {
        const b = globalThis.document.createElement("base-room-seats");
        b.setAttribute("room", room.id); b.setAttribute("readonly", ""); b.setAttribute("level", "4");
        b.setAttribute("heading", room.displayName || room.name || room.title || room.id);
        b.t = this.#t;
        // a room above without a kind or not readable drops out of the list for good
        b.addEventListener("seats-absent", () => { a.blocks = a.blocks.filter((x) => x !== b); if (this.#above === a) this.render(); });
        b.api = this.#api;
        return b;
      });
    } catch (e) { a.error = e; }
    a.loading = false;
    if (this.#above === a) this.render();
  }

  // ---- rendering --------------------------------------------------------------------------
  /** The elements with `data-focus` of this block (not of the blocks of rooms above inside it). */
  #all() { return [...(this.querySelectorAll?.("[data-focus]") ?? [])].filter((x) => this.#owns(x)); }
  #owns(x) {
    for (let e = x?.parentNode; e; e = e.parentNode) if (e.localName === "base-room-seats") return e === this;
    return false;
  }
  #find(key) { return this.#all().find((x) => x.getAttribute("data-focus") === key) ?? null; }

  /** Render; the focus stays where it was (on the element with the same `data-focus`, with the
   *  caret of a text field), unless an action names where it goes. */
  render() {
    if (!this.#body) return;
    const active = globalThis.document?.activeElement;
    const inside = active && active !== this && this.contains?.(active);
    // in a block of a room above: that block is kept and only appended again
    const keepEl = inside && !this.#owns(active) ? active : null;
    const keep = inside && !keepEl ? active.getAttribute?.("data-focus") : null;
    const caret = keep && typeof active.selectionStart === "number" ? [active.selectionStart, active.selectionEnd] : null;
    this.#draw();
    const key = this.#focus;
    this.#focus = null;
    if (key) return this.#focusKey(key, null);
    if (keepEl) keepEl.focus?.();
    else if (keep) this.#focusKey(keep, caret);
  }
  #focusKey(key, caret) {
    const target = this.#find(key) ?? (key.includes("|") ? this.#find(`${key.split("|")[0]}|head`) : null) ?? this.#find("head");
    target?.focus?.();
    if (caret && target?.setSelectionRange) try { target.setSelectionRange(...caret); } catch { /* not a text field */ }
  }
  /** The line of an error (without a role of its own: rendering anew would say it again); a new
   *  error is said once by the block's alert region. */
  #error$(e) {
    if (!e || typeof e !== "object") return errorLine(e, null, false);
    let line = this.#errors.get(e);
    if (!line) {
      this.#errors.set(e, line = errorLine(e, null, false));
      // emptied first: the same text again is said again
      if (this.#alert) { this.#alert.textContent = ""; this.#alert.textContent = errorText(e); }
    }
    return line;
  }
  #level() { const n = Number(this.getAttribute("level")); return n >= 2 && n <= 6 ? `h${n}` : "h3"; }

  #draw() {
    const T = this.#T, a = this.#answer;
    this.setAttribute("aria-busy", this.#loading ? "true" : "false");
    const headId = `${this.#uid}-head`;
    const head = el(this.#level(), { id: headId, tabindex: "-1", "data-focus": "head" }, this.getAttribute("heading") || T("Seats"));
    const again = () => el("fluent-button", { size: "small", "data-focus": "again", onclick: () => this.load() }, T("Try again"));
    if (!a) {
      this.#body.replaceChildren(...[head, this.#loading ? el("p", { class: "gv-info" }, T("Loading…")) : null,
        this.#error ? this.#error$(this.#error) : null, this.#error ? again() : null].filter(Boolean));
      return;
    }
    const others = this.object ? alsoFor(a.serves, this.object) : a.serves;
    const links = (list) => (list.length === 1 ? el("a", { href: objectHref(list[0].id) }, list[0].title) : el("ul", { class: "rs-serves" }, list.map((s) => el("li", {}, el("a", { href: objectHref(s.id) }, s.title)))));
    const safeLinks = (list) => { try { return links(list); } catch { return list.map((s) => s.title).join(", "); } };
    this.#body.replaceChildren(...[
      head,
      !this.readonly && others.length ? el("p", { class: "rs-serves-line" }, `${T(this.object ? "Also for:" : "Room of:")} `, safeLinks(others)) : null,
      a.retired ? el("p", { class: "rs-retired", role: "note" }, T("This room kind is no longer used.")) : null,
      this.#notice ? this.#error$(this.#notice) : null,
      this.#error ? this.#error$(this.#error) : null,
      this.#error ? again() : null,
      // a narrow screen scrolls the table in its own region (focusable, with a name of its own)
      el("div", { class: "rs-scroll", role: "region", tabindex: "0", "data-focus": "scroll", "aria-label": fill(T("{heading}: table, scrolls sideways"), { heading: this.getAttribute("heading") || T("Seats") }) },
      el("table", { class: "rs-table", "aria-labelledby": headId },
        el("thead", {}, el("tr", {}, [T("Seat"), T("Profiles"), T("Holders"), ...(this.readonly ? [] : [T("Actions")])].map((h) => el("th", { scope: "col" }, h)))),
        el("tbody", {}, a.seats.map((s) => this.#row(s, a))))),
      this.readonly ? null : el("p", { class: "gv-info rs-hint" }, T("Further people may have access through rooms above or direct assignments.")),
      this.readonly ? null : this.#renderAbove(),
    ].filter(Boolean));
  }

  #row(seat, a) {
    const T = this.#T, v = this.#view(seat, a);
    const rid = `${this.#uid}-${seat.name}`.replace(/[^\w-]/g, "_");
    const r = this.#rows.get(seat.name), f = this.#flags.get(seat.name) ?? {};
    const busy = !!r?.busy || this.#loading;
    const tip = v.description ? el("button", { type: "button", class: "rs-tip", "aria-label": fill(T("About {seat}"), { seat: v.title }), "aria-expanded": f.tip ? "true" : "false",
      onclick: () => this.#toggle(seat.name, "tip"),
      onkeydown: (ev) => { if (ev.key === "Escape" && f.tip) { ev.preventDefault?.(); this.#toggle(seat.name, "tip"); } },
      "data-focus": `${seat.name}|tip` }, "i") : null;
    // the description describes the row header from a hidden element (not part of the header's
    // name); opened, the toggletip shows it and the live region says it
    const headCell = el("th", { scope: "row", tabindex: "-1", "data-focus": `${seat.name}|head`, "aria-describedby": v.description ? `${rid}-desc` : null },
      // the last word of the title and the toggletip do not wrap apart on narrow screens (a
      // no-break space alone does not hold a button: lines may break beside it)
      ...(tip ? tipWithTitle(v.title, tip) : [v.title]),
      v.description ? el("span", { id: `${rid}-desc`, hidden: true }, v.description) : null,
      v.description && f.tip ? el("span", { class: "rs-desc", "aria-hidden": "true" }, v.description) : null);
    const profiles = el("td", {}, v.profiles.map((p) => p.title).join(", "),
      v.profiles.some((p) => p.rights.length) ? el("div", {},
        el("button", { type: "button", class: "rs-more", "aria-expanded": f.rights ? "true" : "false", "aria-controls": f.rights ? `${rid}-rights` : null, "data-focus": `${seat.name}|rights`,
          onclick: () => this.#toggle(seat.name, "rights") }, T("Rights")),
        f.rights ? el("ul", { id: `${rid}-rights`, class: "rs-rights" }, v.profiles.flatMap((p) => p.rights.map((x) => el("li", {}, `${p.title}: ${rightText(x, T)}`)))) : null) : null);
    const holders = el("td", {},
      v.holders.length ? el("ul", { class: "rs-holders" }, v.holders.map((h) => el("li", { "data-focus": `${seat.name}|h|${h.id}`, tabindex: "-1" },
        kindMark(h.kind, T), h.name || T("(no name)"),
        h.remove ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|remove|${h.id}`, "aria-label": fill(T("Remove: {holder} from {seat}"), { holder: h.name || T("(no name)"), seat: v.title }), onclick: () => this.ask(seat.name, h.id, "remove") }, T("Remove"))] : null,
        h.leave ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|leave|${h.id}`, "aria-label": fill(T("Leave seat: {seat}"), { seat: v.title }), onclick: () => this.ask(seat.name, h.id, "leave") }, T("Leave seat"))] : null))) : null,
      v.hidden ? el("div", { class: "gv-info rs-hidden" }, v.hidden) : null,
      v.vacant ? el("span", { class: "gv-info rs-vacant" }, T("vacant")) : null,
      v.single ? el("div", { class: "gv-info rs-single" }, T("at most one holder")) : null);
    if (this.readonly) return el("tr", { "data-seat": seat.name }, headCell, profiles, holders);
    const actions = el("td", {},
      v.fill ? el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|fill`, "aria-label": v.fill.aria, onclick: () => this.openPicker(seat.name, v.fill.via === "operation" ? "operation" : "fill", `${seat.name}|fill`) }, v.fill.label) : null,
      v.replace ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|replace`, "aria-label": fill(T("Replace: {seat}"), { seat: v.title }), onclick: () => this.openPicker(seat.name, "replace", `${seat.name}|replace`) }, T("Replace…"))] : null,
      v.operation ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|op`, "aria-label": v.operation.aria, onclick: () => this.openPicker(seat.name, "operation", `${seat.name}|op`) }, v.operation.label)] : null,
      v.filledBy ? el("span", { class: "gv-info" }, v.filledBy) : null,
      this.#panel(seat, v, r));
    return el("tr", { "data-seat": seat.name }, headCell, profiles, holders, actions);
  }

  #toggle(name, key) {
    const f = this.#flags.get(name) ?? {};
    f[key] = !f[key];
    this.#flags.set(name, f);
    this.#focus = `${name}|${key}`;
    if (key === "tip" && f.tip) this.#say(this.#seat(name)?.description ?? "");
    this.render();
  }

  #panel(seat, v, r) {
    const T = this.#T, name = seat.name;
    if (!r?.panel) return null;
    const escape = (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); this.closePanel(name); } };
    if (r.panel === "error") {
      // the operation the server named, under its title when it is the seat's own
      const opTitle = r.retryOp && r.retryOp === seat.operation && seat.operationTitle ? seat.operationTitle : r.retryOp;
      return el("div", { class: "rs-panel", onkeydown: escape },
        this.#error$(r.error),
        r.retryOp ? el("fluent-button", { size: "small", disabled: !!r.busy, "data-focus": `${name}|retry`, "aria-label": fill(T("{title}: {seat}"), { title: opTitle, seat: v.title }), onclick: () => this.retryWithOperation(name) }, opTitle) : null,
        r.retryOp ? " " : null,
        el("fluent-button", { size: "small", appearance: "subtle", disabled: !!r.busy, "data-focus": `${name}|close`, onclick: () => this.closePanel(name) }, T("Close")));
    }
    if (r.panel === "confirm") {
      const qid = `${this.#uid}-${name}-q`.replace(/[^\w-]/g, "_");
      return el("div", { class: "rs-panel", role: "group", tabindex: "-1", "data-focus": `${name}|question`, "aria-labelledby": qid, onkeydown: escape },
        el("strong", { id: qid }, r.texts.title), r.texts.text ? el("div", {}, r.texts.text) : null,
        el("div", { class: "of-bar" },
          el("fluent-button", { size: "small", appearance: "primary", disabled: !!r.busy, "data-focus": `${name}|confirm`, onclick: () => this.confirm(name) }, r.texts.confirm),
          el("fluent-button", { size: "small", disabled: !!r.busy, "data-focus": `${name}|cancel`, onclick: () => this.closePanel(name) }, T("Cancel"))));
    }
    // the holder picker: a list with a search slot (or a filter over what is loaded)
    const items = r.slot ? r.items : r.items.filter((x) => !r.filter || (x.label ?? "").toLowerCase().includes(r.filter.toLowerCase()));
    const keys = (ev, x) => {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.choose(name, x); }
      else if (ev.key === "ArrowDown") { ev.preventDefault?.(); ev.target?.nextElementSibling?.focus?.(); }
      else if (ev.key === "ArrowUp") { ev.preventDefault?.(); ev.target?.previousElementSibling?.focus?.(); }
    };
    // a text being composed (an input method) is filtered once it is done
    const filtered = () => { r.filter = filterIn.value ?? ""; this.render(); };
    const filterIn = el("input", { class: "of-input", "data-focus": `${name}|filter`, "aria-label": T("Filter loaded entries…"), placeholder: T("Filter loaded entries…"), value: r.filter ?? "",
      oninput: (ev) => { if (!ev?.isComposing) filtered(); },
      oncompositionend: () => filtered(),
      onkeydown: (ev) => { if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.#firstOption(name)?.focus?.(); } } });
    // the accessible name says what choosing does: fill, the operation under its title, or replace
    const label = r.mode === "replace" ? fill(T("Replace: {seat}"), { seat: v.title })
      : r.mode === "operation" && seat.operationTitle ? fill(T("{title}: {seat}"), { title: seat.operationTitle, seat: v.title })
        : fill(T("Fill: {seat}"), { seat: v.title });
    // Escape anywhere in the picker closes it (the search slot clears its text first and keeps that key)
    return el("div", { class: "rs-panel of-picker", role: "group", "aria-label": label, "aria-busy": r.busy ? "true" : "false", onkeydown: escape },
      r.slot ?? filterIn,
      r.error ? this.#error$(r.error) : null,
      el("ul", { class: "of-options", role: "listbox", "aria-label": T("Holders"), "aria-disabled": r.busy ? "true" : null }, items.map((x) => el("li", { role: "option", tabindex: "0", "aria-selected": "false", "aria-disabled": r.busy ? "true" : null, "data-focus": `${name}|opt|${x.id}`,
        onclick: () => this.choose(name, x), onkeydown: (ev) => keys(ev, x) }, kindMark(holderKind(x), T), x.label || T("(no name)")))),
      el("div", { class: "of-bar" },
        !r.done ? el("fluent-button", { size: "small", disabled: !!r.busy, "data-focus": `${name}|more`, onclick: () => this.morePicker(name) }, T("Load more")) : null,
        el("fluent-button", { size: "small", disabled: !!r.busy, "data-focus": `${name}|cancel`, onclick: () => this.closePanel(name) }, T("Cancel"))));
  }

  #renderAbove() {
    const T = this.#T, a = this.#above;
    const toggle = el("button", { type: "button", class: "rs-more", "aria-expanded": a ? "true" : "false", "data-focus": "above", onclick: () => this.toggleAbove() }, T("Seats of rooms above"));
    if (!a) return el("div", { class: "rs-above" }, toggle);
    return el("div", { class: "rs-above", "aria-busy": a.loading ? "true" : "false" }, toggle,
      a.loading ? el("p", { class: "gv-info" }, T("Loading…")) : null,
      a.error ? this.#error$(a.error) : null,
      a.error ? el("fluent-button", { size: "small", "data-focus": "above-again", onclick: () => { this.#above = null; this.#focus = "above"; this.toggleAbove(); } }, T("Try again")) : null,
      ...a.blocks);
  }
}

/** The symbol of a holder's kind (hidden from a screen reader) and its kind as text for one. */
function kindMark(kind, T) {
  return [el("span", { class: "rs-icon", "aria-hidden": "true" }, ICON[kind] ?? ICON.carrier),
    KIND_TEXT[kind] ? el("span", { class: "sr-only" }, `${T(KIND_TEXT[kind])}: `) : null, " "];
}

/** A read that says "not there" (404): no section, no error. */
const notThere = (e) => e?.status === 404;

/** The rooms whose seats an object shows: `[{room, object}]`; throws when a read failed otherwise. */
async function roomsOf(api, catalog, id, object) {
  let obj;
  try { obj = await (object ?? api(`/v1/objects/${enc(id)}`).then((r) => r.json())); } catch (e) { if (notThere(e)) return []; throw e; }
  const types = typesOfObject(obj);
  if (types.includes("base:Room")) return [{ room: id, object: null }];
  const kinds = servingKinds(await (typeof catalog === "function" ? catalog() : catalog), types);
  const rooms = [];
  for (const k of kinds) {
    let room = roomOfObject(obj, k.via);
    if (room === null) {
      try { const page = await (await api(`/v1/objects/${enc(id)}/ends/${enc(k.via)}?limit=1&offset=0`)).json(); room = Array.isArray(page) ? page[0]?.id ?? undefined : undefined; }
      catch (e) { if (!notThere(e)) throw e; room = undefined; }
    }
    if (room && !rooms.some((r) => r.room === room)) rooms.push({ room, object: id });
  }
  return rooms;
}

/**
 * The sections "Seats" of an object in the frame: at the object a room of a kind serves (the
 * room named by `serves.via`, one section per room, titled with the kind when more than one is
 * shown) and at a room itself. Only where the server names the feature `seats`; otherwise nothing
 * is asked. `box` receives the sections; `object` is the object's answer (or a promise of it) when
 * the caller read it already; `onGone` is called when the room is no longer readable after an own
 * write (the frame moves the focus); `onLoaded(map)` gets "kind/seat" → title of all sections
 * (derived fields name their seats with it). A read that failed (other than "not there") shows
 * the error with "Try again".
 */
export async function seatSections(box, { api, catalog, id, object = null, t = frameTexts, onGone = null, onLoaded = null } = {}) {
  if (!box || typeof api !== "function" || !id) return [];
  if (!(await hasFeature(api, "seats"))) return [];
  let rooms;
  try { rooms = await roomsOf(api, catalog, id, object); }
  catch (e) {
    const again = el("fluent-button", { size: "small", onclick: async () => {
      // the focus stays with the sections: on the new "Try again" or on the first section
      const had = globalThis.document?.activeElement === again;
      box.replaceChildren();
      const blocks = await seatSections(box, { api, catalog, id, t, onGone, onLoaded }).catch(() => []);
      if (!had) return;
      if (blocks.length) sectionFor(box)?.focusHeading();
      else box.querySelector?.("fluent-button")?.focus?.();
    } }, t("Try again"));
    box.append(el("section", { class: "rs-failed" }, el("h3", {}, t("Seats")), errorLine(e, again)));
    return [];
  }
  const titles = new Map(), blocks = [];
  // several sections shown (rooms that turn out absent do not count): each titled with its room kind
  const retitle = () => {
    const several = blocks.filter((b) => !b.absent).length > 1;
    for (const b of blocks) {
      const a = b.answer, want = several && a ? a.kindTitle || t("Seats") : null;
      if (b.getAttribute("heading") === want) continue;
      if (want) b.setAttribute("heading", want); else b.removeAttribute("heading");
      if (a) b.render();
    }
  };
  for (const r of rooms) {
    const b = globalThis.document.createElement("base-room-seats");
    b.setAttribute("room", r.room);
    if (r.object) b.setAttribute("object", r.object);
    b.t = t;
    b.addEventListener("seats-loaded", (ev) => {
      const a = ev.detail;
      for (const s of a.seats) titles.set(`${a.kind}/${s.name}`, s.title);
      retitle();
      onLoaded?.(titles);
    });
    b.addEventListener("seats-absent", () => retitle());
    b.addEventListener("seats-gone", (ev) => onGone?.(ev.detail));
    box.append(b);
    b.api = api;
    blocks.push(b);
  }
  return blocks;
}

/** The section to go to for a room kind (a derived field's "through seat …"): the shown section of
 *  that kind, else the first one shown. */
export function sectionFor(box, kind = null) {
  const shown = [...(box?.children ?? [])].filter((b) => b?.localName === "base-room-seats" && !b.hidden && !b.absent);
  return (kind ? shown.find((b) => b.answer?.kind === kind) : null) ?? shown[0] ?? null;
}

customElements.define("base-room-seats", BaseRoomSeats);

import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { listSearch, slotParams, aborted, serverFeatures } from "../lib/search-slot.js";
import { objectHref } from "../lib/i3cm-ui.js";
import {
  seatsAnswer, seatView, holderPickerType, holderPickerPath, seatRequest, replaceOrder, confirmTexts,
  seatRefusal, seatsAbsent, servingKinds, typesOfObject, roomOfObject, alsoFor, roomsAbove,
} from "../lib/seats.js";
import "./search-slot.js";

const PICK_PAGE = 50;
const uuid = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
const ICON = { account: "👤", person: "👤", group: "👥", carrier: "•" };
let seq = 0;
const me = new WeakMap();
/** The caller's account id (`GET /v1/me`), read once per `api`; null when it cannot be read. */
function myId(api) {
  let p = me.get(api);
  if (!p) { p = api("/v1/me").then((r) => r.json()).then((m) => m?.id ?? null, () => { me.delete(api); return null; }); me.set(api, p); }
  return p;
}
const errorLine = (e, extra = null) => el("div", { class: "error", role: "alert" }, e?.description || e?.message || String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null, extra);

/**
 * <base-room-seats>: the seats of a room with a room kind (GET /v1/rooms/{id}/seats), one row per
 * declared seat, vacant ones too: title (description as a toggletip), profiles (their rights on
 * request), holders, and the actions the seat offers by `fill`, `single` and `_may` (lib/seats.js).
 * Attributes: `room` (the room's id, required), `object` (the object the room serves, when the
 * block stands at that object: "Also for:" names the others; without it "Room of:" names them),
 * `heading` (the heading; default "Seats"), `readonly` (seats only, no actions, no rooms above).
 * Properties: `api`, `t` (texts; default the frame's), `me` (the caller's account id; read from
 * GET /v1/me when not set). A room without a kind or one the caller cannot read shows nothing
 * (`hidden`, event `seats-absent`). After its own writes it reads the seats again and dispatches
 * `i3cm-changed`; `i3cm-changed` from elsewhere makes it read again. Event `seats-loaded`
 * (detail: the normalized answer) after every read; `seats-gone` when the room is no longer
 * readable after the caller left a seat (detail: { message }).
 */
export class BaseRoomSeats extends HTMLElement {
  #t = frameTexts;
  #api = null;
  #me;
  #answer = null;
  #error = null;
  #loading = false;
  #rows = new Map();     // seat name → its open panel: { panel: "pick"|"confirm"|"error", … }
  #flags = new Map();    // seat name → { tip, rights }: the toggletip and the rights shown
  #above = null;         // null: closed; { rooms, error, loading }
  #assign = null;        // profile name → assign (GET /v1/profiles), read for a picker when needed
  #focus = null;         // data-focus key to focus after the next render
  #gen = 0;
  #uid = `rs${++seq}`;
  #live = null;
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
  /** The state of a row (for tests): its open panel, its error. */
  rowState(name) { return this.#rows.get(name) ?? null; }

  connectedCallback() {
    if (!this.#live) {
      this.#live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
      this.#body = el("div", { class: "rs-body" });
      this.append(this.#body, this.#live);
    }
    globalThis.document?.addEventListener?.("i3cm-changed", this.#onChanged);
    if (this.#api && !this.#answer && !this.#loading) this.load();
  }
  disconnectedCallback() { globalThis.document?.removeEventListener?.("i3cm-changed", this.#onChanged); }

  #T = (s) => this.#t(s);
  #say(text) { if (this.#live) this.#live.textContent = text ?? ""; }

  /** Read the seats; `after` runs once the answer is shown. */
  async load() {
    const room = this.room, api = this.#api;
    if (!room || typeof api !== "function") return;
    const gen = ++this.#gen;
    this.#loading = true; this.render();
    try {
      const [raw, mine] = await Promise.all([
        api(`/v1/rooms/${encodeURIComponent(room)}/seats`).then((r) => r.json()),
        this.#me !== undefined || this.readonly ? this.#me ?? null : myId(api),
      ]);
      if (gen !== this.#gen) return;
      if (this.#me === undefined && !this.readonly) this.#me = mine;
      this.#answer = seatsAnswer(raw); this.#error = null; this.hidden = false;
      this.dispatchEvent(new CustomEvent("seats-loaded", { detail: this.#answer }));
    } catch (e) {
      if (gen !== this.#gen) return;
      if (seatsAbsent(e)) { this.#answer = null; this.#error = null; this.#loading = false; this.hidden = true; this.render(); this.dispatchEvent(new CustomEvent("seats-absent", { detail: { error: e } })); return "absent"; }
      this.#error = e;
    }
    this.#loading = false;
    this.render();
    return this.#error ? "error" : "ok";
  }

  /** Focus the heading of the block (a link "Seats" or "through seat …" leads here). */
  focusHeading() { const h = this.querySelector?.("h3"); h?.focus?.(); h?.scrollIntoView?.({ block: "nearest" }); }

  // ---- actions ----------------------------------------------------------------------------
  #seat(name) { return this.#answer?.seats.find((s) => s.name === name) ?? null; }

  /** Open the holder picker of a row: `mode` "fill" (grant), "operation" or "replace". */
  async openPicker(name, mode) {
    const seat = this.#seat(name);
    if (!seat) return;
    const p = { panel: "pick", mode, items: [], after: null, done: false, text: "", filter: "", slot: null, error: null, seq: 0, type: null };
    this.#rows.set(name, p);
    this.#focus = `${name}|filter`;
    this.render();
    if (!this.#assign && seat.profiles.some((x) => x.assign == null) && !seat.single) {
      this.#assign = await this.#api("/v1/profiles").then((r) => r.json()).then((list) => Object.fromEntries((Array.isArray(list) ? list : list?.profiles ?? []).map((x) => [x.name, x.assign]))).catch(() => ({}));
    }
    p.type = holderPickerType(seat, this.#assign ?? {});
    const probe = listSearch(this.#api).then((ok) => { if (ok && this.#rows.get(name) === p) { p.slot = this.#slot(name, p); this.#focus = `${name}|filter`; this.render(); } });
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
    return s;
  }
  async #page(name, p, fresh, signal = null, forSlot = false) {
    const mine = ++p.seq;
    if (fresh) { p.items = []; p.after = null; p.done = false; p.error = null; }
    try {
      const page = await (await this.#api(holderPickerPath(p.type ?? "base:Carrier", { limit: PICK_PAGE, after: p.after, slot: slotParams(p.text) }), signal ? { signal } : {})).json();
      if (this.#rows.get(name) !== p || mine !== p.seq) return null;
      const list = (Array.isArray(page) ? page : []).filter((x) => !x?.seat);
      p.items.push(...list);
      p.after = (Array.isArray(page) ? page.at(-1)?.id : null) ?? p.after;
      p.done = !Array.isArray(page) || page.length < PICK_PAGE;
      this.render();
      return forSlot ? { items: list, more: !p.done } : null;
    } catch (e) {
      if (aborted(e)) return null;
      if (forSlot) throw e;
      if (this.#rows.get(name) === p) { p.error = e; this.render(); }
      return null;
    }
  }
  morePicker(name) { const p = this.#rows.get(name); if (p?.panel === "pick" && !p.done) this.#page(name, p, false); }

  /** Close the open panel of a row; the focus goes back to what opened it. */
  closePanel(name) {
    const r = this.#rows.get(name);
    this.#rows.delete(name);
    this.#focus = r?.trigger ?? `${name}|head`;
    this.render();
  }

  /** A holder was chosen in the picker of a row. */
  choose(name, holder) {
    const p = this.#rows.get(name), seat = this.#seat(name);
    if (!p || !seat || !holder?.id) return;
    const label = holder.displayName || holder.title || holder.id;
    if (p.mode === "replace") {
      const old = seat.holders[0]?.id;
      return this.#run(name, () => this.#api("/v1/orders", { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": uuid() }, body: JSON.stringify(replaceOrder(this.room, name, old, holder.id)) }),
        { said: fill(this.#T("{holder} now holds {seat}."), { holder: label, seat: seat.title }), focus: `${name}|h|${holder.id}`, input: holder });
    }
    const kind = p.mode === "operation" ? "add" : "seat";
    return this.#act(name, kind, holder.id, { said: fill(this.#T("{holder} now holds {seat}."), { holder: label, seat: seat.title }), focus: `${name}|h|${holder.id}`, input: holder });
  }

  /** "Remove" (a holder) or "Leave seat" (the caller): asks first. */
  ask(name, holderId, kind) {
    const seat = this.#seat(name), h = seat?.holders.find((x) => x.id === holderId);
    if (!seat || !h) return;
    const v = seatView(seat, { me: this.#me }, this.#t).holders.find((x) => x.id === holderId);
    const texts = confirmTexts(kind, { holder: v.name, seat: seat.title, self: v.self }, this.#t);
    this.#rows.set(name, { panel: "confirm", kind, holder: holderId, holderName: v.name, self: v.self, via: kind === "leave" ? "grant" : v.remove, texts, trigger: `${name}|${kind}|${holderId}` });
    this.#focus = `${name}|confirm`;
    this.render();
  }
  /** Confirm the open question of a row. */
  confirm(name) {
    const r = this.#rows.get(name), seat = this.#seat(name);
    if (r?.panel !== "confirm" || !seat) return;
    const idx = seat.holders.findIndex((x) => x.id === r.holder);
    const next = seat.holders[idx + 1] ?? null;
    const said = r.kind === "leave" ? fill(this.#T("You left {seat}."), { seat: seat.title }) : fill(this.#T("{holder} removed from {seat}."), { holder: r.holderName, seat: seat.title });
    return this.#act(name, r.via === "operation" ? "remove" : "unseat", r.holder, { said, self: r.self, focus: next ? `${name}|remove|${next.id}` : `${name}|fill`, input: { id: r.holder }, change: "remove" });
  }

  async #act(name, kind, holder, opts) {
    const seat = this.#seat(name);
    const { path, init } = seatRequest(kind, { room: this.room, seat: name, holder, operation: opts.operation ?? seat?.operation, key: uuid() });
    return this.#run(name, () => this.#api(path, init), opts);
  }

  async #run(name, call, { said, focus, self = false, input = null, change = "add" }) {
    const row = this.#rows.get(name);
    if (row) { row.busy = true; this.render(); }
    try {
      await call();
    } catch (e) {
      const what = seatRefusal(e);
      if (what.reload) await this.load();
      this.#rows.set(name, { panel: "error", error: e, retryOp: what.operation, input, change, said, focus, self, trigger: row?.trigger });
      this.#focus = `${name}|error`;
      this.render();
      return false;
    }
    this.#rows.delete(name);
    this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { room: this.room }, bubbles: true, composed: true }));
    const state = await this.load();
    if (state === "absent" && self) {
      // the caller left the seat and the room with it: the block goes, the frame moves the focus
      const message = this.#T("You left the seat. The room is no longer readable for you.");
      this.hidden = false; this.#body.replaceChildren(); this.#say(message);
      this.dispatchEvent(new CustomEvent("seats-gone", { detail: { message }, bubbles: true }));
      return true;
    }
    this.#say(said);
    this.#focus = focus;
    this.render();
    return true;
  }

  /** `seat.operation_only`: run the operation the server named with the same holder. */
  retryWithOperation(name) {
    const r = this.#rows.get(name), seat = this.#seat(name);
    if (!r?.retryOp || !r.input?.id || !seat) return;
    return this.#act(name, r.change === "remove" ? "remove" : "add", r.input.id, { operation: r.retryOp, said: r.said, focus: r.focus, self: r.self, input: r.input, change: r.change });
  }

  async toggleAbove() {
    if (this.#above) { this.#above = null; this.#focus = "above"; this.render(); return; }
    const a = this.#above = { rooms: [], blocks: [], loading: true, error: null };
    this.render();
    try {
      const path = await (await this.#api(`/v1/rooms/${encodeURIComponent(this.room)}/path`)).json();
      a.rooms = roomsAbove(path, this.room);
      // made once: the blocks keep their state while this block renders again
      a.blocks = a.rooms.map((room) => {
        const b = globalThis.document.createElement("base-room-seats");
        b.setAttribute("room", room.id); b.setAttribute("readonly", ""); b.setAttribute("heading", room.displayName || room.name || room.title || room.id);
        b.t = this.#t;
        // a room above without a kind or not readable drops out of the list (`seats-absent` hides it)
        b.api = this.#api;
        return b;
      });
    } catch (e) { a.error = e; }
    a.loading = false;
    if (this.#above === a) this.render();
  }

  // ---- rendering --------------------------------------------------------------------------
  render() {
    if (!this.#body) return;
    const T = this.#T, a = this.#answer;
    this.setAttribute("aria-busy", this.#loading ? "true" : "false");
    const head = el("h3", { tabindex: "-1", "data-focus": "head" }, this.getAttribute("heading") || T("Seats"));
    if (!a) {
      this.#body.replaceChildren(...[head, this.#loading ? el("p", { class: "gv-info" }, T("Loading…")) : null,
        this.#error ? errorLine(this.#error, el("fluent-button", { size: "small", onclick: () => this.load() }, T("Try again"))) : null].filter(Boolean));
      return this.#refocus();
    }
    const others = this.object ? alsoFor(a.serves, this.object) : a.serves;
    const links = (list) => (list.length === 1 ? el("a", { href: objectHref(list[0].id) }, list[0].title) : el("ul", { class: "rs-serves" }, list.map((s) => el("li", {}, el("a", { href: objectHref(s.id) }, s.title)))));
    const safeLinks = (list) => { try { return links(list); } catch { return list.map((s) => s.title).join(", "); } };
    this.#body.replaceChildren(...[
      head,
      !this.readonly && others.length ? el("p", { class: "rs-serves-line" }, `${T(this.object ? "Also for:" : "Room of:")} `, safeLinks(others)) : null,
      a.retired ? el("p", { class: "rs-retired", role: "note" }, T("This room kind is no longer used.")) : null,
      this.#error ? errorLine(this.#error, el("fluent-button", { size: "small", onclick: () => this.load() }, T("Try again"))) : null,
      el("table", { class: "rs-table" },
        el("thead", {}, el("tr", {}, [T("Seat"), T("Profiles"), T("Holders"), ...(this.readonly || a.retired ? [] : [T("Actions")])].map((h) => el("th", { scope: "col" }, h)))),
        el("tbody", {}, a.seats.map((s) => this.#row(s, a)))),
      this.readonly ? null : el("p", { class: "gv-info rs-hint" }, T("Further people may have access through rooms above or direct assignments.")),
      this.readonly ? null : this.#renderAbove(),
    ].filter(Boolean));
    this.#refocus();
  }

  #refocus() {
    const key = this.#focus;
    this.#focus = null;
    if (!key) return;
    const target = [...(this.querySelectorAll?.("[data-focus]") ?? [])].find((x) => x.getAttribute("data-focus") === key)
      ?? (key.includes("|") ? [...(this.querySelectorAll?.("[data-focus]") ?? [])].find((x) => x.getAttribute("data-focus") === `${key.split("|")[0]}|head`) : null);
    target?.focus?.();
  }

  #row(seat, a) {
    const T = this.#T, v = seatView(seat, { me: this.#me, retired: a.retired, readonly: this.readonly, module: a.module }, this.#t);
    const rid = `${this.#uid}-${seat.name}`.replace(/[^\w-]/g, "_");
    const r = this.#rows.get(seat.name), f = this.#flags.get(seat.name) ?? {};
    const busy = !!r?.busy || this.#loading;
    const tip = v.description ? el("button", { type: "button", class: "rs-tip", "aria-label": fill(T("About {seat}"), { seat: v.title }), "aria-expanded": f.tip ? "true" : "false",
      onclick: () => this.#toggle(seat.name, "tip"),
      onkeydown: (ev) => { if (ev.key === "Escape" && f.tip) { ev.preventDefault?.(); this.#toggle(seat.name, "tip"); } },
      "data-focus": `${seat.name}|tip` }, "ⓘ") : null;
    const headCell = el("th", { scope: "row", tabindex: "-1", "data-focus": `${seat.name}|head`, "aria-describedby": v.description ? `${rid}-desc` : null },
      v.title, tip ? " " : null, tip,
      v.description ? el("span", { id: `${rid}-desc`, class: f.tip ? "rs-desc" : "sr-only", role: f.tip ? "status" : null }, v.description) : null);
    const profiles = el("td", {}, v.profiles.map((p) => p.title).join(", "),
      v.profiles.some((p) => p.rights.length) ? el("div", {},
        el("button", { type: "button", class: "rs-more", "aria-expanded": f.rights ? "true" : "false", "aria-controls": `${rid}-rights`, "data-focus": `${seat.name}|rights`,
          onclick: () => this.#toggle(seat.name, "rights") }, T("Rights")),
        f.rights ? el("ul", { id: `${rid}-rights`, class: "rs-rights" }, v.profiles.flatMap((p) => p.rights.map((x) => el("li", {}, `${p.title}: ${rightText(x, T)}`)))) : null) : null);
    const holders = el("td", {},
      v.holders.length ? el("ul", { class: "rs-holders" }, v.holders.map((h) => el("li", { "data-focus": `${seat.name}|h|${h.id}`, tabindex: "-1" },
        el("span", { class: "rs-icon", "aria-hidden": "true" }, ICON[h.kind] ?? ICON.carrier), " ", h.name,
        h.remove ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|remove|${h.id}`, "aria-label": fill(T("Remove: {holder} from {seat}"), { holder: h.name, seat: v.title }), onclick: () => this.ask(seat.name, h.id, "remove") }, T("Remove"))] : null,
        h.leave ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|leave|${h.id}`, "aria-label": fill(T("Leave seat: {seat}"), { seat: v.title }), onclick: () => this.ask(seat.name, h.id, "leave") }, T("Leave seat"))] : null))) : null,
      v.hidden ? el("div", { class: "gv-info rs-hidden" }, v.hidden) : null,
      v.vacant ? el("span", { class: "gv-info rs-vacant" }, T("vacant")) : null,
      v.single ? el("div", { class: "gv-info rs-single" }, T("at most one holder")) : null);
    if (this.readonly || a.retired) return el("tr", { "data-seat": seat.name }, headCell, profiles, holders);
    const actions = el("td", {},
      v.fill ? el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|fill`, "aria-label": v.fill.aria, onclick: () => this.#open(seat.name, v.fill.via === "operation" ? "operation" : "fill", `${seat.name}|fill`) }, v.fill.label) : null,
      v.replace ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|replace`, "aria-label": fill(T("Replace: {seat}"), { seat: v.title }), onclick: () => this.#open(seat.name, "replace", `${seat.name}|replace`) }, T("Replace…"))] : null,
      v.operation ? [" ", el("fluent-button", { size: "small", disabled: busy, "data-focus": `${seat.name}|op`, "aria-label": v.operation.aria, onclick: () => this.#open(seat.name, "operation", `${seat.name}|op`) }, v.operation.label)] : null,
      v.filledBy ? el("span", { class: "gv-info" }, v.filledBy) : null,
      this.#panel(seat, v, r));
    return el("tr", { "data-seat": seat.name }, headCell, profiles, holders, actions);
  }

  #toggle(name, key) {
    const f = this.#flags.get(name) ?? {};
    f[key] = !f[key];
    this.#flags.set(name, f);
    this.#focus = `${name}|${key}`;
    this.render();
  }

  #open(name, mode, trigger) {
    this.openPicker(name, mode);
    const r = this.#rows.get(name);
    if (r) r.trigger = trigger;
  }

  #panel(seat, v, r) {
    const T = this.#T, name = seat.name;
    if (!r?.panel) return null;
    if (r.panel === "error") {
      return el("div", { class: "rs-panel", tabindex: "-1", "data-focus": `${name}|error` },
        errorLine(r.error, r.retryOp ? el("fluent-button", { size: "small", onclick: () => this.retryWithOperation(name) }, r.retryOp) : null),
        el("fluent-button", { size: "small", appearance: "subtle", onclick: () => this.closePanel(name) }, T("Close")));
    }
    if (r.panel === "confirm") {
      return el("div", { class: "rs-panel", role: "group", "aria-label": r.texts.title, onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); this.closePanel(name); } } },
        el("strong", {}, r.texts.title), r.texts.text ? el("div", {}, r.texts.text) : null,
        el("div", { class: "of-bar" },
          el("fluent-button", { size: "small", appearance: "primary", disabled: !!r.busy, "data-focus": `${name}|confirm`, onclick: () => this.confirm(name) }, r.texts.confirm),
          el("fluent-button", { size: "small", onclick: () => this.closePanel(name) }, T("Cancel"))));
    }
    // the holder picker: a list with a search slot (or a filter over what is loaded)
    const items = r.slot ? r.items : r.items.filter((x) => !r.filter || (x.displayName ?? "").toLowerCase().includes(r.filter.toLowerCase()));
    const keys = (ev, x) => {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.choose(name, x); }
      else if (ev.key === "ArrowDown") { ev.preventDefault?.(); ev.target.nextElementSibling?.focus?.(); }
      else if (ev.key === "ArrowUp") { ev.preventDefault?.(); ev.target.previousElementSibling?.focus?.(); }
      else if (ev.key === "Escape") { ev.preventDefault?.(); this.closePanel(name); }
    };
    const filterIn = el("input", { class: "of-input", "data-focus": `${name}|filter`, "aria-label": T("Filter loaded entries…"), placeholder: T("Filter loaded entries…"), value: r.filter ?? "",
      oninput: (ev) => { r.filter = ev.target.value; this.#focus = `${name}|filter`; this.render(); },
      onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); this.closePanel(name); } } });
    return el("div", { class: "rs-panel of-picker", role: "group", "aria-label": r.mode === "replace" ? fill(T("Replace: {seat}"), { seat: v.title }) : fill(T("Fill: {seat}"), { seat: v.title }) },
      r.slot ?? filterIn,
      r.error ? errorLine(r.error) : null,
      el("ul", { class: "of-options", role: "listbox", "aria-label": T("Holders") }, items.map((x) => el("li", { role: "option", tabindex: "0", "aria-selected": "false", "data-focus": `${name}|opt|${x.id}`,
        onclick: () => this.choose(name, x), onkeydown: (ev) => keys(ev, x) }, x.displayName || x.title || x.id))),
      el("div", { class: "of-bar" },
        !r.done ? el("fluent-button", { size: "small", onclick: () => this.morePicker(name) }, T("Load more")) : null,
        el("fluent-button", { size: "small", onclick: () => this.closePanel(name) }, T("Cancel"))));
  }

  #renderAbove() {
    const T = this.#T, a = this.#above;
    const toggle = el("button", { type: "button", class: "rs-more", "aria-expanded": a ? "true" : "false", "data-focus": "above", onclick: () => this.toggleAbove() }, T("Seats of rooms above"));
    if (!a) return el("div", { class: "rs-above" }, toggle);
    return el("div", { class: "rs-above", "aria-busy": a.loading ? "true" : "false" }, toggle,
      a.loading ? el("p", { class: "gv-info" }, T("Loading…")) : null,
      a.error ? errorLine(a.error) : null,
      ...a.blocks);
  }
}

/** One right of a profile as text: its kinds and its types ("read, write — tasks:Task"). */
function rightText(x, T) {
  if (typeof x === "string") return x;
  const kinds = [].concat(x?.kinds ?? x?.rights ?? x?.right ?? x?.kind ?? []).join(", ");
  const types = [].concat(x?.types ?? x?.type ?? []).join(", ");
  return `${kinds || "?"} — ${types || T("all types")}`;
}

/**
 * The sections "Seats" of an object in the frame: at the object a room of a kind serves (the
 * room named by `serves.via`, one section per room, titled with the kind when there are several)
 * and at a room itself. Only where the server names the feature `seats`; otherwise nothing is
 * asked. `box` receives the sections; `onGone` is called when the caller left a seat and the room
 * with it (the frame moves the focus); `onLoaded(map)` gets "kind/seat" → title of all sections
 * (derived fields name their seats with it).
 */
export async function seatSections(box, { api, catalog, id, t = frameTexts, onGone = null, onLoaded = null } = {}) {
  if (!box || typeof api !== "function" || !id) return [];
  if (!(await serverFeatures(api)).includes("seats")) return [];
  let obj;
  try { obj = await (await api(`/v1/objects/${encodeURIComponent(id)}`)).json(); } catch { return []; }
  const types = typesOfObject(obj);
  const rooms = [];
  if (types.includes("base:Room")) rooms.push({ room: id, object: null });
  else {
    let cat = null;
    try { cat = await (typeof catalog === "function" ? catalog() : catalog); } catch { cat = null; }
    for (const k of servingKinds(cat, types)) {
      let room = roomOfObject(obj, k.via);
      if (room === null) {
        try { const page = await (await api(`/v1/objects/${encodeURIComponent(id)}/ends/${encodeURIComponent(k.via)}?limit=1&offset=0`)).json(); room = Array.isArray(page) ? page[0]?.id ?? undefined : undefined; } catch { room = undefined; }
      }
      if (room && !rooms.some((r) => r.room === room)) rooms.push({ room, object: id });
    }
  }
  const titles = new Map(), blocks = [];
  const report = () => onLoaded?.(titles);
  for (const r of rooms) {
    const b = globalThis.document.createElement("base-room-seats");
    b.setAttribute("room", r.room);
    if (r.object) b.setAttribute("object", r.object);
    b.t = t;
    b.addEventListener("seats-loaded", (ev) => {
      const a = ev.detail;
      // several sections: each titled with its room kind
      if (rooms.length > 1) b.setAttribute("heading", a.kindTitle || t("Seats"));
      for (const s of a.seats) titles.set(`${a.kind}/${s.name}`, s.title);
      report();
    });
    b.addEventListener("seats-gone", (ev) => onGone?.(ev.detail));
    box.append(b);
    b.api = api;
    blocks.push(b);
  }
  return blocks;
}

customElements.define("base-room-seats", BaseRoomSeats);

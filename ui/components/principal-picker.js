import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { describeFailure } from "../lib/failure.js";
import { listSearch, aborted, queryable, matchesLoaded, SLOT_MIN, SLOT_DELAY } from "../lib/search-slot.js";
import { principalTypes, namedCandidates, candidatesPath, principalName, mergeHits } from "../lib/principal-search.js";

const PAGE = 50;
const ICON = { person: "👤", group: "👥", drone: "⚙", object: "•" };
// what an entry is, said to a screen reader (the symbol is hidden from it)
const KIND_TEXT = { person: "Person", group: "Group", drone: "Drone", object: "Object" };
let seq = 0;
const enc = encodeURIComponent;
// the module loads outside a browser too (it is exported through @i3cm/ui)
const Base = globalThis.HTMLElement ?? class {};

/**
 * <base-principal-picker>: choose people, groups and drones (or objects of one type) by name. A
 * labelled text field searches as one types (`GET /v1/types/{t}/objects?q=…&seats=false`, one
 * request per type; a server whose lists do not take `q` is read without it and its first page
 * filtered in the browser); the hits are a listbox, each shown by its name (principalName, with the objects of the page read
 * in one batch), never by an id.
 * Each choice is a chip with a button that removes it (also Delete or Backspace on the chip).
 * Enter in the field never sends a surrounding form: with the list open it chooses the first hit
 * (the active option), else it does nothing. Typed on, the hits shown are stale until the next
 * answer: dimmed (`aria-busy` on the list), no active option, Enter chooses nothing. The list
 * closes when the focus leaves the picker or on Escape, and a search waiting or on its way is dropped. Drawing
 * again keeps the chips and options of entries that stay, so a focused one keeps the focus.
 * Attributes: `multiple`, `include` ("person group drone", default person and group), `ref-type`
 * (objects of this type instead of principals), `field-id` (the id of the text field, for a
 * `<label for>`), `label` (the field's accessible name when no label points at it).
 * Properties: `api`, `t` (the frame's texts), `value` (ids: an array with `multiple`, else one id
 * or null; set ids or `{id, label}`), `chosen` (the entries chosen, `{id, label, kind}`; label null
 * for an entry without a readable name), `include`, `describedBy`, `invalid`, `disabled`. Events
 * (bubbling): `change` (detail: { value }) after each choice or removal (the text field's own
 * `change` does not leave the picker); `resolved` (detail: { chosen }) when the names of entries
 * set by id were read. Connected without `api` and not inside a <base-operation-form>, it fires
 * `i3cm-principal-picker` (bubbling, composed): the frame answers by setting `api` and `t`.
 * Without `api` a search says so in the picker, until `api` is set. Disabled, a search opens no
 * list. Ids without a readable name are remembered by id until `api` changes.
 */
export class BasePrincipalPicker extends Base {
  #api = null;
  #t = frameTexts;
  #include = null;
  #chosen = [];              // [{id, label, kind}]: label null while its name is being read or has none
  #reading = new Set();      // the ids whose name is being read
  #noName = new Map();       // id → the text shown for it without a name ("(no name)", "(not readable)"):
                             // kept while the api stays, so setting the same ids again reads nothing
  #hits = [];
  #hitsFor = "";             // the text the hits answer: typed on, they are stale until the next answer
  #text = "";
  #open = false;
  #busy = false;
  #error = null;
  #errorShown;               // the error the alert shows (rebuilt only when it changed)
  #seq = 0;
  #timer = null;
  #uid = `pp${++seq}`;
  #nodes = 0;
  #input = null; #chips = null; #list = null; #status = null; #alert = null;
  #chipNodes = new Map();    // id → { li, kind, name, button }: kept while the entry stays chosen
  #optNodes = new Map();     // id → li: kept while the hit stays in the list
  #rendering = false;
  #described = null;
  #invalid = false;
  #disabled = false;

  get api() { return this.#api; }
  set api(fn) {
    const next = typeof fn === "function" ? fn : null;
    if (next === this.#api) return;
    // another server or other rights: what had no name is read again
    this.#api = next; this.#noName.clear();
    // connected now: the message that the search is not connected goes
    if (next && this.#error?.error_id === "picker.no_api") this.#error = null;
    this.#resolve();
    this.render();
  }
  get t() { return this.#t; }
  set t(fn) { const next = typeof fn === "function" ? fn : frameTexts; if (next === this.#t) return; this.#t = next; this.#errorShown = undefined; this.render(); }
  get multiple() { return this.hasAttribute?.("multiple") ?? false; }
  set multiple(v) { if (v) this.setAttribute("multiple", ""); else this.removeAttribute("multiple"); }
  /** The kinds listed ("person", "group", "drone"); the attribute `include` when not set. */
  get include() { return this.#include ?? (this.getAttribute?.("include") ?? "").split(/[\s,]+/).filter(Boolean); }
  set include(v) { this.#include = Array.isArray(v) ? v : null; }
  get refType() { return this.getAttribute?.("ref-type") || null; }
  get describedBy() { return this.#described; }
  set describedBy(v) { const next = v || null; if (next === this.#described) return; this.#described = next; this.render(); }
  get invalid() { return this.#invalid; }
  set invalid(v) { if (!!v === this.#invalid) return; this.#invalid = !!v; this.render(); }
  get disabled() { return this.#disabled; }
  set disabled(v) {
    if (!!v === this.#disabled) return;
    this.#disabled = !!v;
    // disabled: the list closes, a search waiting or on its way is dropped
    if (this.#disabled) this.#collapse(); else this.render();
  }
  /** The types searched: `[{kind, type}]`. */
  get types() { return this.refType ? [{ kind: "object", type: this.refType }] : principalTypes(this.include); }
  /** The chosen entries: `[{id, label, kind}]`. */
  get chosen() { return this.#chosen.map((x) => ({ id: x.id, label: x.label, kind: x.kind })); }
  /** The ids chosen: a list with `multiple`, else one id or null. */
  get value() { const ids = this.#chosen.map((x) => x.id); return this.multiple ? ids : ids[0] ?? null; }
  set value(v) {
    const list = [].concat(v ?? []).map((x) => (typeof x === "string" ? { id: x } : x)).filter((x) => x && typeof x.id === "string" && x.id);
    const seen = new Set();
    this.#chosen = list.filter((x) => !seen.has(x.id) && seen.add(x.id)).slice(0, this.multiple ? undefined : 1)
      .map((x) => ({ id: x.id, label: typeof x.label === "string" && x.label ? x.label : null, kind: x.kind ?? null }));
    for (const x of this.#chosen) if (x.label) this.#noName.delete(x.id);
    this.#resolve();
    this.render();
  }
  /** The text field (for the focus after an error). */
  get input() { this.#build(); return this.#input; }

  connectedCallback() {
    this.#build(); this.render();
    // on its own (a form passes its api on to its pickers): the frame sets api and texts
    if (!this.#api && !this.closest?.("base-operation-form")) this.dispatchEvent(new CustomEvent("i3cm-principal-picker", { bubbles: true, composed: true }));
  }
  focus() { this.#build(); this.#input.focus?.(); }

  #T = (s) => this.#t(s);
  #build() {
    if (this.#input) return;
    const listId = `${this.#uid}-list`;
    this.#input = el("input", { class: "of-input", type: "text", role: "combobox", autocomplete: "off", "aria-autocomplete": "list", "aria-expanded": "false", "aria-controls": listId,
      oninput: (ev) => { if (!ev?.isComposing) this.#typed(); },
      oncompositionend: () => this.#typed(),
      // the field's own change is not the picker's: only the picker's change (with detail) leaves it
      onchange: (ev) => { ev.stopPropagation?.(); },
      onkeydown: (ev) => {
        if (ev.isComposing || ev.keyCode === 229) return;
        if (ev.key === "ArrowDown") { ev.preventDefault?.(); if (this.#active()) this.#option(0)?.focus?.(); }
        // Escape closes the list, and drops a search waiting or on its way (also before the first
        // answer opened the list); with nothing open or pending it goes on to what is around
        else if (ev.key === "Escape" && (this.#open || this.#pending())) { ev.preventDefault?.(); ev.stopPropagation?.(); this.close(); }
        // Enter never sends the form around the picker: it chooses the active hit, if the list shows
        // one that answers the text as it is now
        else if (ev.key === "Enter") { ev.preventDefault?.(); if (this.#active()) this.choose(this.#hits[0]); }
      } });
    this.#chips = el("ul", { class: "of-chosen pp-chosen" });
    this.#list = el("ul", { class: "of-options", id: listId, role: "listbox" });
    this.#status = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
    this.#alert = el("div", { role: "alert" });
    this.replaceChildren?.(this.#chips, this.#input, this.#list, this.#status, this.#alert);
    // the focus left the whole picker (not to a hit or a chip): the list closes, and a search still
    // waiting or on its way is dropped. Not while the picker draws itself: an element it moves may
    // lose the focus for a moment, and it puts the focus back
    this.addEventListener?.("focusout", (ev) => {
      if (this.#rendering) return;
      const to = ev?.relatedTarget ?? null;
      if (!(to && this.contains?.(to))) this.#collapse();
    });
  }
  /** Whether the list is shown: open and with hits. */
  #shows() { return this.#open && this.#hits.length > 0; }
  /** Whether the hits answer the text as it is now (typed on, they wait for the next answer). */
  #stale() { return this.#hitsFor !== this.#text; }
  /** Whether the list offers its first hit as the active option (Enter chooses it). */
  #active() { return this.#shows() && !this.#stale(); }
  /** Whether a search waits for the pause after typing or is on its way. */
  #pending() { return this.#busy || this.#timer != null; }
  /** Close the list; a search waiting or on its way is not shown any more. */
  #collapse() { ++this.#seq; clearTimeout(this.#timer); this.#timer = null; this.#busy = false; this.#open = false; this.#hits = []; this.render(); }
  #typed() {
    this.#text = this.#input.value ?? "";
    // the search on its way answers the old text: dropped; the hits shown stay until the next answer
    ++this.#seq; this.#busy = false;
    clearTimeout(this.#timer); this.#timer = null;
    // too short to search: the list closes now, and nothing waits (Escape goes on to what is around)
    if (!queryable(this.#text, SLOT_MIN)) { this.search(this.#text); return; }
    this.render();
    this.#timer = setTimeout(() => { this.#timer = null; this.search(this.#text); }, SLOT_DELAY);
  }

  /** Search for `text` now (typing does it after a short pause). Resolves to the hits, or null when
   *  a newer search overtook this one or the list was closed meanwhile. */
  async search(text = this.#text) {
    clearTimeout(this.#timer); this.#timer = null;
    const q = this.#text = String(text ?? "");
    if (this.#input && this.#input.value !== q) this.#input.value = q;
    const mine = ++this.#seq;
    const api = this.#api;
    // disabled (a form sending or asking): no list
    if (this.#disabled) { this.#hits = []; this.#hitsFor = q; this.#open = false; this.#busy = false; this.render(); return []; }
    if (!queryable(q, SLOT_MIN) || !api) {
      this.#hits = []; this.#hitsFor = q; this.#open = false; this.#busy = false;
      // a picker without api cannot search: it says so instead of showing nothing
      this.#error = queryable(q, SLOT_MIN) ? formError("picker.no_api", this.#T("This search is not connected to the server.")) : null;
      this.render();
      return [];
    }
    this.#busy = true; this.render();
    let hits;
    try {
      const slot = await listSearch(api);
      const lists = await Promise.all(this.types.map(async ({ kind, type }) => {
        const page = await (await api(candidatesPath(type, q, { limit: PAGE, search: slot }))).json();
        // overtaken or closed meanwhile: its objects are not read
        if (mine !== this.#seq) return [];
        // named from their objects: a list names an entry only by the listed type's own attributes
        const items = (await namedCandidates(api, page, type)).map((x) => ({ id: String(x.id), label: x.label, kind }));
        return slot ? items : items.filter((x) => matchesLoaded({ displayName: x.label }, q));
      }));
      if (mine !== this.#seq) return null;
      hits = this.#hits = mergeHits(lists);
      this.#error = null;
      this.#open = !this.#disabled;
    } catch (e) {
      if (mine !== this.#seq || aborted(e)) return null;
      hits = this.#hits = []; this.#error = e; this.#open = false;
    }
    this.#hitsFor = q;
    this.#busy = false;
    this.render();
    this.#say(this.#error ? "" : hits.length ? fill(this.#T(hits.length === 1 ? "1 hit" : "{n} hits"), { n: hits.length }) : fill(this.#T("No hits for “{q}”"), { q: q.trim() }));
    return hits.map((x) => ({ ...x }));
  }

  /** Close the list of hits; the focus goes back to the field. */
  close() {
    this.#collapse();
    this.#input?.focus?.();
  }

  /** Choose a hit (or any `{id, label, kind}`): added with `multiple`, else in place of the one chosen. */
  choose(x) {
    if (!x?.id || this.#disabled) return;
    const entry = { id: String(x.id), label: x.label || null, kind: x.kind ?? null };
    // a hit without a name is shown as such, not read again
    if (entry.label) this.#noName.delete(entry.id); else this.#noName.set(entry.id, "(no name)");
    if (this.multiple) { if (!this.#chosen.some((c) => c.id === entry.id)) this.#chosen = [...this.#chosen, entry]; }
    else this.#chosen = [entry];
    this.#text = ""; this.#hitsFor = ""; if (this.#input) this.#input.value = "";
    this.#collapse();
    this.#say(fill(this.#T("{name} chosen."), { name: this.#name(entry) }));
    this.#input?.focus?.();
    this.#changed();
  }

  /** Remove a chosen entry; the focus goes to the next chip's button, else the field. */
  remove(id) {
    const i = this.#chosen.findIndex((c) => c.id === id);
    if (i < 0 || this.#disabled) return;
    const gone = this.#chosen[i];
    const next = this.#chosen[i + 1] ?? this.#chosen[i - 1];
    // the focus first on the chip that takes the place of the one removed: drawing does not move it
    (next ? this.#chipButton(next.id) : this.#input)?.focus?.();
    this.#chosen = this.#chosen.filter((c) => c.id !== id);
    this.render();
    this.#say(fill(this.#T("{name} removed."), { name: this.#name(gone) }));
    this.#changed();
  }

  /** Empty the choice and the field (no event). */
  clear() { this.#chosen = []; this.#text = ""; this.#hitsFor = ""; if (this.#input) this.#input.value = ""; this.#error = null; this.#collapse(); }

  #changed() { this.dispatchEvent(new CustomEvent("change", { detail: { value: this.value }, bubbles: true })); }
  #say(text) { if (this.#status) this.#status.textContent = text ?? ""; }
  #name(x) { return x.label ?? this.#T(this.#noName.get(x.id) ?? "(no name)"); }
  #option(i) { return [...(this.#list?.children ?? [])].filter((c) => typeof c === "object")[i] ?? null; }
  #chipButton(id) { return this.#chipNodes.get(id)?.button ?? null; }

  /** The names of entries set by id only: read from `GET /v1/objects/{id}` and named in the order
   *  of displayNameOf (principalName; never shown as the id).
   *  When names were read, the event `resolved` says so with the entries ({chosen}). */
  async #resolve() {
    const api = this.#api;
    if (!api) return;
    // by id: the entries may be set anew (the same ids) while their names are read
    const open = this.#chosen.filter((x) => x.label == null && !this.#reading.has(x.id) && !this.#noName.has(x.id)).map((x) => x.id);
    if (!open.length) return;
    for (const id of open) this.#reading.add(id);
    const names = new Map();
    await Promise.all(open.map(async (id) => {
      try { const name = principalName(await (await api(`/v1/objects/${enc(id)}`)).json(), this.refType ?? this.types.map((x) => x.type)) || null; if (name) names.set(id, name); else this.#noName.set(id, "(no name)"); }
      catch { this.#noName.set(id, "(not readable)"); }
      this.#reading.delete(id);
    }));
    // the api changed meanwhile: read with the new one
    if (api !== this.#api) { for (const id of open) this.#noName.delete(id); this.#resolve(); return; }
    const now = this.#chosen.filter((x) => open.includes(x.id));
    if (!now.length) return;
    for (const x of now) if (x.label == null && names.has(x.id)) x.label = names.get(x.id);
    this.render();
    this.dispatchEvent(new CustomEvent("resolved", { detail: { chosen: this.chosen }, bubbles: true }));
  }

  render() {
    if (!this.#input || this.#rendering) return;
    const doc = globalThis.document, had = doc?.activeElement ?? null;
    const held = had && had !== this.#input && this.contains?.(had) ? had : null;
    const heldId = held?.getAttribute?.("data-id") ?? null, heldChip = !!held && held.localName === "button";
    this.#rendering = true;
    try { this.#draw(); }
    finally { this.#rendering = false; }
    // a hit or a chip's button that had the focus keeps it; gone, the focus goes to the same entry
    // drawn anew, else back into the text field
    if (held && doc.activeElement !== held) {
      const same = held.isConnected !== false && this.contains?.(held) && !held.hasAttribute?.("disabled") ? held : null;
      const like = same ?? (heldChip ? this.#chipNodes.get(heldId)?.button : this.#shows() ? this.#optNodes.get(heldId) : null) ?? null;
      (like && !like.hasAttribute?.("disabled") ? like : this.#input).focus?.();
    }
  }

  #draw() {
    const T = this.#T, listId = `${this.#uid}-list`;
    const fid = this.getAttribute?.("field-id");
    if (fid) this.#input.setAttribute("id", fid);
    const label = this.getAttribute?.("label");
    if (label && !fid) this.#input.setAttribute("aria-label", label);
    // expanded while the list shows hits; the first is the active option (Enter chooses it) only
    // while the hits answer the text as typed
    const shows = this.#shows(), stale = this.#stale();
    this.#input.setAttribute("aria-expanded", shows ? "true" : "false");
    this.#input.setAttribute("placeholder", T(this.refType ? "Search…" : "Search people and groups…"));
    if (this.#described) this.#input.setAttribute("aria-describedby", this.#described); else this.#input.removeAttribute("aria-describedby");
    if (this.#invalid) this.#input.setAttribute("aria-invalid", "true"); else this.#input.removeAttribute("aria-invalid");
    if (this.#disabled) this.#input.setAttribute("disabled", ""); else this.#input.removeAttribute("disabled");
    this.#input.setAttribute("aria-busy", this.#busy ? "true" : "false");
    // the chips: each chosen entry by name, with a button that removes it; an entry that stays
    // chosen keeps its chip (and its button the focus)
    this.#chips.setAttribute("aria-label", T("Chosen"));
    this.#chips.hidden = !this.#chosen.length;
    const ids = new Set(this.#chosen.map((x) => x.id));
    for (const id of [...this.#chipNodes.keys()]) if (!ids.has(id)) this.#chipNodes.delete(id);
    reconcile(this.#chips, this.#chosen.map((x) => {
      const c = this.#chipNodes.get(x.id) ?? this.#chip(x.id);
      c.kind.replaceChildren(...kindMark(x.kind, T));
      c.name.replaceChildren(x.label ?? (this.#noName.has(x.id) ? T(this.#noName.get(x.id)) : "…"));
      c.button.setAttribute("aria-label", fill(T("Remove {name}"), { name: this.#name(x) }));
      if (this.#disabled) c.button.setAttribute("disabled", ""); else c.button.removeAttribute("disabled");
      return c.li;
    }));
    // the hits: a listbox, the arrow keys move, Enter or Space chooses, Escape goes back to the field;
    // a hit that stays in the list keeps its option (and the focus)
    const chosen = new Set(this.#chosen.map((x) => x.id));
    this.#list.setAttribute("id", listId);
    this.#list.setAttribute("aria-label", label || T("Hits"));
    if (this.multiple) this.#list.setAttribute("aria-multiselectable", "true"); else this.#list.removeAttribute("aria-multiselectable");
    // typed on: the hits are shown dimmed until the next answer, and none is active
    if (shows && stale) this.#list.setAttribute("aria-busy", "true"); else this.#list.removeAttribute("aria-busy");
    this.#list.hidden = !shows;
    const hitIds = new Set(this.#hits.map((x) => x.id));
    for (const id of [...this.#optNodes.keys()]) if (!hitIds.has(id)) this.#optNodes.delete(id);
    const opts = this.#hits.map((x) => {
      const li = this.#optNodes.get(x.id) ?? this.#opt(x.id);
      li.setAttribute("aria-selected", chosen.has(x.id) ? "true" : "false");
      li.replaceChildren(...kindMark(x.kind, T), x.label || T("(no name)"));
      return li;
    });
    reconcile(this.#list, opts);
    if (shows && !stale && opts[0]) this.#input.setAttribute("aria-activedescendant", opts[0].getAttribute("id"));
    else this.#input.removeAttribute("aria-activedescendant");
    // the alert is rebuilt only for another error: rendering again does not announce it again
    if (this.#errorShown !== this.#error) {
      this.#errorShown = this.#error;
      this.#alert.replaceChildren(this.#error ? el("div", { class: "error" }, describeFailure(this.#error, T)) : "");
    }
  }

  /** The chip of an entry: kept by its id while the entry stays chosen. */
  #chip(id) {
    const c = {
      kind: el("span", { class: "pp-kind" }),
      name: el("span", { class: "pp-name" }),
      button: el("button", { type: "button", class: "of-x", "data-id": id,
        onclick: () => this.remove(id),
        onkeydown: (ev) => { if (ev.key === "Delete" || ev.key === "Backspace") { ev.preventDefault?.(); this.remove(id); } } }, "×"),
    };
    // built once: drawing again changes the texts inside, never moves the button
    c.li = el("li", { class: "pp-chip", "data-id": id }, c.kind, c.name, " ", c.button);
    this.#chipNodes.set(id, c);
    return c;
  }

  /** The option of a hit: kept by its id while the hit stays in the list. */
  #opt(id) {
    const hit = () => this.#hits.find((x) => x.id === id);
    const at = () => this.#hits.findIndex((x) => x.id === id);
    const li = el("li", { role: "option", id: `${this.#uid}-o${++this.#nodes}`, tabindex: "-1", "data-id": id,
      // a click keeps the focus in the picker (the list does not close before the click chooses)
      onmousedown: (ev) => ev.preventDefault?.(),
      onclick: () => this.choose(hit()),
      onkeydown: (ev) => {
        const i = at();
        if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.choose(hit()); }
        else if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.#option(i + 1)?.focus?.(); }
        else if (ev.key === "ArrowUp") { ev.preventDefault?.(); (i > 0 ? this.#option(i - 1) : this.#input)?.focus?.(); }
        else if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); this.close(); }
      } });
    this.#optNodes.set(id, li);
    return li;
  }
}

/**
 * Put `nodes` into `parent` in this order, moving as little as possible: nothing when they are
 * there already; those that stay are left in place when only some go and others come at the end
 * (an element moved in the DOM loses the focus).
 */
function reconcile(parent, nodes) {
  const cur = [...(parent.children ?? [])].filter((c) => typeof c === "object");
  if (cur.length === nodes.length && cur.every((c, i) => c === nodes[i])) return;
  const keep = new Set(nodes);
  const kept = cur.filter((c) => keep.has(c)), gone = cur.filter((c) => !keep.has(c));
  if (kept.every((c, i) => c === nodes[i]) && gone.every((c) => typeof c.remove === "function")) {
    for (const c of gone) c.remove();
    parent.append(...nodes.slice(kept.length));
  } else parent.replaceChildren(...nodes);
}

/** A failure of the picker itself (no server asked): `error_id` says which. */
const formError = (id, message) => Object.assign(new Error(message), { error_id: id });

/** The symbol of an entry's kind (hidden from a screen reader) and its kind as text for one. */
function kindMark(kind, T) {
  return [el("span", { class: "rs-icon", "aria-hidden": "true" }, ICON[kind] ?? ICON.object),
    KIND_TEXT[kind] ? el("span", { class: "sr-only" }, `${T(KIND_TEXT[kind])}: `) : null, " "].filter(Boolean);
}

if (globalThis.customElements && !globalThis.customElements.get("base-principal-picker")) globalThis.customElements.define("base-principal-picker", BasePrincipalPicker);

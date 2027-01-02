import { el } from "../lib/dom.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { describeFailure } from "../lib/failure.js";
import { listSearch, aborted, queryable, matchesLoaded, SLOT_MIN, SLOT_DELAY } from "../lib/search-slot.js";
import { principalTypes, pickerCandidates, candidatesPath, principalName, mergeHits } from "../lib/principal-search.js";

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
 * filtered in the browser); the hits are a listbox, each shown by its display name, never by an id.
 * Each choice is a chip with a button that removes it (also Delete or Backspace on the chip).
 * Enter in the field never sends a surrounding form: with the list open it chooses the first hit
 * (the active option), else it does nothing. The list closes when the focus leaves the picker.
 * Attributes: `multiple`, `include` ("person group drone", default person and group), `ref-type`
 * (objects of this type instead of principals), `field-id` (the id of the text field, for a
 * `<label for>`), `label` (the field's accessible name when no label points at it).
 * Properties: `api`, `t` (the frame's texts), `value` (ids: an array with `multiple`, else one id
 * or null; set ids or `{id, label}`), `chosen` (the entries chosen, `{id, label, kind}`; label null
 * for an entry without a readable name), `include`, `describedBy`, `invalid`, `disabled`. Event
 * `change` (detail: { value }, bubbling) after each choice or removal; the text field's own
 * `change` does not leave the picker.
 */
export class BasePrincipalPicker extends Base {
  #api = null;
  #t = frameTexts;
  #include = null;
  #chosen = [];          // [{id, label, kind}]: label null while its name is being read or has none
  #reading = new Set();  // the entries whose name is being read
  #noName = new Map();   // entry → the text shown for it without a name ("(no name)", "(not readable)")
  #hits = [];
  #text = "";
  #open = false;
  #busy = false;
  #error = null;
  #errorShown;           // the error the alert shows (rebuilt only when it changed)
  #seq = 0;
  #timer = null;
  #uid = `pp${++seq}`;
  #input = null; #chips = null; #list = null; #status = null; #alert = null;
  #described = null;
  #invalid = false;
  #disabled = false;

  get api() { return this.#api; }
  set api(fn) { this.#api = typeof fn === "function" ? fn : null; this.#resolve(); }
  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; this.#errorShown = undefined; this.render(); }
  get multiple() { return this.hasAttribute?.("multiple") ?? false; }
  set multiple(v) { if (v) this.setAttribute("multiple", ""); else this.removeAttribute("multiple"); }
  /** The kinds listed ("person", "group", "drone"); the attribute `include` when not set. */
  get include() { return this.#include ?? (this.getAttribute?.("include") ?? "").split(/[\s,]+/).filter(Boolean); }
  set include(v) { this.#include = Array.isArray(v) ? v : null; }
  get refType() { return this.getAttribute?.("ref-type") || null; }
  set describedBy(v) { this.#described = v || null; this.render(); }
  set invalid(v) { this.#invalid = !!v; this.render(); }
  get disabled() { return this.#disabled; }
  set disabled(v) { this.#disabled = !!v; this.render(); }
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
    this.#resolve();
    this.render();
  }
  /** The text field (for the focus after an error). */
  get input() { this.#build(); return this.#input; }
  /** The text typed and the hits shown (for tests). */
  get text() { return this.#text; }
  get hits() { return this.#hits.map((x) => ({ ...x })); }

  connectedCallback() { this.#build(); this.render(); }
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
        if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.#option(0)?.focus?.(); }
        else if (ev.key === "Escape" && this.#open) { ev.preventDefault?.(); ev.stopPropagation?.(); this.close(); }
        // Enter never sends the form around the picker: it chooses the active hit, if the list shows one
        else if (ev.key === "Enter") { ev.preventDefault?.(); if (this.#shows()) this.choose(this.#hits[0]); }
      } });
    this.#chips = el("ul", { class: "of-chosen pp-chosen" });
    this.#list = el("ul", { class: "of-options", id: listId, role: "listbox" });
    this.#status = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
    this.#alert = el("div", { role: "alert" });
    this.replaceChildren?.(this.#chips, this.#input, this.#list, this.#status, this.#alert);
    // the list closes when the focus leaves the whole picker (not when it moves to a hit or a chip)
    this.addEventListener?.("focusout", (ev) => {
      const to = ev?.relatedTarget ?? null;
      if (this.#open && !(to && this.contains?.(to))) this.#collapse();
    });
  }
  /** Whether the list is shown: open and with hits. */
  #shows() { return this.#open && this.#hits.length > 0; }
  /** Close the list; an answer still on its way is not shown any more. */
  #collapse() { ++this.#seq; clearTimeout(this.#timer); this.#busy = false; this.#open = false; this.#hits = []; this.render(); }
  #typed() {
    this.#text = this.#input.value ?? "";
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => { this.search(this.#text); }, SLOT_DELAY);
  }

  /** Search for `text` now (typing does it after a short pause). Resolves to the hits, or null when
   *  a newer search overtook this one. */
  async search(text = this.#text) {
    clearTimeout(this.#timer);
    this.#text = String(text ?? "");
    if (this.#input && this.#input.value !== this.#text) this.#input.value = this.#text;
    const mine = ++this.#seq;
    if (!queryable(this.#text, SLOT_MIN) || !this.#api) {
      this.#hits = []; this.#open = false; this.#busy = false; this.#error = null;
      this.render();
      return [];
    }
    this.#busy = true; this.render();
    try {
      const slot = await listSearch(this.#api);
      const lists = await Promise.all(this.types.map(async ({ kind, type }) => {
        const page = await (await this.#api(candidatesPath(type, this.#text, { limit: PAGE, search: slot }))).json();
        const items = pickerCandidates(page, type).map((x) => ({ id: String(x.id), label: principalName(x, type), kind }));
        return slot ? items : items.filter((x) => matchesLoaded({ displayName: x.label }, this.#text));
      }));
      if (mine !== this.#seq) return null;
      this.#hits = mergeHits(lists);
      this.#error = null;
      this.#open = true;
    } catch (e) {
      if (mine !== this.#seq || aborted(e)) return null;
      this.#hits = []; this.#error = e; this.#open = false;
    }
    this.#busy = false;
    this.render();
    this.#say(this.#error ? "" : this.#hits.length ? fill(this.#T(this.#hits.length === 1 ? "1 hit" : "{n} hits"), { n: this.#hits.length }) : fill(this.#T("No hits for “{q}”"), { q: this.#text.trim() }));
    return this.hits;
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
    if (!entry.label) this.#noName.set(entry, this.#T("(no name)"));
    if (this.multiple) { if (!this.#chosen.some((c) => c.id === entry.id)) this.#chosen = [...this.#chosen, entry]; }
    else this.#chosen = [entry];
    this.#text = ""; if (this.#input) this.#input.value = "";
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
    this.#chosen = this.#chosen.filter((c) => c.id !== id);
    this.render();
    this.#say(fill(this.#T("{name} removed."), { name: this.#name(gone) }));
    const next = this.#chosen[i] ?? this.#chosen[i - 1];
    (next ? this.#chipButton(next.id) : this.#input)?.focus?.();
    this.#changed();
  }

  /** Empty the choice and the field (no event). */
  clear() { this.#chosen = []; this.#text = ""; if (this.#input) this.#input.value = ""; this.#error = null; this.#collapse(); }

  #changed() { this.dispatchEvent(new CustomEvent("change", { detail: { value: this.value }, bubbles: true })); }
  #say(text) { if (this.#status) this.#status.textContent = text ?? ""; }
  #name(x) { return x.label ?? this.#noName.get(x) ?? this.#T("(no name)"); }
  #option(i) { return [...(this.#list?.children ?? [])].filter((c) => typeof c === "object")[i] ?? null; }
  #chipButton(id) { return [...(this.#chips?.querySelectorAll?.("button") ?? [])].find((b) => b.getAttribute("data-id") === id) ?? null; }

  /** The names of entries set by id only: read from `GET /v1/objects/{id}` (never shown as the id). */
  async #resolve() {
    const api = this.#api;
    if (!api) return;
    const open = this.#chosen.filter((x) => x.label == null && !this.#reading.has(x) && !this.#noName.has(x));
    for (const x of open) this.#reading.add(x);
    await Promise.all(open.map(async (x) => {
      try { x.label = principalName(await (await api(`/v1/objects/${enc(x.id)}`)).json()) || null; if (!x.label) this.#noName.set(x, this.#T("(no name)")); }
      catch { this.#noName.set(x, this.#T("(not readable)")); }
      this.#reading.delete(x);
    }));
    if (open.length) this.render();
  }

  render() {
    if (!this.#input) return;
    const T = this.#T, listId = `${this.#uid}-list`;
    const fid = this.getAttribute?.("field-id");
    if (fid) this.#input.setAttribute("id", fid);
    const label = this.getAttribute?.("label");
    if (label && !fid) this.#input.setAttribute("aria-label", label);
    // expanded only while the list shows hits; the first is the active option (Enter chooses it)
    const shows = this.#shows();
    this.#input.setAttribute("aria-expanded", shows ? "true" : "false");
    if (shows) this.#input.setAttribute("aria-activedescendant", `${this.#uid}-opt0`); else this.#input.removeAttribute("aria-activedescendant");
    this.#input.setAttribute("placeholder", T(this.refType ? "Search…" : "Search people and groups…"));
    if (this.#described) this.#input.setAttribute("aria-describedby", this.#described); else this.#input.removeAttribute("aria-describedby");
    if (this.#invalid) this.#input.setAttribute("aria-invalid", "true"); else this.#input.removeAttribute("aria-invalid");
    if (this.#disabled) this.#input.setAttribute("disabled", ""); else this.#input.removeAttribute("disabled");
    this.#input.setAttribute("aria-busy", this.#busy ? "true" : "false");
    // the chips: each chosen entry by name, with a button that removes it
    this.#chips.setAttribute("aria-label", T("Chosen"));
    this.#chips.hidden = !this.#chosen.length;
    this.#chips.replaceChildren(...this.#chosen.map((x) => {
      const name = x.label ?? this.#noName.get(x) ?? "…";
      return el("li", { class: "pp-chip", "data-id": x.id }, kindMark(x.kind, T), el("span", { class: "pp-name" }, name), " ",
        el("button", { type: "button", class: "of-x", "data-id": x.id, disabled: this.#disabled, "aria-label": fill(T("Remove {name}"), { name: this.#name(x) }),
          onclick: () => this.remove(x.id),
          onkeydown: (ev) => { if (ev.key === "Delete" || ev.key === "Backspace") { ev.preventDefault?.(); this.remove(x.id); } } }, "×"));
    }));
    // the hits: a listbox, the arrow keys move, Enter or Space chooses, Escape goes back to the field
    const chosen = new Set(this.#chosen.map((x) => x.id));
    this.#list.setAttribute("id", listId);
    this.#list.setAttribute("aria-label", label || T("Hits"));
    if (this.multiple) this.#list.setAttribute("aria-multiselectable", "true");
    this.#list.hidden = !shows;
    this.#list.replaceChildren(...this.#hits.map((x, i) => el("li", { role: "option", id: `${this.#uid}-opt${i}`, tabindex: "-1", "data-id": x.id, "aria-selected": chosen.has(x.id) ? "true" : "false",
      // a click keeps the focus in the picker (the list does not close before the click chooses)
      onmousedown: (ev) => ev.preventDefault?.(),
      onclick: () => this.choose(x),
      onkeydown: (ev) => {
        if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.choose(x); }
        else if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.#option(i + 1)?.focus?.(); }
        else if (ev.key === "ArrowUp") { ev.preventDefault?.(); (i ? this.#option(i - 1) : this.#input)?.focus?.(); }
        else if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); this.close(); }
      } }, kindMark(x.kind, T), x.label || T("(no name)"))));
    // the alert is rebuilt only for another error: rendering again does not announce it again
    if (this.#errorShown !== this.#error) {
      this.#errorShown = this.#error;
      this.#alert.replaceChildren(this.#error ? el("div", { class: "error" }, describeFailure(this.#error, T)) : "");
    }
  }
}

/** The symbol of an entry's kind (hidden from a screen reader) and its kind as text for one. */
function kindMark(kind, T) {
  return [el("span", { class: "rs-icon", "aria-hidden": "true" }, ICON[kind] ?? ICON.object),
    KIND_TEXT[kind] ? el("span", { class: "sr-only" }, `${T(KIND_TEXT[kind])}: `) : null, " "];
}

if (globalThis.customElements && !globalThis.customElements.get("base-principal-picker")) globalThis.customElements.define("base-principal-picker", BasePrincipalPicker);

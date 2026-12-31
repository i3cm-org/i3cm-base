import { el } from "../lib/dom.js";
import { searchMessage } from "../lib/search.js";
import { frameTexts } from "../lib/frame-texts.js";
import { searchAsYouType, queryable, hitCount, loadedCount, escapeAction, SLOT_MIN, SLOT_DELAY } from "../lib/search-slot.js";

let slots = 0;

/**
 * <base-search-slot>: the search field above a list, a tree or a picker. It searches while the
 * person types: from `min` characters (default 2), about 150 ms after the last key press; Enter
 * and setting `value` search at once. A new text cancels the request still running and a late
 * answer is dropped. It renders no hits itself: the list that holds it shows them. The line below
 * the field (one polite live region) says how many there are ("{n} hits", "More than {n} hits",
 * "No hits for …") or why the search failed; a holder that loads by itself sets it with
 * `report({ n, more })`. Escape clears a text (`clear`, the key goes no further, so a surrounding
 * dialog stays open); on an empty field it fires `leave` (a picker closes).
 * Properties: `t` (the texts; without it the frame's texts in the person's language), `search` ((text, signal) => Promise<{ items, more, total? }>,
 * the list's own route; `total`: how many rows it holds in all, when the route says; without it
 * the slot only reports the text), `min`, `delay`, `value`.
 * Attributes: `label` (the accessible name, default "Search"), `placeholder` (default "Search…",
 * with `loaded` "Filter loaded entries…"), both through `t`; `loaded` (no value): the slot filters
 * only the entries already loaded (a server whose lists take no `q`). It then always shows the note
 * "only loaded entries" (also the field's description), and a result with `loaded` (the number
 * of entries looked at) is counted as "{n} of {loaded} loaded entries".
 * Events: `query` (detail: the trimmed text, when it is asked), `results` (detail: { text, items,
 * more, total }), `error` (detail: { text, error }), `clear` (the text was cleared or is too short again:
 * show everything), `leave`.
 */
export class BaseSearchSlot extends HTMLElement {
  static observedAttributes = ["label", "placeholder", "loaded"];
  #t = frameTexts;
  search = null;
  #ctl = searchAsYouType({
    min: SLOT_MIN, delay: SLOT_DELAY,
    fetch: (text, signal) => (typeof this.search === "function" ? this.search(text, signal) : null),
    onstart: (text) => { this.fire("query", text); },
    onresult: (r, text) => {
      if (!r) { this.say(""); return; }
      const items = Array.isArray(r.items) ? r.items : [];
      // a list that knows how many rows it holds in all (a tab's `total`) says so
      const total = Number.isInteger(r.total) && r.total >= 0 ? r.total : null;
      // a filter of what is loaded says how many of those it kept, never "hits" of the whole list
      if (Number.isInteger(r.loaded)) this.say(loadedCount({ n: items.length, loaded: r.loaded }, this.#t));
      else this.say(hitCount({ n: total ?? items.length, more: total == null && !!r.more, q: text }, this.#t));
      this.fire("results", { text, items, more: !!r.more, total });
    },
    onerror: (error, text) => { this.say(searchMessage(error, this.#t)[0], true); this.fire("error", { text, error }); },
    onclear: () => { this.say(""); this.fire("clear"); },
  });
  set t(fn) { this.#t = fn ?? frameTexts; this.render(); }
  get t() { return this.#t; }
  get min() { return this.#ctl.min; }
  set min(n) { this.#ctl.min = Number(n) || SLOT_MIN; }
  get delay() { return this.#ctl.delay; }
  set delay(ms) { this.#ctl.delay = Math.max(0, Number(ms) || 0); }
  connectedCallback() { if (!this.input) this.render(); }
  /** Taken out of the document, the slot stops searching; moved (taken out and put back at once,
   *  as a holder that renders anew does), it goes on. */
  disconnectedCallback() { queueMicrotask(() => { if (!this.isConnected) this.#ctl.cancel(); }); }
  /** A new label, placeholder or `loaded` changes the field in place (the field and its focus
   *  stay); `loaded` shows or hides the note. Setting `loaded` to what it is changes nothing. */
  attributeChangedCallback(name, before, after) {
    if (!this.input) return;
    if (name === "loaded" && arguments.length > 1 && (before == null) === (after == null)) return;
    this.input.setAttribute("placeholder", this.#placeholder());
    this.label.replaceChildren(this.#t(this.getAttribute?.("label") || "Search"));
    this.#note();
  }
  /** The note "only loaded entries": shown with `loaded` (and the field's description), else hidden. */
  #note() {
    this.note.replaceChildren(this.#t("only loaded entries"));
    this.note.hidden = !this.local;
    if (this.local) this.input.setAttribute("aria-describedby", this.note.getAttribute("id"));
    else this.input.removeAttribute("aria-describedby");
  }
  /** Whether the slot filters only the entries already loaded (attribute `loaded`). */
  get local() { return !!this.hasAttribute?.("loaded"); }
  #placeholder() { return this.#t(this.getAttribute?.("placeholder") || (this.local ? "Filter loaded entries…" : "Search…")); }
  render() {
    const T = this.#t, value = this.input?.value ?? "";
    const id = this.input?.id ?? `search-slot-${++slots}`;
    this.input = el("input", {
      type: "search", id, class: "ss-input", autocomplete: "off", spellcheck: "false", maxlength: "1024",
      placeholder: this.#placeholder(),
      // a text being composed (an input method) is searched once it is done
      oninput: (ev) => { if (!ev?.isComposing) this.#ctl.input(this.input.value); },
      oncompositionend: () => this.#ctl.input(this.input.value),
      onkeydown: (ev) => this.key(ev),
    });
    this.input.id ??= id;
    this.input.value = value;
    // the live region stays for the element's life, so that a screen reader announces its changes
    this.count ??= el("p", { class: "ss-count", role: "status", "aria-live": "polite" });
    this.label = el("label", { for: id, class: "sr-only" }, T(this.getAttribute?.("label") || "Search"));
    // filtering only what is loaded is said before anything is typed, visibly and to a screen reader
    // (the note is always there, hidden without `loaded`, so that the attribute changes it in place)
    this.note = el("p", { id: `${id}-note`, class: "ss-note" });
    this.#note();
    this.replaceChildren(this.label, this.input, this.note, this.count);
  }
  get value() { return this.input?.value ?? ""; }
  /** Set the text (from an attribute of the module, say) and search it at once. */
  set value(v) {
    if (!this.input) this.render();
    this.input.value = v ?? "";
    if (queryable(this.input.value, this.#ctl.min)) this.#ctl.run(this.input.value);
    else this.#ctl.input(this.input.value);
  }
  /** The count line for a holder that loads the hits itself (n hits, `more`: a further page;
   *  `loaded`: n of that many loaded entries, for a filter of what is loaded). */
  report({ n = 0, more = false, loaded = null } = {}) {
    this.say(Number.isInteger(loaded) ? loadedCount({ n, loaded }, this.#t) : hitCount({ n, more, q: this.value }, this.#t));
  }
  key(ev) {
    // keys of an input method that is still composing belong to it
    if (ev.isComposing || ev.keyCode === 229) return;
    if (ev.key === "Enter") {
      ev.preventDefault?.();
      if (queryable(this.input.value, this.#ctl.min)) this.#ctl.run(this.input.value);
      return;
    }
    if (ev.key !== "Escape") return;
    // only the first Escape is the slot's: the second one is left to a surrounding dialog
    if (escapeAction(this.input.value) === "clear") {
      ev.preventDefault?.();
      ev.stopPropagation?.();
      this.input.value = "";
      this.#ctl.input("");
    } else {
      this.fire("leave");
      this.input.blur?.();
    }
  }
  say(text, error = false) {
    this.count.replaceChildren(text);
    this.count.setAttribute("class", error ? "ss-count error" : "ss-count");
  }
  fire(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); }
  focus() { this.input?.focus?.(); }
}
customElements.define("base-search-slot", BaseSearchSlot);

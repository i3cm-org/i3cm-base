import { el } from "../lib/dom.js";
import { searchMessage } from "../lib/search.js";
import { searchAsYouType, hitCount, escapeAction, SLOT_MIN, SLOT_DELAY } from "../lib/search-slot.js";

const T0 = (s) => s;
let slots = 0;

/**
 * <base-search-slot>: the search field above a list, a tree or a picker. It searches while the
 * person types: from `min` characters (default 2), about 150 ms after the last key press; a new
 * text cancels the request still running and a late answer is dropped. It renders no hits itself:
 * the list that holds it shows them. The line below the field (one polite live region) says how
 * many there are ("{n} hits", "More than {n} hits", "No hits for …") or why the search failed.
 * Escape clears a text (`clear`), on an empty field it fires `leave` (a picker closes).
 * Properties: `t` (the frame's texts), `search` ((text, signal) => Promise<{ items, more }>, the
 * list's own route; without it the slot only reports the text), `min`, `delay`, `value`.
 * Attributes: `label` (the accessible name, default "Search"), `placeholder` (default "Search…"),
 * both through `t`.
 * Events: `query` (detail: the trimmed text, when it is asked), `results` (detail: { text, items,
 * more }), `clear` (the text was cleared or is too short again: show everything), `leave`.
 */
export class BaseSearchSlot extends HTMLElement {
  #t = T0;
  search = null;
  #ctl = searchAsYouType({
    min: SLOT_MIN, delay: SLOT_DELAY,
    fetch: (text, signal) => (typeof this.search === "function" ? this.search(text, signal) : null),
    onstart: (text) => { this.fire("query", text); },
    onresult: (r, text) => {
      if (!r) { this.say(""); return; }
      const items = Array.isArray(r.items) ? r.items : [];
      this.say(hitCount({ n: items.length, more: !!r.more, q: text }, this.#t));
      this.fire("results", { text, items, more: !!r.more });
    },
    onerror: (e) => { this.say(searchMessage(e, this.#t)[0], true); },
    onclear: () => { this.say(""); this.fire("clear"); },
  });
  set t(fn) { this.#t = fn ?? T0; this.render(); }
  get t() { return this.#t; }
  get min() { return this.#ctl.min; }
  set min(n) { this.#ctl.min = Number(n) || SLOT_MIN; }
  get delay() { return this.#ctl.delay; }
  set delay(ms) { this.#ctl.delay = Math.max(0, Number(ms) || 0); }
  connectedCallback() { if (!this.input) this.render(); }
  disconnectedCallback() { this.#ctl.cancel(); }
  render() {
    const T = this.#t, value = this.input?.value ?? "";
    const id = this.input?.id ?? `search-slot-${++slots}`;
    this.input = el("input", {
      type: "search", id, class: "ss-input", autocomplete: "off", spellcheck: "false", maxlength: "1024",
      placeholder: T(this.getAttribute?.("placeholder") || "Search…"),
      oninput: () => this.#ctl.input(this.input.value),
      onkeydown: (ev) => this.key(ev),
    });
    this.input.value = value;
    this.count = el("p", { class: "ss-count", role: "status", "aria-live": "polite" });
    this.replaceChildren(el("label", { for: id, class: "sr-only" }, T(this.getAttribute?.("label") || "Search")), this.input, this.count);
  }
  get value() { return this.input?.value ?? ""; }
  /** Set the text (from an attribute of the module, say) and search it at once. */
  set value(v) {
    if (!this.input) this.render();
    this.input.value = v ?? "";
    this.#ctl.cancel();
    this.#ctl.input(this.input.value);
  }
  key(ev) {
    if (ev.key !== "Escape") return;
    ev.preventDefault?.();
    if (escapeAction(this.input.value) === "clear") {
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

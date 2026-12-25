import { el } from "../lib/dom.js";
import { renderDescription } from "../lib/markdown.js";
import { iconCss } from "../lib/icons.js";
import { searchPath, nextMarker, hitView, snippetParts, searchMessage, searchNotes, SEARCH_PAGE } from "../lib/search.js";
import { searchAsYouType, hitCount, escapeAction, HEADER_MIN, SLOT_DELAY } from "../lib/search-slot.js";

import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
/** A text of the frame with `{name}` filled in. */
const fill = (s, args = {}) => s.replace(/\{(\w+)\}/g, (m, k) => (args[k] != null ? String(args[k]) : m));

/** Suggestions the header search shows while the person types. */
export const SUGGEST_LIMIT = 8;
let fields = 0;

/**
 * <base-search>: the search field of the header, a form with `role="search"` and a label. Enter
 * fires `query` (detail: the trimmed query; nothing for an empty one), Escape clears the field
 * (and leaves it when it is empty already). With `api` set, typing shows suggestions below the
 * field from 3 characters on (`GET /v1/search?prefix=true&limit=8&views=declared`, about 150 ms
 * after the last key press, a new text cancels the request still running, a late answer is
 * dropped): an ARIA combobox with a listbox; arrow keys move, Enter or a click on a suggestion
 * fires `open` (detail: { id, href }), Enter without one fires `query` as before. Escape closes
 * the suggestions together with clearing the text; leaving the field closes them and cancels the
 * request. A failed suggestion is quiet. Typing changes no address.
 * Properties: `t` (the frame's texts), `api`, `value`, `delay`.
 */
export class BaseSearch extends HTMLElement {
  #t = T0;
  #api = null;
  #hits = [];
  #active = -1;
  #n = ++fields;
  #suggest = searchAsYouType({
    min: HEADER_MIN, delay: SLOT_DELAY,
    fetch: async (q, signal) => {
      // no repetition after a 503 while typing: the next key press asks again
      const r = await this.#api(searchPath({ q, limit: SUGGEST_LIMIT, prefix: true, views: "declared" }), { signal, retry: false });
      const body = await r.json();
      const hits = (Array.isArray(body?.hits) ? body.hits : []).map(hitView).filter((v) => v.href);
      return { hits, n: body?.totalAtLeast ?? body?.total ?? hits.length, more: body?.totalAtLeast != null };
    },
    onresult: (r, q) => this.show(r, q),
    // a failed suggestion is quiet: Enter still shows the hits and their error
    onerror: () => this.close(),
    onclear: () => this.close(),
  });
  set t(fn) { this.#t = fn ?? T0; this.render(); }
  get t() { return this.#t; }
  /** The frame's api; without it the field makes no suggestions and is no combobox. */
  set api(fn) {
    this.#api = typeof fn === "function" ? fn : null;
    if (!this.#api) { this.#suggest.cancel(); this.close(); }
    this.combo();
  }
  get api() { return this.#api; }
  /** Milliseconds after the last key press before the suggestions are asked. */
  get delay() { return this.#suggest.delay; }
  set delay(ms) { this.#suggest.delay = Math.max(0, Number(ms) || 0); }
  get #inputId() { return `search-q-${this.#n}`; }
  get #listId() { return `search-suggest-${this.#n}`; }
  connectedCallback() { if (!this.input) this.render(); }
  disconnectedCallback() { this.#suggest.cancel(); this.close(); }
  render() {
    const value = this.input?.value ?? "";
    // a text input, not type="search": a combobox may not be a search input
    this.input = el("input", {
      type: "text", enterkeyhint: "search", id: this.#inputId, name: "q", class: "sb-input", autocomplete: "off", spellcheck: "false",
      maxlength: "1024", placeholder: this.#t("Search…"), "aria-keyshortcuts": "/",
      onkeydown: (ev) => this.key(ev),
      oninput: () => { if (!this.#api) return; this.highlight(-1); this.#suggest.input(this.input.value); },
      // leaving the field keeps the suggestions for a return with the arrow keys, but asks nothing more
      onblur: () => { this.#suggest.cancel(); this.close(false); },
    });
    this.input.value = value;
    this.list = el("ul", { id: this.#listId, role: "listbox", class: "sb-list", "aria-label": this.#t("Suggestions") });
    this.note = el("p", { class: "sb-note" });
    // the field keeps the focus on a click into the suggestions, so that the click still finds them
    this.pop = el("div", { class: "sb-pop", onmousedown: (ev) => ev.preventDefault?.() }, this.list, this.note);
    this.pop.hidden = true;
    this.status = el("span", { class: "sr-only", role: "status", "aria-live": "polite" });
    this.form = el("form", { role: "search", class: "sb", "aria-label": this.#t("Search objects"), onsubmit: (ev) => this.submit(ev) },
      el("label", { for: this.#inputId, class: "sr-only" }, this.#t("Search objects")), this.input, this.pop, this.status);
    this.replaceChildren(this.form);
    this.#hits = []; this.#active = -1;
    this.combo();
  }
  /** The combobox attributes, only while there are suggestions to make. */
  combo() {
    if (!this.input) return;
    if (this.#api) {
      for (const [k, v] of [["role", "combobox"], ["aria-autocomplete", "list"], ["aria-controls", this.#listId]]) this.input.setAttribute(k, v);
      this.input.setAttribute("aria-expanded", this.pop.hidden || !this.#hits.length ? "false" : "true");
    } else {
      for (const k of ["role", "aria-autocomplete", "aria-controls", "aria-expanded", "aria-activedescendant"]) this.input.removeAttribute(k);
    }
  }
  get value() { return this.input?.value ?? ""; }
  set value(v) { if (!this.input) this.render(); this.input.value = v ?? ""; this.#suggest.cancel(); this.close(); }
  submit(ev) {
    ev?.preventDefault?.();
    this.#suggest.cancel(); this.close();
    const q = String(this.input?.value ?? "").trim();
    if (q) this.dispatchEvent(new CustomEvent("query", { detail: q }));
  }
  key(ev) {
    // keys of an input method that is still composing belong to it
    if (ev.isComposing || ev.keyCode === 229) return;
    const open = !this.pop.hidden && this.#hits.length > 0;
    if ((ev.key === "ArrowDown" || ev.key === "ArrowUp") && this.#hits.length) {
      ev.preventDefault?.();
      this.pop.hidden = false;
      const n = this.#hits.length, i = this.#active;
      this.highlight(ev.key === "ArrowDown" ? (i + 1) % n : i <= 0 ? n - 1 : i - 1);
      this.input.setAttribute("aria-expanded", "true");
      return;
    }
    if (ev.key === "Enter" && open && this.#active >= 0) {
      ev.preventDefault?.();
      this.choose(this.#hits[this.#active]);
      return;
    }
    if (ev.key !== "Escape") return;
    ev.preventDefault?.();
    this.#suggest.cancel(); this.close();
    if (escapeAction(this.input.value) === "clear") this.input.value = "";
    else this.input.blur?.();
  }

  /** The suggestions of an answer below the field; none closes the list and says so. Nothing
   *  opens once the field has lost the focus. */
  show({ hits, n, more }, q) {
    const T = this.#t;
    // `:focus` also holds inside a shadow root, where document.activeElement is the host
    if (this.input.matches && !this.input.matches(":focus")) { this.close(); return; }
    this.#hits = hits; this.#active = -1;
    this.list.replaceChildren(...hits.map((v, i) => el("li", {
      id: `${this.#listId}-${i}`, role: "option", class: "sb-option", "aria-selected": "false",
      "aria-label": [v.title, v.type, v.room].filter(Boolean).join(", "),
      onclick: () => this.choose(v),
    }, el("span", { class: "sb-title" }, v.title), v.type ? el("span", { class: "sb-type" }, v.type) : null,
      v.room ? el("span", { class: "sb-room" }, v.room) : null)));
    this.note.replaceChildren(hits.length ? "" : hitCount({ n: 0, q }, T));
    this.note.hidden = hits.length > 0;
    this.pop.hidden = false;
    this.input.setAttribute("aria-expanded", hits.length ? "true" : "false");
    this.input.removeAttribute("aria-activedescendant");
    this.status.replaceChildren(hitCount({ n: hits.length ? n : 0, more, q, shown: hits.length }, T));
  }
  highlight(i) {
    this.#active = i;
    [...this.list.children].forEach((li, k) => li.setAttribute?.("aria-selected", k === i ? "true" : "false"));
    if (i >= 0) this.input.setAttribute("aria-activedescendant", `${this.#listId}-${i}`);
    else this.input.removeAttribute("aria-activedescendant");
    this.list.children[i]?.scrollIntoView?.({ block: "nearest" });
  }
  /** Close the suggestions; `drop` (all but leaving the field) forgets them, too. */
  close(drop = true) {
    if (!this.pop) return;
    this.pop.hidden = true;
    this.#active = -1;
    if (drop) { this.#hits = []; this.list.replaceChildren(); this.note.replaceChildren(); }
    this.status.replaceChildren();
    if (this.#api) this.input.setAttribute("aria-expanded", "false");
    this.input.removeAttribute("aria-activedescendant");
  }
  /** Open the object of a suggestion (the frame sets the address). */
  choose(v) {
    this.#suggest.cancel(); this.close();
    if (v?.href) this.dispatchEvent(new CustomEvent("open", { detail: { id: v.id, href: v.href } }));
  }
  focus() { this.input?.focus?.(); this.input?.select?.(); }
}
customElements.define("base-search", BaseSearch);

/**
 * <base-search-results>: the hits of `GET /v1/search` for `query`, best first, each from its
 * default view (icon, title, type, room where the hit names one, description, fields of a view
 * provider, its views as links) with the snippet, matches marked. Paged with "More results"
 * (the marker of `I3cm-Next`). The endpoint filters by rights: the list shows what it answers.
 * Only types with a default view are searched unless `all` is set; an empty answer offers
 * "Search all types". A new query cancels the request still running (AbortController) and an
 * answer that arrives late is dropped. The status line is one live region for the element's life.
 * Properties: `api` (the frame's api), `t`, `iconBase` (prefix of icon addresses), `describe`
 * (md => node, the mode "description"), `all`, then `query` (set last, loads the first page).
 * Events: `open` (detail: { id, href }) when a hit is chosen; `searchall` (detail: the query)
 * when the person asks to search all types.
 */
export class BaseSearchResults extends HTMLElement {
  t = T0;
  iconBase = "";
  describe = renderDescription;
  all = false;
  #q = "";
  #seq = 0;
  #next = null;
  #count = 0;
  #ctl = null;
  set query(q) { this.#q = String(q ?? "").trim(); this.load(); }
  get query() { return this.#q; }
  disconnectedCallback() { this.abort(); }
  /** Cancel the request still running, if any. */
  abort() { this.#ctl?.abort(); this.#ctl = null; }

  async load() {
    const T = this.t;
    this.abort();
    this.#next = null; this.#count = 0;
    // the parts are made once and stay in place, so that the live region announces its changes
    if (!this.heading) {
      this.heading = el("h2", { tabindex: "-1" });
      this.notes = el("ul", { class: "sr-notes" });
      this.status = el("p", { class: "sr-status", role: "status", "aria-live": "polite" });
      this.list = el("ul", { class: "sr-list", "aria-label": T("Search results") });
      this.foot = el("div", { class: "lv-foot" });
      this.replaceChildren(this.heading, this.notes, this.status, this.list, this.foot);
    }
    this.heading.replaceChildren(fill(T(this.all ? "Search results for “{q}” in all types" : "Search results for “{q}”"), { q: this.#q }));
    for (const part of [this.notes, this.status, this.list, this.foot]) part.replaceChildren();
    await this.more();
  }

  async more() {
    const T = this.t, seq = ++this.#seq, q = this.#q, first = this.#count === 0 && !this.#next;
    if (!q) { this.status.replaceChildren(T("Enter a word to search.")); return; }
    this.#ctl?.abort();
    const ctl = this.#ctl = typeof AbortController === "function" ? new AbortController() : null;
    this.foot.replaceChildren(el("fluent-spinner", { size: "tiny" }), el("span", { class: "sr-only" }, T("Searching…")));
    let r, body;
    try {
      r = await this.api(searchPath({ q, after: this.#next, limit: SEARCH_PAGE, all: this.all }), ctl ? { signal: ctl.signal } : {});
      body = await r.json();
    } catch (e) {
      if (seq !== this.#seq || e?.name === "AbortError") return;
      const [text, hint] = searchMessage(e, T);
      // a later page that failed keeps "More results", which tries the same page again
      this.foot.replaceChildren(el("div", { class: "error sr-error", role: "alert" }, text, hint ? el("div", { class: "error-hint" }, hint) : null),
        this.#next ? this.moreButton() : "");
      return;
    }
    if (seq !== this.#seq) return;
    if (this.#ctl === ctl) this.#ctl = null;
    const hits = Array.isArray(body?.hits) ? body.hits : [];
    for (const h of hits) this.list.append(this.hit(hitView(h)));
    this.#count += hits.length;
    this.#next = hits.length ? nextMarker(r.headers) : null;
    this.status.replaceChildren(...this.summary(body));
    // what the answer warns about (types left out, the index being built), so that few or no hits
    // do not read as "nothing there"
    this.notes.replaceChildren(...searchNotes(body).map(([key, args]) => el("li", {}, fill(T(key), args))));
    this.foot.replaceChildren(this.#next ? this.moreButton() : "");
    if (first) this.heading.focus?.();
  }
  moreButton() { return el("fluent-button", { size: "small", class: "sr-more", onclick: () => this.more() }, this.t("More results")); }

  /** Search the same words in all types, also those without a default view (asked for, never by default). */
  searchAll() {
    this.all = true;
    this.dispatchEvent(new CustomEvent("searchall", { detail: this.#q }));
    return this.load();
  }

  /** The line above the list: how many objects match, or that none does (with "Search all types"). */
  summary(body) {
    const T = this.t, out = [];
    if (!this.#count) {
      out.push(el("span", { class: "empty" }, fill(T("No results for “{q}”."), { q: this.#q })));
      if (!this.all) out.push(" ", el("span", { class: "sr-hint" }, T("Only types that have a default view are searched.")), " ",
        el("fluent-button", { size: "small", appearance: "subtle", class: "sr-all", onclick: () => this.searchAll() }, T("Search all types")));
    }
    else if (body?.totalAtLeast != null) out.push(fill(T("More than {n} results"), { n: body.totalAtLeast }));
    else if (body?.total === 1) out.push(T("1 result"));
    else out.push(fill(T("{n} results"), { n: body?.total ?? this.#count }));
    return out;
  }

  /** One hit as a list entry; the title is a link to the object, which `open` reports to the frame. */
  hit(v) {
    const T = this.t;
    const icon = el("span", { class: "sr-icon", "aria-hidden": "true" });
    const css = iconCss(this.iconBase, v.icon);
    if (css) icon.style?.setProperty("--sr-icon", css);
    else icon.setAttribute("class", "sr-icon sr-icon-none");
    // a hit without a valid object id cannot be opened: its name is text, not a link
    const title = v.href ? el("a", { class: "sr-title", href: v.href, onclick: (ev) => { ev.preventDefault?.(); this.open(v); } }, v.title)
      : el("span", { class: "sr-title" }, v.title);
    let desc = null;
    if (v.description) {
      try { desc = el("div", { class: "sr-desc" }, this.describe(v.description)); }
      catch { desc = el("div", { class: "sr-desc" }, v.description); }
    }
    const parts = snippetParts(v.snippet);
    return el("li", { class: "sr-hit", "data-id": v.id ?? "" },
      icon,
      el("div", { class: "sr-head" }, title,
        v.type ? el("span", { class: "sr-type", title: T("Type") }, v.type) : null,
        v.room ? el("span", { class: "sr-room", title: T("Room") }, v.room) : null),
      desc,
      parts.length ? el("p", { class: "sr-snippet" }, parts.map((p) => (p.mark ? el("mark", {}, p.text) : p.text))) : null,
      v.fields.length ? el("dl", { class: "sr-fields" }, v.fields.flatMap((f) => [el("dt", {}, f.label), el("dd", {}, f.value)])) : null,
      v.views.length ? el("div", { class: "sr-views" }, v.views.map((w) => el("a", { class: "link", href: w.href }, w.label))) : null);
  }

  open(v) { if (v.href) this.dispatchEvent(new CustomEvent("open", { detail: { id: v.id, href: v.href } })); }
}
customElements.define("base-search-results", BaseSearchResults);

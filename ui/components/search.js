import { el } from "../lib/dom.js";
import { renderDescription } from "../lib/markdown.js";
import { searchPath, nextMarker, hitView, snippetParts, searchMessage, searchNotes, SEARCH_PAGE } from "../lib/search.js";

const T0 = (s) => s;
/** A text of the frame with `{name}` filled in. */
const fill = (s, args = {}) => s.replace(/\{(\w+)\}/g, (m, k) => (args[k] != null ? String(args[k]) : m));

/**
 * <base-search>: the search field of the header, a form with `role="search"` and a label. Enter
 * fires `query` (detail: the trimmed query; nothing for an empty one; not `search`, which Chromium
 * fires itself on a search input), Escape clears the field
 * (and leaves it when it is empty already). Properties: `t` (the frame's texts), `value`.
 */
export class BaseSearch extends HTMLElement {
  #t = T0;
  set t(fn) { this.#t = fn ?? T0; this.render(); }
  get t() { return this.#t; }
  connectedCallback() { if (!this.input) this.render(); }
  render() {
    const value = this.input?.value ?? "";
    this.input = el("input", {
      type: "search", id: "search-q", name: "q", class: "sb-input", autocomplete: "off", spellcheck: "false",
      maxlength: "1024", placeholder: this.#t("Search…"), "aria-keyshortcuts": "/",
      onkeydown: (ev) => this.key(ev),
    });
    this.input.value = value;
    this.form = el("form", { role: "search", class: "sb", "aria-label": this.#t("Search objects"), onsubmit: (ev) => this.submit(ev) },
      el("label", { for: "search-q", class: "sr-only" }, this.#t("Search objects")), this.input);
    this.replaceChildren(this.form);
  }
  get value() { return this.input?.value ?? ""; }
  set value(v) { if (!this.input) this.render(); this.input.value = v ?? ""; }
  submit(ev) {
    ev?.preventDefault?.();
    const q = String(this.input?.value ?? "").trim();
    if (q) this.dispatchEvent(new CustomEvent("query", { detail: q }));
  }
  key(ev) {
    if (ev.key !== "Escape") return;
    ev.preventDefault?.();
    if (this.input.value) this.input.value = "";
    else this.input.blur?.();
  }
  focus() { this.input?.focus?.(); this.input?.select?.(); }
}
customElements.define("base-search", BaseSearch);

/**
 * <base-search-results>: the hits of `GET /v1/search` for `query`, best first, each from its
 * default view (icon, title, type, room where the hit names one, description, fields of a view
 * provider, its views as links) with the snippet, matches marked. Paged with "More results"
 * (the marker of `I3cm-Next`). The endpoint filters by rights: the list shows what it answers.
 * Properties: `api` (the frame's api), `t`, `iconBase` (prefix of icon addresses), `describe`
 * (md => node, the mode "description"), then `query` (set last, loads the first page).
 * Event: `open` (detail: { id, href }) when a hit is chosen.
 */
export class BaseSearchResults extends HTMLElement {
  t = T0;
  iconBase = "";
  describe = renderDescription;
  #q = "";
  #seq = 0;
  #next = null;
  #count = 0;
  set query(q) { this.#q = String(q ?? "").trim(); this.load(); }
  get query() { return this.#q; }

  async load() {
    const T = this.t;
    this.#next = null; this.#count = 0;
    this.status = el("p", { class: "sr-status", role: "status", "aria-live": "polite" });
    this.notes = el("ul", { class: "sr-notes" });
    this.list = el("ul", { class: "sr-list", "aria-label": T("Search results") });
    this.foot = el("div", { class: "lv-foot" });
    this.replaceChildren(el("h2", {}, fill(T("Search results for “{q}”"), { q: this.#q })), this.notes, this.status, this.list, this.foot);
    await this.more();
  }

  async more() {
    const T = this.t, seq = ++this.#seq, q = this.#q;
    if (!q) { this.status.textContent = T("Enter a word to search."); return; }
    this.foot.replaceChildren(el("fluent-spinner", { size: "tiny" }), el("span", { class: "sr-only" }, T("Searching…")));
    let r, body;
    try {
      r = await this.api(searchPath({ q, after: this.#next, limit: SEARCH_PAGE }));
      body = await r.json();
    } catch (e) {
      if (seq !== this.#seq) return;
      const [text, hint] = searchMessage(e, T);
      this.foot.replaceChildren(el("div", { class: "error sr-error", role: "alert" }, text, hint ? el("div", { class: "error-hint" }, hint) : null));
      return;
    }
    if (seq !== this.#seq) return;
    const hits = Array.isArray(body?.hits) ? body.hits : [];
    for (const h of hits) this.list.append(this.hit(hitView(h)));
    this.#count += hits.length;
    this.#next = hits.length ? nextMarker(r.headers) : null;
    this.status.replaceChildren(...this.summary(body));
    // what the answer warns about (types left out, the index being built), so that few or no hits
    // do not read as "nothing there"
    this.notes.replaceChildren(...searchNotes(body).map(([key, args]) => el("li", {}, fill(T(key), args))));
    this.foot.replaceChildren(this.#next ? el("fluent-button", { size: "small", class: "sr-more", onclick: () => this.more() }, T("More results")) : "");
  }

  /** The line above the list: how many objects match, or that none does; a note while the index is built. */
  summary(body) {
    const T = this.t, out = [];
    if (!this.#count) out.push(el("span", { class: "empty" }, fill(T("No results for “{q}”."), { q: this.#q })));
    else if (body?.totalAtLeast != null) out.push(fill(T("More than {n} results"), { n: body.totalAtLeast }));
    else if (body?.total === 1) out.push(T("1 result"));
    else out.push(fill(T("{n} results"), { n: body?.total ?? this.#count }));
    return out;
  }

  /** One hit as a list entry; the title is a link to the object, which `open` reports to the frame. */
  hit(v) {
    const T = this.t;
    const icon = el("span", { class: "sr-icon", "aria-hidden": "true" });
    if (v.icon) icon.style?.setProperty("--sr-icon", `url("${this.iconBase}${v.icon}")`);
    else icon.setAttribute("class", "sr-icon sr-icon-none");
    const title = el("a", { class: "sr-title", href: v.href ?? "#", onclick: (ev) => { ev.preventDefault?.(); this.open(v); } }, v.title);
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

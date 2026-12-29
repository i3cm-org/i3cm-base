import { el } from "../lib/dom.js";
import { versionList, diffStates, changeCount, showValue } from "../lib/versions.js";

import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
let instances = 0;
const T_VALUE = new Set(["own", "implied"]);
/** What changed in a version (`kinds` of the list), as shown. */
const KIND = { created: "created", state: "deleted or restored", frozen: "frozen", attributes: "attributes", type: "types", content: "content", text: "texts", reference: "references", hidden: "not visible to you", seat: "seat changed", part: "a part changed", migration: "changed by the system" };
// the first version may name `state` beside `created` (its first row of state comes in the same
// order): nothing was deleted or restored, so it is not shown there
const shownKinds = (kinds) => { const ks = Array.isArray(kinds) ? kinds : []; return ks.includes("created") ? ks.filter((k) => k !== "state") : ks; };
const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));
const errLine = (e) => el("div", { class: "error" }, e?.message ?? String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null);

/**
 * <base-version-history>: the versions of one object (GET /v1/objects/{id}/versions) newest first,
 * with time, account and what changed (`kinds`: attributes, references, content, …; a version
 * whose changes the caller may not read shows as hidden). The server pages the list: "Load more"
 * shows more of the page read and then reads the next page (`I3cm-Next`). A version opens the object as it was then (GET /v1/objects/{id}?at=v);
 * two versions marked A and B are compared attribute by attribute (added, removed, changed;
 * "only changes" hides the rest). Properties: `api`, `t` (texts), `objectId` (set it last: it loads).
 * Choosing a version ("Show") dispatches `version-open` (detail `{ version }`, bubbles, composed);
 * with `selectOnly` (attribute `select-only`) that is all it does: the old state is neither opened
 * nor compared here, the comparison controls are left out, and open(), compare() and mark() do nothing.
 * Accounts are shown by display name where the caller may read them, else by id.
 */
export class BaseVersionHistory extends HTMLElement {
  t = T0;
  pageSize = 50;
  #id = null;
  #versions = null;
  #shown = 50;
  #names = new Map();
  #error = null;
  #view = null;       // {version, state} or {a, b, diff}
  #a = null; #b = null;
  #onlyChanges = true;
  #states = new Map();
  #loads = 0;             // counts loads of the list: a reload during more() keeps the focus where it is
  #seq = 0;               // a newer load, open or compare makes older answers void
  #uid = ++instances;     // radio groups per instance
  #current = null;        // the newest version: the current state
  #next = null;           // the server's next page (I3cm-Next), null at the end
  #selectOnly = false;
  #chosen = null;         // with selectOnly: the version chosen last

  static get observedAttributes() { return ["select-only"]; }
  attributeChangedCallback(name, _old, value) { if (name === "select-only") this.#setSelectOnly(value != null); }
  get selectOnly() { return this.#selectOnly; }
  set selectOnly(v) {
    if (v) this.setAttribute("select-only", ""); else this.removeAttribute?.("select-only");
    this.#setSelectOnly(!!v);
  }
  #setSelectOnly(v) { if (v === this.#selectOnly) return; this.#selectOnly = v; if (v) this.#view = null; if (this.#versions) this.render(); }

  /** Choose version `v`: dispatch `version-open`; without selectOnly also open it. */
  choose(v) {
    this.dispatchEvent(new CustomEvent("version-open", { detail: { version: v }, bubbles: true, composed: true }));
    if (this.#selectOnly) { this.#chosen = v; this.render(); return Promise.resolve(null); }
    return this.open(v);
  }

  set objectId(id) { this.#id = id; this.#versions = null; this.#view = null; this.#chosen = null; this.#a = this.#b = null; this.#current = null; this.#next = null; this.#states.clear(); this.load(); }
  get objectId() { return this.#id; }
  get view() { return this.#view; }

  async load() {
    const seq = ++this.#seq, id = this.#id;
    this.#loads++;
    this.#error = null; this.render();
    try {
      // every version the object had, newest first; the first page holds the current one
      const { list, next } = await this.#page(id, null);
      const vs = versionList(list);
      await this.#loadNames(vs.slice(0, this.pageSize));
      if (seq !== this.#seq) return;
      this.#current = vs[0]?.version ?? null;
      this.#versions = vs;
      this.#next = next;
      this.#shown = this.pageSize;
      // marked in advance: the newest version (B) and the one before it (A); compared on request
      if (vs.length > 1) { this.#a = vs[1].version; this.#b = vs[0].version; }
      else if (vs.length) this.#b = vs[0].version;
    } catch (e) { if (seq !== this.#seq) return; this.#error = e; this.#versions ??= []; }
    this.render();
  }

  /** One page of the list, newest first, and where the next one starts (null at the end). */
  async #page(id, after) {
    const r = await this.api(`/v1/objects/${encodeURIComponent(id)}/versions?newest=true${after != null ? `&after=${encodeURIComponent(after)}` : ""}`);
    const next = r.headers?.get?.("I3cm-Next") ?? null;
    return { list: await r.json(), next: next === "" ? null : next };
  }

  async #loadNames(vs) {
    const ids = [...new Set(vs.map((v) => v.account).filter((a) => a && !this.#names.has(a)))];
    // at most 200 ids per request; accounts that cannot be read keep their id (and are not asked again)
    for (let i = 0; i < ids.length; i += 200) {
      const chunk = ids.slice(i, i + 200);
      try {
        const r = await (await this.api("/v1/objects/batch", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ids: chunk }) })).json();
        for (const o of r.objects ?? []) this.#names.set(o.id, o.types?.[0]?.displayName || o.id);
      } catch { /* names are a courtesy */ }
      for (const a of chunk) if (!this.#names.has(a)) this.#names.set(a, a);
    }
  }

  async #state(v) {
    if (!this.#states.has(v)) this.#states.set(v, this.api(`/v1/objects/${encodeURIComponent(this.#id)}?at=${encodeURIComponent(v)}`).then((r) => r.json()).catch((e) => { this.#states.delete(v); throw e; }));
    return this.#states.get(v);
  }

  /** Show the object as it was at version `v` (with selectOnly: nothing, resolves to null). */
  async open(v) {
    if (this.#selectOnly) return null;
    const seq = ++this.#seq;
    this.#error = null;
    try { const state = await this.#state(v); if (seq !== this.#seq) return null; this.#view = { version: v, state }; }
    catch (e) { if (seq !== this.#seq) return null; this.#error = e; }
    this.render();
    return this.#view;
  }

  /** Mark `v` as side A (older) or B (newer) of the comparison. */
  mark(side, v) { if (this.#selectOnly) return; if (side === "a") this.#a = v; else this.#b = v; this.render(); }

  /** Compare A with B (or the given versions); the older one is always the left side. */
  async compare(a = this.#a, b = this.#b) {
    if (this.#selectOnly || a == null || b == null) return null;
    const [x, y] = a <= b ? [a, b] : [b, a];
    const seq = ++this.#seq;
    this.#a = x; this.#b = y; this.#error = null;
    try {
      const [sa, sb] = await Promise.all([this.#state(x), this.#state(y)]);
      if (seq !== this.#seq) return null;
      this.#view = { a: x, b: y, diff: diffStates(sa, sb) };
    } catch (e) { if (seq !== this.#seq) return null; this.#error = e; }
    this.render();
    return this.#view;
  }

  /** Show more versions: of the page read, then the next page of the server. */
  async more() {
    const id = this.#id, versions = this.#versions, loads = this.#loads;
    if (!versions || this.#loadingMore === id) return;
    this.#loadingMore = id; this.#error = null;
    if (this.#shown >= versions.length && this.#next != null) this.render();
    const before = Math.min(this.#shown, versions.length);
    try {
      if (this.#shown >= versions.length && this.#next != null) {
        const { list, next } = await this.#page(id, this.#next);
        // only another object (or a reload) makes the answer void (an open or compare meanwhile does not)
        if (id !== this.#id || versions !== this.#versions) { if (this.#loadingMore === id) this.#loadingMore = null; if (id === this.#id) this.render(); return; }
        const known = new Set(versions.map((v) => v.version));
        this.#versions = versionList([...versions, ...list.filter((v) => !known.has(v.version))]);
        this.#next = next;
      }
      this.#shown += this.pageSize;
      await this.#loadNames(this.#versions.slice(0, this.#shown));
      if (id !== this.#id) return;
    } catch (e) { if (id === this.#id) this.#error = e; }
    finally { if (this.#loadingMore === id) this.#loadingMore = null; }
    if (id !== this.#id) return;
    const same = loads === this.#loads;
    // the focus moves only if it is still on "Load more" (or was lost with it), not if the user went elsewhere
    const active = globalThis.document?.activeElement;
    const onMore = !active || active === globalThis.document?.body || (this.contains?.(active) && active.getAttribute?.("data-focus") === "more");
    this.render();
    // the focus goes to the first row shown now, so the new rows are read out from there
    const first = this.#versions?.[before]?.version;
    if (onMore && same && Number.isInteger(first)) this.querySelector?.(`[data-focus="show-${first}"]`)?.focus?.();
  }
  #loadingMore = null;    // the object whose next versions are being read

  render() {
    const active = globalThis.document?.activeElement;
    const focus = active && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    this.#render();
    if (focus) this.querySelector?.(`[data-focus="${CSS.escape(focus)}"]`)?.focus();
  }

  #render() {
    const t = this.t;
    if (this.#versions == null) return this.replaceChildren(this.#error ? errLine(this.#error) : el("fluent-spinner", { size: "tiny" }));
    const vs = this.#versions;
    const when = (s) => { if (!s) return ""; try { return new Date(s).toLocaleString(this.lang || undefined); } catch { return new Date(s).toLocaleString(); } };
    const who = (a) => (a ? this.#names.get(a) ?? a : "—");
    const radio = (side, v) => el("input", { type: "radio", name: `vh-${this.#uid}-${side}`, "data-focus": `${side}-${v.version}`, "aria-label": fill(t(side === "a" ? "Side A, version {v}" : "Side B, version {v}"), { v: v.version }), checked: (side === "a" ? this.#a : this.#b) === v.version, onchange: () => this.mark(side, v.version) });
    const sel = this.#selectOnly, shownV = sel ? this.#chosen : this.#view?.version;
    const list = el("table", { class: "vh-list" },
      el("thead", {}, el("tr", {}, ...[t("Version"), t("Time"), t("Account"), t("Changed"), ...(sel ? [] : ["A", "B"]), t("Action")].map((h) => el("th", { scope: "col" }, h)))),
      el("tbody", {}, vs.slice(0, this.#shown).map((v, i) => el("tr", { "data-version": v.version, class: shownV === v.version ? "vh-open" : "" },
        el("td", {}, String(v.version), v.version === this.#current ? ` (${t("current")})` : "", sel && shownV === v.version ? el("span", { class: "sr-only" }, ` ${t("(selected)")}`) : null),
        el("td", {}, when(v.at)), el("td", {}, who(v.account)),
        el("td", { class: "vh-kinds" }, shownKinds(v.kinds).map((k) => t(Object.hasOwn(KIND, k) ? KIND[k] : String(k))).join(", ")),
        sel ? null : el("td", {}, radio("a", v)), sel ? null : el("td", {}, radio("b", v)),
        el("td", {}, el("fluent-button", { size: "small", "data-focus": `show-${v.version}`, "aria-pressed": sel ? String(shownV === v.version) : null, "aria-label": sel ? fill(t("Show version {v}"), { v: v.version }) : null, onclick: () => this.#reveal(this.choose(v.version)) }, t("Show")), " ",
          !sel && v.previous != null ? el("fluent-button", { size: "small", "data-focus": `changes-${v.version}`, onclick: () => this.#reveal(this.compare(v.previous, v.version)) }, t("Changes")) : null)))));
    this.replaceChildren(el("div", { class: "vh" },
      vs.length ? el("div", { class: "vh-bar" },
        el("span", { class: "gv-info" }, fill(t("{n} versions"), { n: this.#next != null ? `${vs.length}+` : vs.length })),
        sel ? null : el("fluent-button", { size: "small", appearance: "primary", "data-focus": "compare", disabled: this.#a == null || this.#b == null || this.#a === this.#b, onclick: () => this.#reveal(this.compare()) }, t("Compare A with B")),
        sel ? null : el("label", {}, el("input", { type: "checkbox", "data-focus": "only", checked: this.#onlyChanges, onchange: (ev) => { this.#onlyChanges = !!ev.target.checked; this.render(); } }), " ", t("only changes"))) : this.#error ? null : el("p", { class: "empty" }, t("No versions.")),
      this.#error ? errLine(this.#error) : null,
      vs.length ? list : null,
      vs.length > this.#shown || this.#next != null ? el("fluent-button", { size: "small", "data-focus": "more", "aria-busy": this.#loadingMore === this.#id ? "true" : null, onclick: () => this.more() }, t("Load more")) : null,
      this.#view && !sel ? (this.#view.diff ? this.#renderDiff() : this.#renderState()) : null));
  }

  /** After a click: the focus goes to what was opened, so it is read out. */
  async #reveal(p) { if (await p) this.querySelector?.(".vh-view")?.focus?.(); }

  /** A value as shown: the kind of a type row ("own", "implied") in the frame's language. */
  #value(row, v) {
    if (row.group === "type" && T_VALUE.has(v)) return this.t(v);
    if (typeof v === "boolean") return this.t(v ? "yes" : "no");
    return showValue(v);
  }

  #renderState() {
    const t = this.t, { version, state } = this.#view;
    // system rows only where they say something: no empty text list, "deleted" only when deleted
    const rs = diffStates(null, state).filter((r) => r.group !== "system" || (r.after != null && r.after !== false && !(Array.isArray(r.after) && !r.after.length)));
    return el("section", { class: "panel vh-state vh-view", tabindex: "-1", "data-at": version },
      el("h3", {}, fill(t("State at version {v}"), { v: version }), state.deleted ? ` — ${t("deleted")}` : ""),
      el("table", {}, el("thead", {}, el("tr", {}, el("th", { scope: "col" }, t("Type")), el("th", { scope: "col" }, t("Attribute")), el("th", { scope: "col" }, t("Value")))),
        el("tbody", {}, rs.map((r) => el("tr", {}, el("td", {}, r.group === "system" ? "" : r.type ?? ""), el("td", {}, r.group === "type" ? t("type") : r.label), el("td", {}, this.#value(r, r.after)))))));
  }

  #renderDiff() {
    const t = this.t, { a, b, diff } = this.#view;
    const c = changeCount(diff);
    const shown = this.#onlyChanges ? diff.filter((d) => d.kind !== "same") : diff;
    const mark = { added: "+", removed: "−", changed: "~", same: "" };
    return el("section", { class: "panel vh-diff vh-view", tabindex: "-1", "data-a": a, "data-b": b },
      el("h3", {}, fill(t("Version {a} → {b}"), { a, b })),
      el("p", { class: "gv-info" }, fill(t("{added} added, {removed} removed, {changed} changed"), c)),
      shown.length ? el("table", {}, el("thead", {}, el("tr", {}, ...["", t("Type"), t("Attribute"), fill(t("Version {v}"), { v: a }), fill(t("Version {v}"), { v: b })].map((h) => el("th", { scope: "col" }, h)))),
        el("tbody", {}, shown.map((d) => el("tr", { class: `vh-${d.kind}`, "data-kind": d.kind, "data-key": d.key },
          el("td", { class: "vh-mark", "aria-label": t(d.kind) }, mark[d.kind]), el("td", {}, d.group === "system" ? "" : d.type ?? ""),
          el("td", {}, d.group === "type" ? t("type") : d.label), el("td", { class: "vh-before" }, this.#value(d, d.before)), el("td", { class: "vh-after" }, this.#value(d, d.after))))))
        : el("p", { class: "empty" }, t("No differences.")));
  }
}
customElements.define("base-version-history", BaseVersionHistory);

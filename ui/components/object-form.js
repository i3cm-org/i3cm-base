import { el } from "../lib/dom.js";
import { ApiError } from "../lib/api-error.js";
import { fieldsOf, toInput, fromInput, valuesOf, buildOrder, errorsByField, merge, same } from "../lib/forms.js";

const T0 = (s) => s;
const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));
const uuid = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
const json = { "Content-Type": "application/json" };
const PICK_PAGE = 50;

/**
 * <base-object-form>: create or edit an object with a form built from its type definitions.
 *   api, t, lang   from the frame
 *   edit(id)       load the object, its types (GET /v1/types/{t}) and the targets of its references
 *   create({ types, room })   an empty form for new objects of these types in that room
 * "Check" sends the order as a dry run, "Save" for real (with the version read as expected version
 * and an Idempotency-Key). Errors appear at their fields. When someone else saved meanwhile
 * (version.changed), the form merges: their changes come in, mine stay, fields both changed are
 * listed to decide. A lock (POST /v1/locks) can be taken while editing; it is presented and
 * released with the save. Events: `saved` (detail: the order's answer and the object id),
 * `i3cm-changed` (the frame shows the object again), `cancel`.
 */
export class BaseObjectForm extends HTMLElement {
  t = T0;
  #mode = null;          // "create" | "edit"
  #id = null; #version = null; #room = null; #types = [];
  #fields = [];
  #original = {};        // attribute values read (edit)
  #raw = {};             // form inputs by field key
  #refs = {};            // chosen target ids by ref key
  #links = {};           // targets read with link ids by ref key (edit)
  #names = new Map();    // displayName by object id
  #errors = { fields: {}, general: [] };
  #note = null;          // {kind: "ok"|"info"|"conflict"|"lock", ...}
  #lock = null;          // own lock {lock, expires}
  #foreignLocks = [];
  #busy = false;
  #picker = null;        // {key, target, items, after, filter, done}

  get mode() { return this.#mode; }
  get fields() { return this.#fields; }
  get errors() { return this.#errors; }
  get note() { return this.#note; }

  async #types_(types) {
    const defs = await Promise.all(types.map((t) => this.api(`/v1/types/${encodeURIComponent(t)}`).then((r) => r.json())));
    return defs.flatMap(fieldsOf);
  }

  /** Load an object for editing. */
  async edit(id) {
    this.#reset("edit"); this.#id = id; this.render();
    try {
      const obj = await (await this.api(`/v1/objects/${encodeURIComponent(id)}`)).json();
      // implied types come with another one; their attributes are still editable where readable
      this.#types = (obj.parts ?? []).map((p) => p.type);
      this.#fields = await this.#types_(this.#types);
      this.#apply(obj);
      await this.#loadLinks();
      await this.#loadLocks();
    } catch (e) { this.#errors = { fields: {}, general: [this.#msg(e)] }; }
    this.render();
    return this;
  }

  /** An empty form for a new object. */
  async create({ types, room }) {
    this.#reset("create"); this.#types = [...types]; this.#room = room; this.render();
    try {
      this.#fields = await this.#types_(this.#types);
      for (const f of this.#fields) if (f.kind === "attr") this.#raw[f.key] = toInput(f, null); else this.#refs[f.key] = [];
    } catch (e) { this.#errors = { fields: {}, general: [this.#msg(e)] }; }
    this.render();
    return this;
  }

  #reset(mode) {
    this.#mode = mode; this.#id = this.#version = this.#room = null; this.#types = []; this.#fields = [];
    this.#original = {}; this.#raw = {}; this.#refs = {}; this.#links = {}; this.#errors = { fields: {}, general: [] };
    this.#note = null; this.#picker = null; this.#foreignLocks = [];
  }

  /** Take an object state (read, or the current one after a conflict) as the base of the form. */
  #apply(obj) {
    this.#version = obj._version; this.#room = obj.room;
    this.#original = valuesOf(obj);
    for (const f of this.#fields) if (f.kind === "attr") this.#raw[f.key] = toInput(f, this.#original[f.key]);
  }

  async #loadLinks() {
    for (const f of this.#fields.filter((x) => x.kind === "ref")) {
      try {
        const list = await (await this.api(`/v1/objects/${encodeURIComponent(this.#id)}/ends/${encodeURIComponent(f.name)}?limit=200`)).json();
        this.#links[f.key] = list.map((s) => ({ id: s.id, link: s.link }));
        this.#refs[f.key] = list.map((s) => s.id);
        for (const s of list) this.#names.set(s.id, s.displayName || s.id);
      } catch { this.#links[f.key] = []; this.#refs[f.key] = []; }
    }
  }

  async #loadLocks() {
    try { this.#foreignLocks = ((await (await this.api(`/v1/objects/${encodeURIComponent(this.#id)}/locks`)).json()).locks ?? []).filter((l) => !l.mine); }
    catch { this.#foreignLocks = []; }
  }

  /** Set a form input (what typing does); `raw` as the widget holds it. */
  setValue(key, raw) { this.#raw[key] = raw; if (this.#errors.fields[key]) { delete this.#errors.fields[key]; this.render(); } }
  /** Set the chosen targets of a reference field. */
  setRefs(key, ids) { const f = this.#fields.find((x) => x.key === key); this.#refs[key] = f?.max === 1 ? ids.slice(-1) : [...new Set(ids)]; this.render(); }

  /** The values of the form, or `{errors}` when an input cannot be read. */
  values() {
    const values = {}, fields = {};
    for (const f of this.#fields.filter((x) => x.kind === "attr")) {
      const r = fromInput(f, this.#raw[f.key]);
      if (r.error) fields[f.key] = [this.t(r.error)];
      else values[f.key] = r.value;
    }
    return Object.keys(fields).length ? { errors: { fields, general: [] } } : { values };
  }

  #order() {
    const v = this.values();
    if (v.errors) return v;
    const locks = this.#lock ? [this.#lock.lock] : [];
    if (this.#mode === "create") return buildOrder({ mode: "create", room: this.#room, types: this.#types, values: v.values, refs: this.#refs, locks });
    // only attributes the form shows: values the object did not have and the form leaves empty are not sent
    const values = Object.fromEntries(Object.entries(v.values).filter(([k, x]) => !(x == null && this.#original[k] == null)));
    return buildOrder({ mode: "edit", id: this.#id, version: this.#version, original: this.#original, values, refs: this.#refs, links: this.#links, locks });
  }

  /** Check the order without writing (dry run): the same checks, hooks included. */
  check() { return this.#send(true); }
  /** Save. */
  save() { return this.#send(false); }

  async #send(dry) {
    if (this.#busy) return null;
    const o = this.#order();
    if (o.errors) { this.#errors = o.errors; this.#note = null; this.render(); return null; }
    if (!o.order.ops.length) { this.#note = { kind: "info", text: this.t("Nothing changed.") }; this.render(); return null; }
    this.#busy = true; this.#errors = { fields: {}, general: [] }; this.#note = null; this.render();
    let answer = null;
    try {
      const body = dry ? { ...o.order, dry_run: true } : o.order;
      answer = await (await this.api("/v1/orders", { method: "POST", headers: { ...json, ...(dry ? {} : { "Idempotency-Key": uuid() }) }, body: JSON.stringify(body) })).json();
      if (dry) this.#note = { kind: "ok", text: this.t("The check passed: saving would succeed now."), warnings: answer.warnings ?? [] };
      else {
        const id = this.#mode === "create" ? answer.created?.new : this.#id;
        if (this.#lock) this.#lock = null; // released with the order
        this.dispatchEvent(new CustomEvent("saved", { detail: { id, answer }, bubbles: true }));
        this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { id }, bubbles: true, composed: true }));
        if (this.#mode === "create") { this.#busy = false; await this.edit(id); this.#note = { kind: "ok", text: this.t("Created."), warnings: answer.warnings ?? [] }; this.render(); return answer; }
        await this.edit(this.#id);
        this.#note = { kind: "ok", text: this.t("Saved."), warnings: answer.warnings ?? [] };
      }
    } catch (e) { await this.#failed(e); }
    this.#busy = false;
    this.render();
    return answer;
  }

  async #failed(e) {
    if (e instanceof ApiError && e.error_id === "version.changed") {
      const hit = (e.params?.objects ?? []).find((x) => x.id === this.#id);
      let current = hit?.object ?? null;
      if (!current) try { current = await (await this.api(`/v1/objects/${encodeURIComponent(this.#id)}`)).json(); } catch {}
      const mine = this.values().values ?? {};
      const m = merge(this.#original, valuesOf(current), mine);
      if (current) {
        this.#apply(current);
        for (const f of this.#fields.filter((x) => x.kind === "attr")) this.#raw[f.key] = toInput(f, m.values[f.key]);
        await this.#loadLinks();
      }
      this.#note = { kind: "conflict", version: current?._version ?? e.params?.current, theirs: m.theirsChanged, conflicts: m.conflicts };
      return;
    }
    if (e instanceof ApiError && e.error_id === "lock.held") {
      this.#note = { kind: "lock", holder: e.params?.holder ?? null, expires: e.params?.expires ?? null, mine: !!this.#lock };
      return;
    }
    this.#errors = errorsByField(e);
    if (!Object.keys(this.#errors.fields).length && !this.#errors.general.length) this.#errors.general.push(this.#msg(e));
  }

  /** After a conflict: take their value for a field (mine stays otherwise). */
  takeTheirs(key) {
    const f = this.#fields.find((x) => x.key === key);
    if (f) this.#raw[key] = toInput(f, this.#original[key]);
    if (this.#note?.kind === "conflict") this.#note.conflicts = this.#note.conflicts.filter((c) => c.key !== key);
    this.render();
  }
  keepMine(key) { if (this.#note?.kind === "conflict") this.#note.conflicts = this.#note.conflicts.filter((c) => c.key !== key); this.render(); }

  /** Lock the object while editing (others cannot write until it is released or expires). */
  async lock(ttl = 600) {
    try {
      this.#lock = await (await this.api("/v1/locks", { method: "POST", headers: json, body: JSON.stringify({ objects: [this.#id], mode: "write", ttl }) })).json();
      this.#note = { kind: "info", text: fill(this.t("Locked for you until {time}."), { time: this.#time(this.#lock.expires) }) };
    } catch (e) { await this.#failed(e); }
    this.render();
    return this.#lock;
  }
  async unlock() {
    if (!this.#lock) return;
    try { await this.api(`/v1/locks/${encodeURIComponent(this.#lock.lock)}`, { method: "DELETE" }); } catch {}
    this.#lock = null; this.#note = null; this.render();
  }
  async cancel() { await this.unlock(); this.dispatchEvent(new CustomEvent("cancel", { bubbles: true })); }

  // ---- reference picker ----
  async openPicker(key) {
    const f = this.#fields.find((x) => x.key === key);
    if (!f) return;
    this.#picker = { key, target: f.target, items: [], after: null, filter: "", done: false };
    if (f.target !== "*") await this.morePicker();
    this.render();
  }
  async morePicker() {
    const p = this.#picker;
    if (!p || p.done) return;
    try {
      const qs = new URLSearchParams({ limit: String(PICK_PAGE), ...(p.after ? { after: p.after } : {}) });
      const page = await (await this.api(`/v1/types/${encodeURIComponent(p.target)}/objects?${qs}`)).json();
      for (const s of page) this.#names.set(s.id, s.displayName || s.id);
      p.items.push(...page);
      p.after = page.at(-1)?.id ?? p.after;
      p.done = page.length < PICK_PAGE;
    } catch (e) { p.error = this.#msg(e); p.done = true; }
    this.render();
  }
  closePicker() { this.#picker = null; this.render(); }

  #msg(e) { return e?.hint ? `${e.message} — ${e.hint}` : e?.message ?? String(e); }
  #time(s) { return s ? new Date(s).toLocaleString(this.lang || undefined) : "—"; }

  // ---- rendering ----
  render() {
    const active = globalThis.document?.activeElement;
    const focus = active && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    this.#render();
    if (focus) this.querySelector?.(`[data-focus="${CSS.escape(focus)}"]`)?.focus();
  }

  #render() {
    const t = this.t;
    if (!this.#mode) return this.replaceChildren();
    const groups = [...new Set(this.#fields.map((f) => f.type))];
    this.replaceChildren(el("form", { class: "of", "aria-busy": this.#busy ? "true" : "false", novalidate: true, onsubmit: (ev) => { ev.preventDefault(); this.save(); } },
      el("h3", {}, this.#mode === "create" ? fill(t("New {types}"), { types: this.#types.join(" + ") }) : t("Edit")),
      this.#mode === "edit" && this.#version != null ? el("p", { class: "gv-info" }, fill(t("Version {v} as read"), { v: this.#version })) : null,
      this.#foreignLocks.length ? el("p", { class: "of-lock-info", role: "status" }, this.#foreignLocks.map((l) => fill(t(l.scope === "content" ? "Being edited in an online office until {time} (attributes stay writable)." : "Locked by someone else until {time}."), { time: this.#time(l.expires) })).join(" ")) : null,
      this.#renderNote(),
      this.#errors.general.length ? el("div", { class: "error", role: "alert" }, this.#errors.general.map((m) => el("div", {}, m))) : null,
      ...groups.map((g) => el("fieldset", { class: "of-group" }, el("legend", {}, g), ...this.#fields.filter((f) => f.type === g).map((f) => this.#renderField(f)))),
      el("div", { class: "of-bar" },
        el("fluent-button", { appearance: "primary", type: "submit", "data-focus": "save", disabled: this.#busy }, this.#mode === "create" ? t("Create") : t("Save")),
        el("fluent-button", { "data-focus": "check", disabled: this.#busy, onclick: () => this.check() }, t("Check")),
        this.#mode === "edit" ? (this.#lock
          ? el("fluent-button", { "data-focus": "unlock", onclick: () => this.unlock() }, t("Release lock"))
          : el("fluent-button", { "data-focus": "lock", disabled: this.#busy, onclick: () => this.lock() }, t("Lock while editing"))) : null,
        el("fluent-button", { appearance: "subtle", onclick: () => this.cancel() }, t("Cancel")))));
  }

  #renderNote() {
    const t = this.t, n = this.#note;
    if (!n) return null;
    if (n.kind === "ok" || n.kind === "info")
      return el("div", { class: `of-note of-${n.kind}`, role: "status" }, n.text, ...(n.warnings ?? []).map((w) => el("div", { class: "error-hint" }, typeof w === "string" ? w : w.description ?? w.error_id ?? JSON.stringify(w))));
    if (n.kind === "lock")
      return el("div", { class: "of-note of-conflict", role: "alert" }, n.mine ? t("The lock was not presented or has expired. Lock again and save.")
        : fill(t("Someone else holds a lock on this object until {time}. Saving is possible after that."), { time: this.#time(n.expires) }));
    // conflict
    const label = (k) => this.#fields.find((f) => f.key === k)?.name ?? k;
    return el("div", { class: "of-note of-conflict", role: "alert" },
      el("strong", {}, fill(t("Someone else saved this object meanwhile (now version {v})."), { v: n.version ?? "?" })), " ",
      t("Their changes are in the form; your changes are kept. Check and save again."),
      n.theirs.length ? el("div", {}, `${t("Changed by them")}: `, n.theirs.map(label).join(", ")) : null,
      n.conflicts.length ? el("div", {}, el("p", {}, t("Both changed these fields; decide which value counts:")),
        el("table", { class: "of-conflicts" }, el("thead", {}, el("tr", {}, ...[t("Field"), t("Theirs"), t("Yours"), ""].map((h) => el("th", {}, h)))),
          el("tbody", {}, n.conflicts.map((c) => el("tr", { "data-conflict": c.key },
            el("td", {}, label(c.key)), el("td", {}, show(c.theirs)), el("td", {}, show(c.mine)),
            el("td", {}, el("fluent-button", { size: "small", onclick: () => this.takeTheirs(c.key) }, t("Take theirs")), " ",
              el("fluent-button", { size: "small", onclick: () => this.keepMine(c.key) }, t("Keep mine")))))))) : null);
  }

  #renderField(f) {
    const t = this.t;
    const id = `of-${f.key}`.replace(/[^\w-]/g, "_");
    const errs = this.#errors.fields[f.key] ?? [];
    const changed = f.kind === "attr" && this.#mode === "edit" && (() => { const r = fromInput(f, this.#raw[f.key]); return !r.error && !same(r.value, this.#original[f.key]); })();
    const input = f.kind === "ref" ? this.#renderRef(f, id) : this.#renderInput(f, id, errs.length > 0);
    return el("div", { class: `of-field${errs.length ? " of-invalid" : ""}${changed ? " of-changed" : ""}`, "data-field": f.key },
      el("label", { for: id }, f.name, f.required ? el("span", { class: "of-req", "aria-label": t("required") }, " *") : null,
        f.kind === "ref" ? el("span", { class: "gv-info" }, ` → ${f.target}${f.max === 1 ? "" : " …"}`) : null),
      input,
      errs.length ? el("div", { class: "error", id: `${id}-err`, role: "alert" }, errs.join(" · ")) : null);
  }

  #renderInput(f, id, invalid) {
    const t = this.t, raw = this.#raw[f.key];
    const common = { id, "data-focus": f.key, "aria-invalid": invalid ? "true" : null, "aria-describedby": invalid ? `${id}-err` : null, class: "of-input" };
    const on = (get) => ({ oninput: (ev) => this.setValue(f.key, get(ev.target)), onchange: (ev) => this.setValue(f.key, get(ev.target)) });
    switch (f.widget) {
      case "checkbox": return el("input", { ...common, type: "checkbox", checked: !!raw, ...on((x) => x.checked) });
      case "select": return el("select", { ...common, ...on((x) => x.value) }, el("option", { value: "" }, "—"),
        (f.vt.values ?? []).map((v) => el("option", { value: v, selected: raw === v }, v)));
      case "textarea": case "json": case "lines": {
        const ta = el("textarea", { ...common, rows: f.widget === "textarea" ? 5 : 3, ...on((x) => x.value) });
        ta.value = raw ?? ""; ta.textContent = raw ?? "";
        return el("div", {}, ta, f.widget === "lines" ? el("div", { class: "gv-info" }, t("one value per line")) : f.vt?.formats ? el("div", { class: "gv-info" }, f.vt.formats.join(", ")) : null);
      }
      case "money": {
        const v = raw ?? { amount: "", currency: "" };
        return el("span", { class: "of-money" },
          el("input", { ...common, inputmode: "decimal", value: v.amount, placeholder: "0.00", ...on((x) => ({ ...(this.#raw[f.key] ?? {}), amount: x.value })) }),
          el("input", { class: "of-input of-currency", "data-focus": `${f.key}#cur`, "aria-label": `${f.name} ${t("currency")}`, value: v.currency, placeholder: "EUR", maxlength: "3", ...on((x) => ({ ...(this.#raw[f.key] ?? {}), currency: x.value })) }));
      }
      default: {
        const type = { date: "date", datetime: "datetime-local", time: "time", number: "text" }[f.widget] ?? "text";
        const hint = { duration: "P1D, PT2H", recurrence: "FREQ=WEEKLY;BYDAY=MO", decimal: f.vt?.scale != null ? `0.${"0".repeat(f.vt.scale)}` : null, formatted: f.vt?.format }[f.vt?.kind] ?? null;
        return el("input", { ...common, type, value: raw ?? "", placeholder: hint, inputmode: f.widget === "number" ? "decimal" : null, ...on((x) => x.value) });
      }
    }
  }

  #renderRef(f, id) {
    const t = this.t, chosen = this.#refs[f.key] ?? [];
    const p = this.#picker?.key === f.key ? this.#picker : null;
    const filterIn = el("input", { class: "of-input", "data-focus": `${f.key}#filter`, placeholder: f.target === "*" ? t("object id") : t("filter loaded entries"), value: p?.filter ?? "",
      oninput: (ev) => { if (this.#picker) { this.#picker.filter = ev.target.value; this.render(); } } });
    const items = p ? p.items.filter((s) => !p.filter || (s.displayName ?? "").toLowerCase().includes(p.filter.toLowerCase()) || s.id.startsWith(p.filter)) : [];
    return el("div", { class: "of-ref", id },
      el("ul", { class: "of-chosen" }, chosen.map((x) => el("li", {}, this.#names.get(x) ?? x, " ",
        el("button", { type: "button", class: "of-x", "aria-label": fill(t("Remove {name}"), { name: this.#names.get(x) ?? x }), onclick: () => this.setRefs(f.key, chosen.filter((y) => y !== x)) }, "×")))),
      p ? el("div", { class: "of-picker" },
        filterIn,
        f.target === "*" ? el("fluent-button", { size: "small", onclick: () => { const v = (p.filter ?? "").trim(); if (/^[0-9a-f-]{36}$/i.test(v)) this.setRefs(f.key, [...chosen, v]); } }, t("Add")) : null,
        p.error ? el("div", { class: "error" }, p.error) : null,
        el("ul", { class: "of-options", role: "listbox", "aria-label": f.name }, items.map((s) => el("li", { role: "option", tabindex: "0", "aria-selected": chosen.includes(s.id) ? "true" : "false",
          onclick: () => this.setRefs(f.key, [...chosen, s.id]), onkeydown: (ev) => { if (ev.key === "Enter") this.setRefs(f.key, [...chosen, s.id]); } }, s.displayName || s.id))),
        el("div", { class: "of-bar" }, !p.done && f.target !== "*" ? el("fluent-button", { size: "small", onclick: () => this.morePicker() }, t("Load more")) : null,
          el("fluent-button", { size: "small", onclick: () => this.closePicker() }, t("Done"))))
        : el("fluent-button", { size: "small", "data-focus": `${f.key}#pick`, onclick: () => this.openPicker(f.key) }, chosen.length && f.max === 1 ? t("Change…") : t("Choose…")));
  }
}

function show(v) {
  if (v == null) return "∅";
  if (typeof v === "object") return v.amount != null && v.currency ? `${v.amount} ${v.currency}` : v.content ?? JSON.stringify(v);
  return String(v);
}

customElements.define("base-object-form", BaseObjectForm);

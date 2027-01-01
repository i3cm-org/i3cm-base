import { el } from "../lib/dom.js";
import { ApiError } from "../lib/api-error.js";
import { fieldsOf, toInput, fromInput, valuesOf, buildOrder, errorsByField, merge, mergeRefs, same } from "../lib/forms.js";
import { listSearch, slotParams, aborted } from "../lib/search-slot.js";
import { derivedNote } from "../lib/seats.js";
import "./search-slot.js";
import { protectedRefusal } from "./room-protect.js";

import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));
const uuid = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
const json = { "Content-Type": "application/json" };
const PICK_PAGE = 50;
const ENDS_PAGE = 200, ENDS_MAX = 2000;   // ENDS_MAX a multiple of ENDS_PAGE: pages end at it
/** Marks the reference fields a read of the links cut (a hidden key of its result). */
const CUT = Symbol("cut");
const fieldId = (key) => `of-${key}`.replace(/[^\w-]/g, "_");

/**
 * <base-object-form>: create or edit an object with a form built from its type definitions.
 *   api, t, lang   from the frame
 *   edit(id)       load the object, its types and their ancestors (GET /v1/types/{t}) and the targets
 *                  of its references
 *   create({ types, room })   an empty form for a new object of these types (with their ancestors)
 * "Check" sends the order as a dry run, "Save" for real (with the version read as expected version
 * and an Idempotency-Key kept while the order stays the same). Only what changed is sent; a value
 * the form shows unchanged keeps the value the object has. Errors appear at their fields, errors
 * for anything the form does not show above it. When someone else saved meanwhile
 * (version.changed), the form merges attributes and links: their changes come in, mine stay, and
 * what both changed differently is listed to decide. A lock (POST /v1/locks) can be taken while
 * editing; it goes with the save and is released when the form is saved, cancelled or removed.
 * Attributes of implied types are shown read-only. Fields derived from seats (`derived` in the
 * type) are shown read-only one by one, never sent and left out of a new object; with the seat
 * titles of the object's rooms (`seatTitles`, "kind/seat" → title, set by the frame) they say
 * "through seat {title}", a button that fires `seats-show`. Events: `saved` (detail: { id, answer }),
 * `i3cm-changed` (the frame shows the object again), `cancel`, `seats-show`.
 */
export class BaseObjectForm extends HTMLElement {
  t = T0;
  /** "kind/seat" → title of the seats of the object's rooms (a Map), for derived fields. */
  seatTitles = null;
  #gen = 0;              // a newer edit/create makes older loads void
  #mode = null;          // "create" | "edit"
  #id = null; #version = null; #room = null; #types = [];
  #fields = [];
  #readonly = new Set(); // types the object carries implied (and what only they extend): shown, not edited
  #extends = new Map();  // type → the type it extends
  #original = {};        // attribute values read (edit)
  #raw = {};             // form inputs by field key
  #format = {};          // chosen text format by field key
  #refs = {};            // chosen target ids by ref key
  #links = {};           // targets read with link ids by ref key (edit)
  #truncated = new Set();// ref keys with more targets than the form read
  #names = new Map();    // displayName by object id
  #errors = { fields: {}, general: [] };
  #refusal = null;       // the link to the protecting room under a refusal `room.protected` (kept while shown)
  #note = null;          // {kind: "ok"|"info"|"conflict"|"lock", ...}
  #lock = null;          // own lock {lock, expires}
  #foreignLocks = [];
  #busy = false;
  #loading = false;
  #idem = null;          // {body, key}: the key is kept while the same order is sent again
  #picker = null;        // {key, target, items, after, filter, done, text, slot}: `slot` searches on the server

  get mode() { return this.#mode; }
  get fields() { return this.#fields; }
  get errors() { return this.#errors; }
  get note() { return this.#note; }
  get lockId() { return this.#lock?.lock ?? null; }

  disconnectedCallback() {
    // a form that goes away (another node, a reload of the view) does not keep the object locked
    if (this.#lock) { const id = this.#lock.lock; this.#lock = null; this.api?.(`/v1/locks/${encodeURIComponent(id)}`, { method: "DELETE" }).catch(() => {}); }
  }

  /** The type definitions of these types and of everything they extend, as fields (once per type). */
  async #fieldsFor(types, gen) {
    const seen = new Set(), defs = [];
    let queue = [...types];
    while (queue.length) {
      const batch = queue.filter((t) => !seen.has(t));
      batch.forEach((t) => seen.add(t));
      if (!batch.length) break;
      const got = await Promise.all(batch.map((t) => this.api(`/v1/types/${encodeURIComponent(t)}`).then((r) => r.json())));
      if (gen !== this.#gen) return null;
      defs.push(...got);
      for (const d of got) if (d.type?.extends) this.#extends.set(d.type.name, d.type.extends);
      queue = got.map((d) => d.type?.extends).filter((x) => x && !seen.has(x));
    }
    const fields = [], keys = new Set();
    for (const f of defs.flatMap(fieldsOf)) if (!keys.has(f.key)) { keys.add(f.key); fields.push(f); }
    return fields;
  }

  /** Load an object for editing. */
  async edit(id) {
    const gen = this.#begin("edit");
    this.#id = id; this.render();
    try {
      const obj = await (await this.api(`/v1/objects/${encodeURIComponent(id)}`)).json();
      if (gen !== this.#gen) return this;
      this.#types = (obj.parts ?? []).map((p) => p.type);
      this.#readonly = new Set((obj.types ?? []).filter((t) => t.implied).map((t) => t.type));
      const fields = await this.#fieldsFor(this.#types, gen);
      if (!fields) return this;
      this.#fields = fields;
      // a type that only implied types extend is read-only too
      const own = (obj.types ?? []).filter((t) => !t.implied).map((t) => t.type);
      const reach = (t, acc = new Set()) => { for (let x = t; x && !acc.has(x); x = this.#extends.get(x)) acc.add(x); return acc; };
      const writable = new Set(own.flatMap((t) => [...reach(t)]));
      for (const t of [...this.#readonly]) for (const a of reach(t)) if (!writable.has(a)) this.#readonly.add(a);
      this.#apply(obj);
      const links = await this.#readLinks(id, gen);
      if (!links) return this;
      this.#setLinks(links);
      await this.#loadLocks(gen);
    } catch (e) { if (gen === this.#gen) this.#errors = { fields: {}, general: [this.#msg(e)] }; }
    if (gen === this.#gen) { this.#loading = false; this.render(); }
    return this;
  }

  /** An empty form for a new object. */
  async create({ types, room }) {
    const gen = this.#begin("create");
    this.#types = [...types]; this.#room = room; this.render();
    try {
      const fields = await this.#fieldsFor(this.#types, gen);
      if (!fields) return this;
      // a derived field is the kernel's to write: a new object has none
      this.#fields = fields.filter((f) => !f.derived);
      for (const f of this.#fields) if (f.kind === "attr") this.#raw[f.key] = toInput(f, null); else this.#refs[f.key] = [];
    } catch (e) { if (gen === this.#gen) this.#errors = { fields: {}, general: [this.#msg(e)] }; }
    if (gen === this.#gen) { this.#loading = false; this.render(); }
    return this;
  }

  #begin(mode) {
    const gen = ++this.#gen;
    this.#mode = mode; this.#id = this.#version = this.#room = null; this.#types = []; this.#fields = []; this.#readonly = new Set();
    this.#original = {}; this.#raw = {}; this.#format = {}; this.#refs = {}; this.#links = {}; this.#truncated = new Set();
    this.#errors = { fields: {}, general: [] }; this.#refusal = null; this.#note = null; this.#picker = null; this.#foreignLocks = []; this.#idem = null;
    this.#loading = true; this.#busy = false;
    return gen;
  }

  /** Take an object state (read, or the current one after a conflict) as the base of the form. */
  #apply(obj) {
    this.#version = obj._version; this.#room = obj.room;
    this.#original = valuesOf(obj);
    for (const f of this.#fields) if (f.kind === "attr") {
      this.#raw[f.key] = toInput(f, this.#original[f.key]);
      const v = this.#original[f.key];
      // the format of the state taken (after a conflict: theirs); mine is put back where my text stays
      if (f.widget === "textarea") { if (v && typeof v === "object" && v.format) this.#format[f.key] = v.format; else delete this.#format[f.key]; }
    }
  }

  /** The targets of every reference field, paged; `{ key: [{id, link}] }`, or null when outdated. */
  async #readLinks(id, gen) {
    const out = {};
    // which fields were cut: taken over together with the links (setLinks), not before
    const cut = new Set();
    Object.defineProperty(out, CUT, { value: cut });
    for (const f of this.#fields.filter((x) => x.kind === "ref")) {
      const list = [];
      // the server pages by links (unreadable ones counted, then left out): a short or empty page
      // is not the end, only a missing I3cm-Next is; at ENDS_MAX links the form stops reading
      for (let offset = 0; ;) {
        const r = await this.api(`/v1/objects/${encodeURIComponent(id)}/ends/${encodeURIComponent(f.name)}?limit=${ENDS_PAGE}&offset=${offset}`);
        const page = await r.json();
        if (gen !== this.#gen) return null;
        list.push(...page);
        const h = r.headers?.get?.("I3cm-Next");
        const next = /^\d+$/.test(h ?? "") ? Number(h) : NaN;
        if (!Number.isSafeInteger(next) || next <= offset) break;
        if (next >= ENDS_MAX) { cut.add(f.key); break; }
        offset = next;
      }
      for (const s of list) this.#names.set(s.id, s.displayName || s.id);
      out[f.key] = list.map((s) => ({ id: s.id, link: s.link }));
    }
    return out;
  }
  #setLinks(links) {
    this.#links = links;
    this.#truncated = links[CUT] ?? new Set();
    for (const [k, list] of Object.entries(links)) this.#refs[k] = list.map((x) => x.id);
  }

  async #loadLocks(gen) {
    try {
      const locks = ((await (await this.api(`/v1/objects/${encodeURIComponent(this.#id)}/locks`)).json()).locks ?? []).filter((l) => !l.mine);
      if (gen === this.#gen) this.#foreignLocks = locks;
    } catch { if (gen === this.#gen) this.#foreignLocks = []; }
  }

  /** Set a form input (what typing does); `raw` as the widget holds it. Does not rebuild the form. */
  setValue(key, raw) {
    this.#raw[key] = raw;
    if (this.#errors.fields[key]) {
      delete this.#errors.fields[key];
      // the error goes in place: the input keeps its caret and any composition
      const box = this.querySelector?.(`[data-field="${CSS.escape(key)}"]`);
      box?.classList?.remove("of-invalid");
      box?.querySelector?.(".error")?.remove();
      const input = box?.querySelector?.(".of-input");
      input?.removeAttribute?.("aria-invalid"); input?.removeAttribute?.("aria-describedby");
    }
  }
  /** Set the text format of a text field (when the type allows several). */
  setFormat(key, format) { this.#format[key] = format; }
  /** Set the chosen targets of a reference field. */
  setRefs(key, ids) { const f = this.#fields.find((x) => x.key === key); this.#refs[key] = f?.max === 1 ? ids.slice(-1) : [...new Set(ids)]; this.render(); }

  /** The values of the form, or `{errors}` when an input cannot be read. A value shown unchanged keeps the object's own. */
  values() {
    const values = {}, fields = {};
    for (const f of this.#fields.filter((x) => x.kind === "attr" && !x.derived && !this.#readonly.has(x.type))) {
      const orig = this.#original[f.key];
      const fmt = this.#format[f.key];
      const origFmt = orig && typeof orig === "object" ? orig.format : undefined;
      // a checkbox of a new object says what it shows (false is a value, not "nothing")
      const createBool = this.#mode === "create" && f.widget === "checkbox";
      if (!createBool && same(this.#raw[f.key], toInput(f, orig)) && (fmt === undefined || fmt === origFmt)) { values[f.key] = orig ?? null; continue; }
      const r = fromInput(fmt ? { ...f, format: fmt } : f, this.#raw[f.key]);
      if (r.error) fields[f.key] = [this.t(r.error)];
      else values[f.key] = r.value;
    }
    return Object.keys(fields).length ? { errors: { fields, general: [] } } : { values };
  }

  #order() {
    const v = this.values();
    if (v.errors) return v;
    const refs = Object.fromEntries(Object.entries(this.#refs).filter(([k]) => { const f = this.#fields.find((x) => x.key === k); return !f?.derived && !this.#readonly.has(f?.type); }));
    const locks = this.#lock ? [this.#lock.lock] : [];
    if (this.#mode === "create") return buildOrder({ mode: "create", room: this.#room, types: this.#types, values: v.values, refs, locks });
    // values the object did not have and the form leaves empty are not sent
    const values = Object.fromEntries(Object.entries(v.values).filter(([k, x]) => !(x == null && this.#original[k] == null)));
    return buildOrder({ mode: "edit", id: this.#id, version: this.#version, original: this.#original, values, refs, links: this.#links, locks });
  }

  /** Check the order without writing (dry run): the same checks, hooks included. */
  check() { return this.#send(true); }
  /** Save. */
  save() { return this.#send(false); }

  async #send(dry) {
    if (this.#loading || (this.#mode === "edit" && this.#version == null)) {
      this.#note = { kind: "info", text: this.t("The form is still loading.") }; this.render(); return null;
    }
    if (this.#busy) return null;
    const o = this.#order();
    if (o.errors) { this.#errors = o.errors; this.#refusal = null; this.#note = null; this.render(); this.focusFirst(); return null; }
    if (!o.order.ops.length) { this.#note = { kind: "info", text: this.t("Nothing changed.") }; this.render(); return null; }
    const gen = this.#gen, mode = this.#mode, savedId = this.#id;
    // the control that sent the order (Enter in a field, Save, Check): the disabled fieldsets take its focus
    const active = globalThis.document?.activeElement;
    const focusKey = active && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    this.#busy = true; this.#errors = { fields: {}, general: [] }; this.#refusal = null; this.#note = null; this.render();
    try { return await this.#sendIn(dry, o, gen, mode, savedId); }
    finally {
      if (gen === this.#gen && this.#busy) { this.#busy = false; this.render(); }
      if (gen === this.#gen && Object.keys(this.#errors.fields).length) this.focusFirst();
      // only when the order came from a control of the form (not from a call while the focus was elsewhere),
      // and only when the focus was not moved meanwhile (it is on nothing, the body or still that control)
      else if (gen === this.#gen && this.isConnected && focusKey != null && this.#focusFree(focusKey)) (this.querySelector?.(`[data-focus="${CSS.escape(focusKey)}"]`) ?? this.querySelector?.('[data-focus="save"]'))?.focus?.();
    }
  }

  /** The focus is on nothing, on the body or still on the control `key` (render keeps it there): giving it back takes it from no one. */
  #focusFree(key) {
    const now = globalThis.document?.activeElement;
    return !now || now === globalThis.document?.body || (!!this.contains?.(now) && now.getAttribute?.("data-focus") === key);
  }

  async #sendIn(dry, o, gen, mode, savedId) {
    let answer = null;
    try {
      const body = JSON.stringify(dry ? { ...o.order, dry_run: true } : o.order);
      // a repeat of the same order (after a lost answer) carries the same key and is not written twice
      if (!dry && this.#idem?.body !== body) this.#idem = { body, key: uuid() };
      answer = await (await this.api("/v1/orders", { method: "POST", headers: { ...json, ...(dry ? {} : { "Idempotency-Key": this.#idem.key }) }, body })).json();
      if (gen !== this.#gen) return answer;
      if (dry) this.#note = { kind: "ok", text: this.t("The check passed: saving would succeed now."), warnings: answer.warnings ?? [] };
      else {
        this.#idem = null;
        const id = mode === "create" ? answer.created?.new : savedId;
        // released with the order where the order wrote the object; released here in any case
        if (this.#lock) { const lk = this.#lock.lock; this.#lock = null; this.api(`/v1/locks/${encodeURIComponent(lk)}`, { method: "DELETE" }).catch(() => {}); }
        this.#busy = false;
        await this.edit(id);
        this.#note = { kind: "ok", text: this.t(mode === "create" ? "Created." : "Saved."), warnings: answer.warnings ?? [] };
        this.render();
        this.dispatchEvent(new CustomEvent("saved", { detail: { id, answer, mode }, bubbles: true }));
        this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { id }, bubbles: true, composed: true }));
        return answer;
      }
    } catch (e) {
      if (gen === this.#gen) {
        try { await this.#failed(e, gen); }
        catch (e2) { this.#errors = { fields: {}, general: [this.#msg(e), this.#msg(e2)] }; }
      }
    }
    return answer;
  }

  async #failed(e, gen) {
    if (e instanceof ApiError && e.error_id === "version.changed") {
      const hit = (e.params?.objects ?? []).find((x) => x.id === this.#id);
      let current = hit?.object ?? null;
      if (!current) try { current = await (await this.api(`/v1/objects/${encodeURIComponent(this.#id)}`)).json(); } catch {}
      if (gen !== this.#gen) return;
      if (!current) { this.#errors = { fields: {}, general: [this.t("Someone else saved this object meanwhile, and its current state cannot be read.")] }; return; }
      const read = this.values();
      // an input that cannot be read now would count as "no change" and be overwritten by theirs: stop
      if (read.errors) { this.#errors = { ...read.errors, general: [this.t("Someone else saved this object meanwhile. Correct the marked fields, then save again to merge.")] }; return; }
      const mine = read.values;
      const myFormats = { ...this.#format };
      const m = merge(this.#original, valuesOf(current), mine);
      // links: three-way per reference, from the links read, the current ones and the form
      const baseLinks = Object.fromEntries(Object.entries(this.#links).map(([k, l]) => [k, l.map((x) => x.id)]));
      const mineRefs = { ...this.#refs };
      // the current links first: if they cannot be read, the form stays as it was
      const links = await this.#readLinks(this.#id, gen);
      if (!links) return;
      this.#apply(current);
      for (const f of this.#fields.filter((x) => x.kind === "attr")) {
        this.#raw[f.key] = toInput(f, m.values[f.key]);
        // where my text stays, my format stays with it
        if (f.widget === "textarea" && !same(m.values[f.key], this.#original[f.key]) && myFormats[f.key]) this.#format[f.key] = myFormats[f.key];
      }
      this.#links = links; this.#truncated = links[CUT] ?? new Set();
      const refConflicts = [];
      for (const f of this.#fields.filter((x) => x.kind === "ref")) {
        const r = mergeRefs(baseLinks[f.key] ?? [], links[f.key]?.map((x) => x.id) ?? [], mineRefs[f.key] ?? [], f.max);
        this.#refs[f.key] = r.ids;
        if (r.conflict) refConflicts.push({ key: f.key, ...r.conflict });
        if (!same((baseLinks[f.key] ?? []).slice().sort(), (links[f.key] ?? []).map((x) => x.id).sort())) m.theirsChanged.push(f.key);
      }
      this.#note = { kind: "conflict", version: current._version ?? e.params?.current, theirs: m.theirsChanged, conflicts: [...m.conflicts, ...refConflicts] };
      return;
    }
    if (e instanceof ApiError && e.error_id === "lock.held") {
      // own: the holder is the signed-in account (a lock of this form, or of another tab of the same person)
      let me = null;
      try { me = (await (await this.api("/v1/me")).json()).id ?? null; } catch {}
      const holder = e.params?.holder ?? null;
      this.#note = { kind: "lock", holder, expires: e.params?.expires ?? null, own: holder && me ? holder === me : !!this.#lock };
      await this.#loadLocks(gen);
      return;
    }
    if (e instanceof ApiError && /^lock\.(unknown|expired|not_found)$/.test(e.error_id ?? "")) {
      this.#lock = null;
      this.#note = { kind: "lock", own: true, expired: true };
      return;
    }
    this.#errors = errorsByField(e, { known: new Set(this.#fields.map((f) => f.key)), id: this.#id });
    if (!Object.keys(this.#errors.fields).length && !this.#errors.general.length) this.#errors.general.push(this.#msg(e));
    this.#refusal = protectedRefusal(e, { api: this.api, t: this.t, lang: this.lang, self: this.#id });
  }

  /** After a conflict: take their value for a field (mine stays otherwise). */
  takeTheirs(key) {
    const f = this.#fields.find((x) => x.key === key);
    if (f?.kind === "attr") {
      this.#raw[key] = toInput(f, this.#original[key]);
      const v = this.#original[key];
      if (f.widget === "textarea") { if (v && typeof v === "object" && v.format) this.#format[key] = v.format; else delete this.#format[key]; }
    }
    if (f?.kind === "ref") this.#refs[key] = (this.#links[key] ?? []).map((x) => x.id);
    if (this.#note?.kind === "conflict") this.#note.conflicts = this.#note.conflicts.filter((c) => c.key !== key);
    this.render();
  }
  keepMine(key) { if (this.#note?.kind === "conflict") this.#note.conflicts = this.#note.conflicts.filter((c) => c.key !== key); this.render(); }

  /** Lock the object while editing (others cannot write until it is released or expires). */
  async lock(ttl = 600) {
    const gen = this.#gen;
    try {
      const l = await (await this.api("/v1/locks", { method: "POST", headers: json, body: JSON.stringify({ objects: [this.#id], mode: "write", ttl }) })).json();
      if (gen !== this.#gen) { this.api(`/v1/locks/${encodeURIComponent(l.lock)}`, { method: "DELETE" }).catch(() => {}); return null; }
      this.#lock = l;
      this.#note = { kind: "info", text: fill(this.t("Locked for you until {time}."), { time: this.#time(l.expires) }) };
    } catch (e) { if (gen === this.#gen) await this.#failed(e, gen); }
    this.render();
    return this.#lock;
  }
  async unlock() {
    if (!this.#lock) return;
    const id = this.#lock.lock;
    this.#lock = null; this.#note = null; this.render();
    try { await this.api(`/v1/locks/${encodeURIComponent(id)}`, { method: "DELETE" }); } catch {}
  }
  async cancel() { await this.unlock(); this.dispatchEvent(new CustomEvent("cancel", { bubbles: true })); }

  // ---- reference picker ----
  // Where the server's lists take the search slot (listSearch), the picker searches the target
  // type on the server (`q`, `prefix`) with a <base-search-slot>; otherwise it filters only what is
  // loaded, and says so ("filter loaded entries").
  async openPicker(key) {
    const f = this.#fields.find((x) => x.key === key);
    if (!f) return;
    const p = this.#picker = { key, target: f.target, items: [], after: null, filter: "", done: false, text: "", slot: null, seq: 0 };
    this.render();
    this.querySelector?.(`[data-focus="${CSS.escape(`${key}#filter`)}"]`)?.focus?.();
    if (f.target === "*") return;
    const probe = listSearch(this.api).then((ok) => {
      if (!ok || this.#picker !== p) return;
      p.slot = this.#pickerSlot(p);
      this.render();
      // what was typed into the filter meanwhile is searched now
      if (p.filter.trim()) p.slot.value = p.filter;
      p.filter = "";
    });
    await Promise.all([this.morePicker(), probe]);
  }
  #pickerSlot(p) {
    const s = document.createElement("base-search-slot");
    s.setAttribute("label", this.#fields.find((x) => x.key === p.key)?.name ?? "Search");
    s.t = this.t;
    s.input?.setAttribute("data-focus", `${p.key}#filter`);
    s.search = async (text, signal) => {
      p.text = text;
      return this.#pickerPage(p, true, signal, true);
    };
    s.addEventListener("clear", () => { if (this.#picker === p && p.text) { p.text = ""; this.#pickerPage(p, true); } });
    s.addEventListener("leave", () => this.closePicker());
    s.addEventListener("keydown", (ev) => {
      // keys of an input method that is still composing belong to it
      if (ev.isComposing || ev.keyCode === 229) return;
      if (ev.key === "ArrowDown") { ev.preventDefault?.(); this.querySelector?.(".of-options li")?.focus?.(); }
      // Escape on an empty slot closes the picker (its `leave`), and goes no further: a
      // surrounding dialog stays open (a text was already cleared by the slot itself)
      else if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); }
    });
    return s;
  }
  async morePicker() {
    const p = this.#picker;
    if (!p || p.done) return;
    await this.#pickerPage(p, false).catch(() => {});
  }
  /** One page of the target type (the search text `p.text`, if any); `fresh` starts it anew. For
   *  the slot (`forSlot`) it resolves to `{ items, more }` and rejects with its error (the slot's
   *  line tells it); otherwise an error shows in the picker and "Load more" stays to try again. */
  async #pickerPage(p, fresh, signal = null, forSlot = false) {
    const mine = ++p.seq;
    if (fresh) { p.items = []; p.after = null; p.done = false; p.error = null; }
    try {
      const qs = new URLSearchParams({ limit: String(PICK_PAGE), ...(p.after ? { after: p.after } : {}), ...slotParams(p.text) });
      const page = await (await this.api(`/v1/types/${encodeURIComponent(p.target)}/objects?${qs}`, signal ? { signal } : {})).json();
      if (this.#picker !== p || mine !== p.seq) return null;
      for (const s of page) this.#names.set(s.id, s.displayName || s.id);
      p.items.push(...page);
      p.after = page.at(-1)?.id ?? p.after;
      p.done = page.length < PICK_PAGE;
      p.error = null;
      this.render();
      // a further page of hits: the slot's line counts what is loaded now
      if (!forSlot && p.text && p.slot) p.slot.report({ n: p.items.length, more: !p.done });
      return { items: p.items, more: !p.done };
    } catch (e) {
      if (aborted(e) || this.#picker !== p || mine !== p.seq) return null;
      if (forSlot) { p.done = true; this.render(); throw e; }
      p.error = this.#msg(e);
      this.render();
      return null;
    }
  }
  closePicker() {
    const key = this.#picker?.key;
    this.#picker = null; this.render();
    if (key) this.querySelector?.(`[data-focus="${CSS.escape(`${key}#pick`)}"]`)?.focus?.();
  }

  /** Focus the first field with an error, else the first input (after opening the form). */
  focusFirst() {
    const target = this.querySelector?.(".of-invalid .of-input, .of-invalid [role=group]") ?? this.querySelector?.("fieldset:not([disabled]) .of-input");
    target?.focus?.();
  }

  #msg(e) { return e?.hint ? `${e.message} — ${e.hint}` : e?.message ?? String(e); }
  #time(s) { if (!s) return "—"; try { return new Date(s).toLocaleString(this.lang || undefined); } catch { return new Date(s).toLocaleString(); } }

  // ---- rendering ----
  render() {
    const active = globalThis.document?.activeElement;
    const focus = active && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    const caret = focus && typeof active.selectionStart === "number" ? [active.selectionStart, active.selectionEnd] : null;
    this.#render();
    if (focus) {
      const e = this.querySelector?.(`[data-focus="${CSS.escape(focus)}"]`);
      e?.focus?.();
      if (caret && e?.setSelectionRange) try { e.setSelectionRange(...caret); } catch {}
    }
  }

  #render() {
    const t = this.t;
    if (!this.#mode) return this.replaceChildren();
    const groups = [...new Set(this.#fields.map((f) => f.type))];
    const busy = this.#busy || this.#loading;
    this.replaceChildren(el("form", { class: "of", "aria-busy": busy ? "true" : "false", novalidate: true, onsubmit: (ev) => { ev.preventDefault(); this.save(); } },
      el("h3", {}, this.#mode === "create" ? fill(t("New {types}"), { types: this.#types.join(" + ") }) : t("Edit")),
      this.#mode === "edit" && this.#version != null ? el("p", { class: "gv-info" }, fill(t("Version {v} as read"), { v: this.#version })) : null,
      this.#loading ? el("fluent-spinner", { size: "tiny" }) : null,
      this.#foreignLocks.length ? el("p", { class: "of-lock-info", role: "status" }, this.#foreignLocks.map((l) => fill(t(l.scope === "content" ? "Being edited in an online office until {time} (attributes stay writable)." : "Locked by someone else until {time}."), { time: this.#time(l.expires) })).join(" ")) : null,
      this.#renderNote(),
      this.#errors.general.length ? el("div", { class: "error", role: "alert" }, this.#errors.general.map((m) => el("div", {}, m))) : null,
      this.#errors.general.length ? this.#refusal : null,
      ...groups.map((g) => el("fieldset", { class: "of-group", disabled: this.#readonly.has(g) || busy },
        el("legend", {}, g, this.#readonly.has(g) ? ` (${t("implied, read only")})` : ""),
        ...this.#fields.filter((f) => f.type === g).map((f) => this.#renderField(f)))),
      el("div", { class: "of-bar" },
        el("fluent-button", { appearance: "primary", type: "submit", "data-focus": "save", disabled: busy }, this.#mode === "create" ? t("Create") : t("Save")),
        el("fluent-button", { type: "button", "data-focus": "check", disabled: busy, onclick: () => this.check() }, t("Check")),
        this.#mode === "edit" ? (this.#lock
          ? el("fluent-button", { type: "button", "data-focus": "unlock", onclick: () => this.unlock() }, t("Release lock"))
          : el("fluent-button", { type: "button", "data-focus": "lock", disabled: busy, onclick: () => this.lock() }, t("Lock while editing"))) : null,
        el("fluent-button", { type: "button", appearance: "subtle", "data-focus": "cancel", onclick: () => this.cancel() }, t("Cancel")))));
  }

  #renderNote() {
    const t = this.t, n = this.#note;
    if (!n) return null;
    if (n.kind === "ok" || n.kind === "info")
      return el("div", { class: `of-note of-${n.kind}`, role: "status" }, n.text, ...(n.warnings ?? []).map((w) => el("div", { class: "error-hint" }, typeof w === "string" ? w : w.description ?? w.error_id ?? JSON.stringify(w))));
    if (n.kind === "lock")
      return el("div", { class: "of-note of-conflict", role: "alert" }, n.own ? t("The lock was not presented or has expired. Lock again and save.")
        : fill(t("Someone else holds a lock on this object until {time}. Saving is possible after that."), { time: this.#time(n.expires) }));
    // conflict
    const label = (k) => this.#fields.find((f) => f.key === k)?.name ?? k;
    const showRef = (ids) => (ids == null ? "∅" : [].concat(ids).map((x) => this.#names.get(x) ?? x).join(", "));
    return el("div", { class: "of-note of-conflict", role: "alert" },
      el("strong", {}, fill(t("Someone else saved this object meanwhile (now version {v})."), { v: n.version ?? "?" })), " ",
      t("Their changes are in the form; your changes are kept. Check and save again."),
      n.theirs.length ? el("div", {}, `${t("Changed by them")}: `, [...new Set(n.theirs)].map(label).join(", ")) : null,
      n.conflicts.length ? el("div", {}, el("p", {}, t("Both changed these fields; decide which value counts:")),
        el("table", { class: "of-conflicts" }, el("caption", { class: "sr-only" }, t("Conflicts")),
          el("thead", {}, el("tr", {}, ...[t("Field"), t("Theirs"), t("Yours"), t("Action")].map((h) => el("th", { scope: "col" }, h)))),
          el("tbody", {}, n.conflicts.map((c) => el("tr", { "data-conflict": c.key },
            el("td", {}, label(c.key)),
            el("td", {}, c.key.startsWith("ref:") ? showRef(c.theirs) : show(c.theirs)), el("td", {}, c.key.startsWith("ref:") ? showRef(c.mine) : show(c.mine)),
            el("td", {}, el("fluent-button", { type: "button", size: "small", onclick: () => this.takeTheirs(c.key) }, t("Take theirs")), " ",
              el("fluent-button", { type: "button", size: "small", onclick: () => this.keepMine(c.key) }, t("Keep mine")))))))) : null);
  }

  #renderField(f) {
    const t = this.t;
    const id = fieldId(f.key);
    const errs = this.#errors.fields[f.key] ?? [];
    const changed = f.kind === "attr" && this.#mode === "edit" && !same(this.#raw[f.key], toInput(f, this.#original[f.key]));
    if (f.derived) return this.#renderDerived(f, id, errs);
    const input = f.kind === "ref" ? this.#renderRef(f, id) : this.#renderInput(f, id, errs.length > 0);
    return el("div", { class: `of-field${errs.length ? " of-invalid" : ""}${changed ? " of-changed" : ""}`, "data-field": f.key },
      el("label", { id: `${id}-label`, for: f.kind === "ref" ? null : id }, f.name, f.required ? el("span", { class: "of-req", "aria-hidden": "true" }, " *") : null,
        f.kind === "ref" ? el("span", { class: "gv-info" }, ` → ${f.target}${f.max === 1 ? "" : " …"}`) : null),
      input,
      errs.length ? el("div", { class: "error", id: `${id}-err`, role: "alert" }, errs.join(" · ")) : null);
  }

  /** A field derived from seats: its value read-only (focusable, not disabled), where it comes from,
   *  and a refusal of the server for it (`attribute.derived`). A list shows its values one after another. */
  #renderDerived(f, id, errs = []) {
    const t = this.t;
    const value = f.kind === "ref" ? (this.#refs[f.key] ?? []).map((x) => this.#names.get(x) ?? x).join(", ")
      : [].concat(this.#original[f.key] ?? []).map(show).join(", ");
    const note = derivedNote(f, this.seatTitles, t);
    return el("div", { class: `of-field of-derived${errs.length ? " of-invalid" : ""}`, "data-field": f.key },
      el("label", { id: `${id}-label`, for: id }, f.name),
      el("input", { id, class: "of-input", readonly: true, "aria-readonly": "true", "aria-describedby": errs.length ? `${id}-note ${id}-err` : `${id}-note`, "data-focus": f.key, value }),
      el("div", { class: "gv-info", id: `${id}-note` }, t("read-only field"),
        note ? [" · ", el("button", { type: "button", class: "link", "data-focus": `${f.key}#seats`,
          onclick: () => this.dispatchEvent(new CustomEvent("seats-show", { detail: { kind: note.kind }, bubbles: true })) }, note.text)] : null),
      errs.length ? el("div", { class: "error", id: `${id}-err`, role: "alert" }, errs.join(" · ")) : null);
  }

  #renderInput(f, id, invalid) {
    const t = this.t, raw = this.#raw[f.key];
    const common = { id, "data-focus": f.key, "aria-invalid": invalid ? "true" : null, "aria-describedby": invalid ? `${id}-err` : null, "aria-required": f.required ? "true" : null, class: "of-input" };
    const on = (get) => ({ oninput: (ev) => this.setValue(f.key, get(ev.target)), onchange: (ev) => this.setValue(f.key, get(ev.target)) });
    switch (f.widget) {
      case "checkbox": return el("input", { ...common, type: "checkbox", checked: !!raw, ...on((x) => x.checked) });
      case "select": return el("select", { ...common, ...on((x) => x.value) }, el("option", { value: "" }, "—"),
        (f.vt.values ?? []).map((v) => el("option", { value: v, selected: raw === v }, v)));
      case "textarea": case "json": case "lines": {
        const ta = el("textarea", { ...common, rows: f.widget === "textarea" ? 5 : 3, ...on((x) => x.value) });
        ta.value = raw ?? ""; ta.textContent = raw ?? "";
        const formats = f.vt?.formats ?? [];
        const fmt = this.#format[f.key] ?? formats[0];
        return el("div", {}, ta,
          f.widget === "lines" ? el("div", { class: "gv-info" }, ["text", "money", "struct"].includes(f.vt?.kind) ? t("one JSON value per line") : t("one value per line"))
            : formats.length > 1 ? el("label", { class: "gv-info" }, `${t("Format")} `, el("select", { "data-focus": `${f.key}#format`, onchange: (ev) => this.setFormat(f.key, ev.target.value) }, formats.map((x) => el("option", { value: x, selected: x === fmt }, x))))
              : formats.length ? el("div", { class: "gv-info" }, formats[0]) : null);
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
        return el("input", { ...common, type, value: raw ?? "", placeholder: hint, inputmode: f.widget === "number" ? "decimal" : null, step: f.widget === "datetime" ? "1" : null, ...on((x) => x.value) });
      }
    }
  }

  #renderRef(f, id) {
    const t = this.t, chosen = this.#refs[f.key] ?? [];
    const p = this.#picker?.key === f.key ? this.#picker : null;
    const choose = (sid) => this.setRefs(f.key, [...chosen, sid]);
    const filterIn = el("input", { class: "of-input", "data-focus": `${f.key}#filter`, "aria-label": f.target === "*" ? t("object id") : t("filter loaded entries"),
      placeholder: f.target === "*" ? t("object id") : t("filter loaded entries"), value: p?.filter ?? "",
      oninput: (ev) => { if (this.#picker) { this.#picker.filter = ev.target.value; this.render(); } },
      onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault(); this.closePicker(); } else if (ev.key === "ArrowDown") { ev.preventDefault(); this.querySelector?.(".of-options li")?.focus?.(); } } });
    // with the slot the server searched; without it only what is loaded is filtered
    const items = p ? (p.slot ? p.items : p.items.filter((s) => !p.filter || (s.displayName ?? "").toLowerCase().includes(p.filter.toLowerCase()) || s.id.startsWith(p.filter))) : [];
    const keys = (ev, sid) => {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); choose(sid); }
      else if (ev.key === "ArrowDown") { ev.preventDefault(); ev.target.nextElementSibling?.focus(); }
      else if (ev.key === "ArrowUp") { ev.preventDefault(); ev.target.previousElementSibling?.focus(); }
      else if (ev.key === "Escape") { ev.preventDefault(); this.closePicker(); }
    };
    return el("div", { class: "of-ref", id, role: "group", "aria-labelledby": `${id}-label` },
      el("ul", { class: "of-chosen" }, chosen.map((x) => el("li", {}, this.#names.get(x) ?? x, " ",
        el("button", { type: "button", class: "of-x", "aria-label": fill(t("Remove {name}"), { name: this.#names.get(x) ?? x }), onclick: () => this.setRefs(f.key, chosen.filter((y) => y !== x)) }, "×")))),
      this.#truncated.has(f.key) ? el("div", { class: "error-hint" }, fill(t("Only the first {n} targets are shown and kept."), { n: ENDS_MAX })) : null,
      p ? el("div", { class: "of-picker" },
        p.slot ?? filterIn,
        f.target === "*" ? el("fluent-button", { type: "button", size: "small", onclick: () => { const v = (p.filter ?? "").trim(); if (/^[0-9a-f-]{36}$/i.test(v)) choose(v); } }, t("Add")) : null,
        p.error ? el("div", { class: "error" }, p.error) : null,
        el("ul", { class: "of-options", role: "listbox", "aria-label": f.name }, items.map((s) => el("li", { role: "option", tabindex: "0", "data-focus": `${f.key}#opt:${s.id}`, "aria-selected": chosen.includes(s.id) ? "true" : "false",
          onclick: () => choose(s.id), onkeydown: (ev) => keys(ev, s.id) }, s.displayName || s.id))),
        el("div", { class: "of-bar" }, !p.done && f.target !== "*" ? el("fluent-button", { type: "button", size: "small", onclick: () => this.morePicker() }, t("Load more")) : null,
          el("fluent-button", { type: "button", size: "small", onclick: () => this.closePicker() }, t("Done"))))
        : el("fluent-button", { type: "button", size: "small", "data-focus": `${f.key}#pick`, onclick: () => this.openPicker(f.key) }, chosen.length && f.max === 1 ? t("Change…") : t("Choose…")));
  }
}

function show(v) {
  if (v == null) return "∅";
  if (typeof v === "object") return v.amount != null && v.currency ? `${v.amount} ${v.currency}` : v.content ?? JSON.stringify(v);
  return String(v);
}

customElements.define("base-object-form", BaseObjectForm);

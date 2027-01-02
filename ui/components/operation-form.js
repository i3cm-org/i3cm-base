import { el } from "../lib/dom.js";
import { frameTexts } from "../lib/frame-texts.js";
import { describeFailure, NetworkError } from "../lib/failure.js";
import { confirmText } from "../lib/templates.js";
import { answerOf } from "../lib/action-result.js";
import {
  operationPath, parseSchema, readSchema, SchemaError, startValues, checkValues, operationBody, shownValues, clearedValues,
  errorDetail, errorField, fieldText,
} from "../lib/operation-form.js";
import "./principal-picker.js";
// the answer is shown by <base-action-result>, also for a form outside the frame
import "./action-result.js";

const uuid = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
// the module loads outside a browser too (it is exported through @i3cm/ui)
const Base = globalThis.HTMLElement ?? class {};
let seq = 0;
/** A failure of the form itself (no server asked): `error_id` says which. */
const formError = (id, message) => Object.assign(new Error(message), { error_id: id });

/**
 * <base-operation-form operation="mail:createMailbox" schema='[…]'>: a form that runs one
 * operation of a module (`POST /v1/modules/{ns}/ops/{op}`) with the parameters typed in.
 * Attributes: `operation` ("<ns>:<op>" or "<ns>/<op>"), `schema` (JSON, when the property is not
 * set), `submit-label` or `submit-label-key` (a key of the module's texts), `confirm` and
 * `data-confirm-label` (a question before sending, as for <base-action>), `dry-run-param` (a
 * boolean parameter: a second button "Dry run" sends it as true and shows the answer), `keep`
 * (the fields keep their values after success; without it they go back to `values` as set last
 * and the defaults).
 * Fields `{name, label|labelKey, kind, required?, default?, hint?|hintKey?, options?, multiple?,
 * refType?, include?}`, kinds text, textarea, number, boolean, enum, date, secret, principals, ref;
 * an unknown kind is an error of the schema (no fields are shown).
 * Only fields that are set are sent, booleans always. A secret is emptied after each answer of the
 * server to a real sending (not after a request whose end is unknown: no answer,
 * `idempotency.in_progress`, or a 502, 503 or 504 without an error id; not after a dry run) and
 * never read back in `values`. Each sending has its own Idempotency-Key; sending the same again
 * after a request whose end is unknown repeats it with the same key (dry runs keep keys of their
 * own).
 * Properties: `api`, `t` (the frame's texts), `mt` (the module's texts), `open` (id => void, for
 * "Open" in the answer), `save` (the download of the answer), `schema`, `values`; methods
 * `submit()`, `dryRun()`, `reset()`, `ask(question)` (boolean or Promise<boolean>). The body is
 * fixed before the question; while it is open the fields are locked, and `values =` and `reset()`
 * wait until it is answered. `reset()` also drops the key kept for a repeat. Connected without
 * `api`, and again whenever the attribute `operation` changes, the form fires
 * `i3cm-operation-form` (bubbling, composed): the frame answers by setting `api`, `t`, `mt` (of the
 * module of the operation), `open` and `save`; when module code set `api` itself, only `mt`. Events (bubbling): `done` {result}, `failed`
 * {error: {id, params, hint}} (with `dryRun: true` for a failed dry run), `dry-run` {result}.
 * The server checks the rights; the form asks nothing beforehand.
 */
export class BaseOperationForm extends Base {
  static get observedAttributes() { return ["schema", "operation", "submit-label", "submit-label-key", "dry-run-param"]; }
  #api = null;
  #t = frameTexts;
  #mt = null;
  #open = null;          // id => void: "Open" in the answer
  #save = null;          // (blob, name) => boolean: the download of the answer
  #schemaProp = null;    // the schema set as a property (goes before the attribute)
  #schema = [];
  #schemaError = null;   // the schema cannot be shown (not JSON, an unknown kind): the error
  #given = {};           // the values set last (the property `values`)
  #raw = {};             // the values of the fields, by name
  #errors = {};          // field name → its message
  #failure = null;       // the error of the last sending
  #refusal = null;       // the link to the protecting room under a refusal `room.protected`
  #result = null;        // { dryRun, answer }
  #busy = false;
  #asking = false;       // the question before sending is open
  #later = null;         // what waits for the question: `values =` and `reset()`
  // { what, key } per kind of sending: kept only for a repeat after a request whose end is unknown
  // (no answer, `idempotency.in_progress`, 502, 503 or 504)
  #idem = { submit: null, dry: null };
  #uid = `opf${++seq}`;
  #form = null; #fieldsBox = null; #bar = null; #alert = null; #roomLine = null; #out = null; #note = null; #view = null;
  #shown = {};           // what the live regions show: rebuilt only when it changed
  #rows = new Map();     // field name → { f, input, inputs, picker, err }
  /** The question before sending: true or false, or a Promise of it; the browser's confirm by
   *  default (a page may replace it). */
  ask = (q) => (typeof globalThis.confirm === "function" ? globalThis.confirm(q) : true);

  get api() { return this.#api; }
  set api(fn) {
    const next = typeof fn === "function" ? fn : null;
    if (next === this.#api) return;
    this.#api = next;
    for (const r of this.#rows.values()) if (r.picker) r.picker.api = this.#api;
    if (this.#view) this.#view.api = this.#api;
  }
  get t() { return this.#t; }
  // the message of a schema that cannot be shown is in the frame's language: read again
  set t(fn) {
    const next = typeof fn === "function" ? fn : frameTexts;
    if (next === this.#t) return;
    this.#t = next;
    if (this.#schemaError) this.#readSchema(); else this.#rebuild();
  }
  get mt() { return this.#mt; }
  set mt(fn) { const next = typeof fn === "function" ? fn : null; if (next === this.#mt) return; this.#mt = next; this.#rebuild(); }
  /** "Open" in the answer: called with the object id (the frame goes to the object). */
  get open() { return this.#open; }
  set open(fn) { this.#open = typeof fn === "function" ? fn : null; }
  /** The download of a file of the answer: `(blob, name) => boolean` (the frame's). */
  get save() { return this.#save; }
  set save(fn) { this.#save = typeof fn === "function" ? fn : null; if (this.#view && this.#save) this.#view.save = this.#save; }
  get operation() { return this.getAttribute("operation"); }
  get keep() { return this.hasAttribute("keep"); }
  get dryRunParam() { return this.getAttribute("dry-run-param") || null; }
  /** The fields, normalized. Set a list to replace the attribute `schema`; null goes back to it. */
  get schema() { return this.#schema.map((f) => ({ ...f })); }
  set schema(v) { this.#schemaProp = v == null ? null : v; this.#readSchema(); }
  /** The values of the fields (secrets left out); set to fill the form (missing fields take their default). */
  get values() { return shownValues(this.#schema, this.#raw); }
  set values(v) {
    // while the question before sending is open the fields stay as they were sent
    if (this.#asking) { (this.#later ??= []).push(() => { this.values = v; }); return; }
    this.#given = v && typeof v === "object" ? { ...v } : {};
    this.#raw = startValues(this.#schema, this.#given);
    this.#putAll();
  }

  connectedCallback() {
    if (!this.#form) this.#readSchema();
    // in a page or a snippet of the frame: the frame sets api and texts
    if (!this.#api) this.#request();
  }
  attributeChangedCallback(name, old, now) {
    if (!this.#form) return;
    if (name === "schema") { if (this.#schemaProp == null) this.#readSchema(); }
    // another operation: the texts of its module (the frame sets mt again)
    else if (name === "operation") { if (old !== now && this.isConnected) this.#request(); }
    else this.#rebuild();
  }
  #request() { this.dispatchEvent(new CustomEvent("i3cm-operation-form", { bubbles: true, composed: true })); }

  #T = (s) => this.#t(s);
  #readSchema() {
    let raw = this.#schemaProp;
    this.#schemaError = null;
    if (raw == null) {
      raw = parseSchema(this.getAttribute("schema"));
      if (raw === null) { this.#schemaError = formError("form.bad_schema", this.#T("The schema of this form is not JSON.")); raw = []; }
    }
    try { this.#schema = readSchema(raw); }
    catch (e) {
      if (!(e instanceof SchemaError)) throw e;
      this.#schemaError = formError("form.bad_schema", `${this.#T("The schema of this form names an unknown kind of field.")} (${e.field}: ${String(e.kind)})`);
      this.#schema = [];
    }
    if (this.#failure?.error_id === "form.bad_schema") this.#failure = null;
    this.#raw = startValues(this.#schema, this.#given);
    this.#errors = {};
    this.#rebuild();
  }

  /** Back to the start: the values set last (`values`) over the defaults, no errors, no answer; the
   *  same the form does after success without `keep`. */
  reset() {
    if (this.#asking) { (this.#later ??= []).push(() => this.reset()); return; }
    this.#raw = startValues(this.#schema, this.#given);
    this.#errors = {}; this.#failure = null; this.#refusal = null; this.#result = null; this.#idem = { submit: null, dry: null };
    this.#putAll();
    this.#sync();
  }

  /** Send a dry run (with `dry-run-param` true): nothing is written, the answer is shown. */
  dryRun() { return this.submit({ dryRun: true }); }

  /**
   * Send the operation. Resolves to true after success, false when nothing was sent or it failed.
   * Fields that are missing or malformed stop it before sending (the focus goes to the first); a
   * form without a usable schema, operation or `api` fails (`failed`) without sending.
   */
  async submit({ dryRun = false } = {}) {
    if (this.#busy || this.#asking) return false;
    if (dryRun && !this.dryRunParam) return false;
    const T = this.#T, schema = this.#schema;
    if (this.#schemaError) { await this.#fail(this.#schemaError, dryRun); return false; }
    let path;
    try { path = operationPath(this.operation); }
    catch { await this.#fail(formError("form.no_operation", T("This form names no operation.")), dryRun); return false; }
    if (typeof this.#api !== "function") { await this.#fail(formError("form.no_api", T("This form is not connected to the server.")), dryRun); return false; }
    const errs = checkValues(schema, this.#raw, T);
    if (Object.keys(errs).length) {
      this.#errors = errs; this.#failure = null; this.#refusal = null;
      this.#sync();
      this.#focusFirst();
      return false;
    }
    // the body as it is now: what the question asks about is what is sent
    const body = JSON.stringify(operationBody(schema, this.#raw, { dryRunParam: this.dryRunParam, dryRun }));
    if (!dryRun) {
      const q = confirmText(this.getAttribute("data-confirm-label"), this.getAttribute("confirm"), this.#mt);
      if (q) {
        // the question may be answered later (a dialog of the page): nothing else is sent meanwhile,
        // the fields are locked, `values =` and `reset()` wait for the answer
        this.#asking = true;
        this.#sync();
        let yes = false;
        try { yes = await this.ask(q); } catch { yes = false; }
        this.#asking = false;
        const later = this.#later ?? [];
        this.#later = null;
        this.#sync();
        for (const run of later) run();
        // no: the focus back on the button that asked (it was disabled while the question was open)
        if (!yes) { this.#button(dryRun ? "dry-run" : "submit")?.focus?.(); return false; }
      }
    }
    // a new key for each sending; the same only for sending the same again after its end was unknown.
    // A dry run has keys of its own: it does not take the key of a real sending waiting for a repeat
    const slot = dryRun ? "dry" : "submit", what = `${path}\n${body}`;
    const key = this.#idem[slot]?.what === what ? this.#idem[slot].key : uuid();
    this.#idem[slot] = { what, key };
    this.#busy = true; this.#errors = {}; this.#failure = null; this.#refusal = null; this.#result = null;
    this.#sync();
    let answer;
    try {
      const r = await this.#api(path, { method: "POST", headers: { "Content-Type": "application/json", "X-I3cm-Request": "1", "Idempotency-Key": key }, body });
      answer = answerOf(await r.text().catch(() => null));
    } catch (e) {
      // the end unknown: no answer, the same sending still running at the server
      // (`idempotency.in_progress`), or a gateway's 502, 503 or 504 (the sending may have run
      // behind it): it may be repeated (same key, the secret kept); any other answer refused it
      // (the secret of a real sending is emptied; a dry run keeps it)
      const pending = e instanceof NetworkError || e?.error_id === "idempotency.in_progress"
        || (!e?.error_id && [502, 503, 504].includes(e?.status));
      if (!pending) { this.#idem[slot] = null; if (!dryRun) this.#clearSecrets(); }
      this.#busy = false;
      await this.#fail(e, dryRun);
      return false;
    }
    this.#idem[slot] = null;
    this.#busy = false;
    if (!dryRun) { this.#raw = clearedValues(schema, this.#raw, this.keep, this.#given); this.#putAll(); }
    this.#result = { dryRun, answer };
    this.#sync();
    // the focus back on the button that sent (it was disabled while sending)
    this.#button(dryRun ? "dry-run" : "submit")?.focus?.();
    this.dispatchEvent(new CustomEvent(dryRun ? "dry-run" : "done", { detail: { result: answer }, bubbles: true, composed: true }));
    return true;
  }

  async #fail(e, dryRun = false) {
    this.#failure = e;
    const field = errorField(e, this.#schema);
    this.#errors = field ? { [field]: e.description || describeFailure(e, this.#T) } : {};
    this.#refusal = null;
    if (e?.error_id === "room.protected" && this.#api) {
      // loaded when needed: the module is loaded outside a browser too
      try {
        const { protectedRefusal } = await import("./room-protect.js");
        this.#refusal = protectedRefusal(e, { api: this.#api, t: this.#t, lang: globalThis.navigator?.language || "en" });
      } catch { this.#refusal = null; }
    }
    this.#sync();
    if (field) this.#focusFirst(); else this.#alert?.querySelector?.(".opf-failure")?.focus?.();
    this.dispatchEvent(new CustomEvent("failed", { detail: { ...errorDetail(e), ...(dryRun ? { dryRun: true } : {}) }, bubbles: true, composed: true }));
  }

  #button(key) { return [...(this.#bar?.children ?? [])].find((b) => typeof b === "object" && b.getAttribute("data-focus") === key) ?? null; }

  #clearSecrets() {
    for (const f of this.#schema) if (f.kind === "secret") { this.#raw[f.name] = ""; this.#put(f.name); }
  }

  #focusFirst() {
    const first = this.#schema.find((f) => this.#errors[f.name]);
    if (!first) return;
    const r = this.#rows.get(first.name);
    (r?.picker?.input ?? r?.input ?? r?.inputs?.[0])?.focus?.();
  }

  // ---- DOM ------------------------------------------------------------------------------------
  // unique by the position of the field; the name only makes it readable ("a.b" and "a_b" differ)
  #fieldId(name, i) { return `${this.#uid}-f${i}-${name.replace(/[^\w-]/g, "_")}`; }

  /** Build the form anew (the schema or the texts changed); the values stay. */
  #rebuild() {
    if (!this.isConnected && !this.#form) return;
    const T = this.#T, mt = this.#mt;
    this.#rows.clear();
    this.#alert = el("div", { class: "opf-alert", role: "alert" });
    // the link to a protecting room under a refusal: beside the message, not in its live region
    // (a link that comes later would say the refusal again)
    this.#roomLine = el("div", { class: "action-room" });
    this.#fieldsBox = el("div", { class: "opf-fields" }, this.#schema.map((f, i) => this.#field(f, i)));
    const submitLabel = fieldText(this.getAttribute("submit-label-key"), this.getAttribute("submit-label"), mt) || T("Run");
    // a schema that cannot be shown offers no button: there is nothing to send
    this.#bar = el("div", { class: "of-bar", hidden: !!this.#schemaError },
      el("fluent-button", { appearance: "primary", type: "submit", "data-focus": "submit" }, submitLabel),
      this.dryRunParam ? el("fluent-button", { type: "button", "data-focus": "dry-run", onclick: () => this.dryRun() }, T("Dry run")) : null);
    // the answer: its own live region (in <base-action-result>) beside the line that says "Sending…"
    // or "Dry run"; no live region around them (one inside another is announced twice)
    this.#note = el("div", { class: "gv-info opf-note", role: "status", "aria-live": "polite" });
    const view = this.#view = globalThis.document.createElement("base-action-result");
    Object.assign(view, { api: this.#api, t: this.#t, mt: this.#mt });
    if (this.#save) view.save = this.#save;
    // "Open" goes where the frame says (as for <base-action>); without it the event bubbles on
    view.addEventListener("open", (ev) => { if (!this.#open) return; ev.stopPropagation?.(); this.#open(ev.detail); });
    this.#out = el("div", { class: "opf-out" }, this.#note, view);
    this.#shown = {};
    this.#form = el("form", { class: "of opf", novalidate: true, "aria-busy": "false",
      onsubmit: (ev) => { ev.preventDefault?.(); this.submit(); } },
    this.#alert, this.#roomLine, this.#fieldsBox, this.#bar, this.#out);
    this.replaceChildren(this.#form);
    this.#putAll();
    this.#sync();
  }

  #field(f, i) {
    const T = this.#T, mt = this.#mt, id = this.#fieldId(f.name, i);
    const label = fieldText(f.labelKey, f.label, mt) || f.name;
    const hint = fieldText(f.hintKey, f.hint, mt);
    const row = { f, input: null, inputs: null, picker: null, err: el("div", { class: "error", id: `${id}-err` }), root: null };
    const set = (v) => { this.#raw[f.name] = v; if (this.#errors[f.name]) { delete this.#errors[f.name]; this.#sync(); } };
    const common = { id, class: "of-input", "data-field": f.name, "aria-required": f.required ? "true" : null };
    const req = f.required ? el("span", { class: "of-req", "aria-hidden": "true" }, " *") : null;
    let control;
    switch (f.kind) {
      case "textarea": {
        const x = el("textarea", { ...common, rows: "4" });
        x.addEventListener("input", () => set(x.value ?? ""));
        row.input = control = x; break;
      }
      case "boolean": {
        const x = el("input", { id, type: "checkbox", "data-field": f.name });
        x.addEventListener("change", () => set(!!x.checked));
        row.input = x;
        // the box before its label, on one line
        control = el("label", { class: "opf-check", for: id }, x, " ", label, req);
        break;
      }
      case "enum": {
        const options = f.options.map((o) => ({ value: o.value, label: fieldText(o.labelKey, o.label, mt) || o.value }));
        if (f.multiple) {
          row.inputs = options.map((o) => { const x = el("input", { type: "checkbox", value: o.value, "data-field": f.name }); x.addEventListener("change", () => set(row.inputs.filter((c) => c.checked).map((c) => c.value))); return x; });
          control = el("div", { class: "opf-choices" }, options.map((o, i) => el("label", { class: "opf-check" }, row.inputs[i], " ", o.label)));
        } else {
          const x = el("select", { ...common }, el("option", { value: "" }, "—"), options.map((o) => el("option", { value: o.value }, o.label)));
          x.addEventListener("change", () => set(x.value ?? ""));
          row.input = control = x;
        }
        break;
      }
      case "principals": case "ref": {
        const p = globalThis.document.createElement("base-principal-picker");
        p.setAttribute("field-id", id);
        if (f.multiple) p.setAttribute("multiple", "");
        if (f.kind === "ref") p.setAttribute("ref-type", f.refType); else p.include = f.include ?? null;
        p.t = this.#t;
        // the entries with their names: a form built anew shows them without reading them again
        p.addEventListener("change", (ev) => { if (ev?.target && ev.target !== p) return; set(p.chosen); });
        // names the picker read for entries set by id: kept too, the value is the same
        p.addEventListener("resolved", (ev) => { if ((ev?.target && ev.target !== p) || this.#rows.get(f.name)?.picker !== p) return; this.#raw[f.name] = p.chosen; });
        row.picker = control = p;
        break;
      }
      default: {
        const type = { secret: "password", date: "date" }[f.kind] ?? "text";
        const x = el("input", { ...common, type, inputmode: f.kind === "number" ? "decimal" : null, autocomplete: f.kind === "secret" ? "new-password" : null });
        x.addEventListener("input", () => set(x.value ?? ""));
        row.input = control = x;
      }
    }
    const grouped = f.kind === "enum" && f.multiple;
    const hintEl = hint ? el("div", { class: "gv-info", id: `${id}-hint` }, hint) : null;
    row.hintId = hint ? `${id}-hint` : null;
    row.root = grouped
      ? el("fieldset", { class: "opf-field opf-group", "data-field": f.name }, el("legend", {}, label, req), control, hintEl, row.err)
      : el("div", { class: "opf-field", "data-field": f.name },
        f.kind === "boolean" ? null : el("label", { id: `${id}-label`, for: id }, label, req),
        control, hintEl, row.err);
    this.#rows.set(f.name, row);
    if (row.picker) row.picker.api = this.#api;
    return row.root;
  }

  /** Put the values into the fields. */
  #putAll() { for (const f of this.#schema) this.#put(f.name); }
  #put(name) {
    const r = this.#rows.get(name), v = this.#raw[name];
    if (!r) return;
    if (r.picker) r.picker.value = v ?? [];
    else if (r.inputs) { const on = new Set([].concat(v ?? [])); for (const c of r.inputs) c.checked = on.has(c.value); }
    else if (r.f.kind === "boolean") r.input.checked = v === true;
    else r.input.value = v ?? "";
  }

  /** The state into the DOM: errors at their fields, the failure, busy, the answer. */
  #sync() {
    if (!this.#form) return;
    const T = this.#T;
    this.#form.setAttribute("aria-busy", this.#busy ? "true" : "false");
    // locked while sending and while the question before sending is open
    const locked = this.#busy || this.#asking;
    for (const [name, r] of this.#rows) {
      const msg = this.#errors[name] ?? null;
      r.err.replaceChildren(msg ?? "");
      r.err.hidden = !msg;
      r.root.setAttribute("class", `${r.f.kind === "enum" && r.f.multiple ? "opf-field opf-group" : "opf-field"}${msg ? " of-invalid" : ""}`);
      const described = [r.hintId, msg ? r.err.getAttribute("id") : null].filter(Boolean).join(" ") || null;
      for (const x of r.inputs ?? [r.input]) {
        if (!x) continue;
        if (msg) x.setAttribute("aria-invalid", "true"); else x.removeAttribute("aria-invalid");
        if (described) x.setAttribute("aria-describedby", described); else x.removeAttribute("aria-describedby");
        if (locked) x.setAttribute("disabled", ""); else x.removeAttribute("disabled");
      }
      // only what changed: each of them draws the picker again
      if (r.picker) {
        const p = r.picker;
        if (p.invalid !== !!msg) p.invalid = !!msg;
        if (p.describedBy !== described) p.describedBy = described;
        if (p.disabled !== locked) p.disabled = locked;
      }
    }
    for (const b of this.#bar.children ?? []) if (typeof b === "object") { if (locked) b.setAttribute("disabled", ""); else b.removeAttribute("disabled"); }
    // the live regions change only when what they say changed: a message is not announced again
    const e = this.#failure ?? this.#schemaError;
    if (!("failure" in this.#shown) || this.#shown.failure !== e) {
      this.#shown.failure = e;
      this.#alert.replaceChildren(e ? el("div", { class: "error opf-failure", tabindex: "-1" }, describeFailure(e, T)) : "");
    }
    if (this.#refusal) { if (this.#refusal.parentNode !== this.#roomLine) this.#roomLine.replaceChildren(this.#refusal); }
    else if (this.#roomLine.children?.length) this.#roomLine.replaceChildren();
    const res = this.#result;
    const note = this.#busy ? T("Sending…") : res?.dryRun ? T("Dry run: nothing was written.") : "";
    if (this.#shown.note !== note) { this.#shown.note = note; this.#note.replaceChildren(note); }
    if (!("result" in this.#shown) || this.#shown.result !== res) { this.#shown.result = res; this.#view.result = res ? res.answer : null; }
  }
}

if (globalThis.customElements && !globalThis.customElements.get("base-operation-form")) globalThis.customElements.define("base-operation-form", BaseOperationForm);

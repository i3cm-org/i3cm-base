import { el } from "../lib/dom.js";
import { packages } from "../lib/catalog.js";
import { fromCheckApi, modeOf, positionOf } from "../lib/issues.js";
import { languageOf } from "../lib/highlight.js";
import { locate, contentOp, moduleNameOk, moduleTs } from "../lib/sources.js";
import { referenceSnippet } from "../lib/diagram.js";
import { frameTexts, fill, plural } from "../lib/frame-texts.js";
import "./code-editor.js";
import "./diagram.js";
import "./issue-list.js";

/** Page size for lists read from the API (within the limits the server allows). */
const PAGE = 500;
/** At most this many pages per list: a server that ignored `after` or `offset` would repeat a page. */
const MAX_PAGES = 500;
/** Files loaded at the same time when a module is opened. */
const BATCH = 20;

/** A random key for `Idempotency-Key` (crypto.randomUUID needs a secure context). */
function idempotencyKey() {
  return globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}${Math.random().toString(36).slice(2)}`;
}

/**
 * <base-source-workbench>: edit source files that are stored as objects with content, check them
 * with the server, and show the catalog as packages and as a diagram. Built from
 * <base-diagram>, <base-code-editor> and <base-issue-list>; it knows no module.
 *
 * Attributes (all required unless noted):
 * - `container-type`: type of the object that holds the files (one per module), e.g. `studio:ModuleSource`;
 * - `name-attr`: attribute of the container with the module name;
 * - `file-type`, `path-attr`: type of a file object and its attribute with the relative path;
 * - `file-end`: end at the container that lists its files; `file-reference`: the reference to link a new file;
 * - `room` (optional): name of the module room for new containers (`GET /v1/rooms`), else `root`;
 * - `check` (optional): URL of the check (`POST {modules: [{name, files: [{path, text}]}]}` answering
 *   `{catalog, issues, positions}`, e.g. `/v1/catalog/check`); without it, or when the server lacks
 *   it, the installed catalog (`GET /v1/catalog`) is shown and no issues. While the sources have
 *   errors the check returns no catalog, and the last good one stays.
 * Property `api`: the frame's authenticated fetch (`(path, options) => Response`), set by the frame.
 * Property `t`: the texts (English is the key), handed on to the three components; without it the
 * frame's texts in the person's language. The bar takes its labels when the element is connected.
 */
export class BaseSourceWorkbench extends HTMLElement {
  files = [];          // [{id, path, text, saved}]
  container = null;    // {id, name, room}
  catalog = null;
  positions = {};
  mode = "type";
  current = null;      // file in the editor
  checkAvailable = true;
  #seq = 0;
  #timer = 0;
  #t = frameTexts;

  set t(fn) { this.#t = fn ?? frameTexts; for (const c of [this.diagram, this.editor, this.issues]) if (c) c.t = this.#t; }
  get t() { return this.#t; }

  a(name) { return this.getAttribute(name); }

  connectedCallback() {
    if (this.diagram) return;
    const T = this.#t;
    this.select = el("select", { class: "wb-select", "aria-label": T("Module"), onchange: () => this.open(this.select.value) });
    this.diagram = el("base-diagram", { label: "Types" });
    this.diagram.t = T;
    this.packagesBox = el("div", { class: "wb-packages" });
    this.fileSelect = el("select", { class: "wb-select", "aria-label": T("File"), onchange: () => this.edit(this.files.find((f) => f.id === this.fileSelect.value)) });
    this.modes = el("fluent-tablist", { class: "wb-modes", size: "small" },
      el("fluent-tab", { id: "wb-type" }, T("Type")), el("fluent-tab", { id: "wb-aspect" }, T("Aspect")), el("fluent-tab", { id: "wb-view" }, T("View")));
    this.modes.addEventListener("change", () => this.setMode(this.modes.activeid?.slice(3)));
    this.editor = el("base-code-editor", { label: "Source", mode: "type" });
    this.editor.t = T;
    this.state = el("span", { class: "wb-state" });
    this.issues = el("base-issue-list", { label: "Issues" });
    this.issues.t = T;
    const button = (label, fn, title) => el("fluent-button", { size: "small", onclick: fn, title: title && T(title) }, T(label));
    this.replaceChildren(el("div", { class: "wb" },
      el("div", { class: "wb-bar" }, el("strong", {}, T("Module")), this.select, button("New module", () => this.newModule()),
        el("span", { class: "spacer" }), this.state),
      el("div", { class: "wb-top" }, this.diagram),
      el("div", { class: "wb-cols" },
        el("div", { class: "wb-left" }, this.packagesBox),
        el("div", { class: "wb-mid" },
          el("div", { class: "wb-bar" }, this.modes, this.fileSelect,
            button("Save", () => this.save(), "Ctrl+S"), button("New file", () => this.newFile()), button("Delete file", () => this.deleteFile()),
            button("Set reference", () => this.setReference(), "Show a type above and insert a reference to it")),
          this.editor),
        el("div", { class: "wb-right" }, this.issues))));
    this.editor.addEventListener("change", () => { this.bufferChanged(); });
    this.editor.addEventListener("save", () => this.save());
    this.issues.addEventListener("reveal", (ev) => this.reveal(ev.detail));
    this.diagram.addEventListener("open-type", (ev) => this.goTo("type", ev.detail.name));
    window.addEventListener("beforeunload", (ev) => { if (this.dirtyFiles().length) { ev.preventDefault(); ev.returnValue = ""; } });
    if (this.api) this.start();
  }

  set api(fn) { this._api = fn; if (this.diagram && !this.started) this.start(); }
  get api() { return this._api; }

  async json(path, opts) { return (await this._api(path, opts)).json(); }

  /**
   * All pages of a list, `size` items per request, each id once. `next(page, pages)` gives the
   * query of the next page (`pages`: requests made so far). By key (`after`) a short page is the
   * last; by offset (`byOffset`) the server may leave out items the caller cannot read, so only an
   * empty page is. A page without a new id also ends the list, and after `MAX_PAGES` it stops with
   * an error, so a server that ignores `after` or `offset` cannot keep it reading forever.
   */
  async all(path, next, { size = PAGE, byOffset = false } = {}) {
    const out = [];
    const seen = new Set();
    for (let query = `limit=${size}`, pages = 1; pages <= MAX_PAGES; pages++) {
      const page = await this.json(`${path}?${query}`);
      const fresh = page.filter((x) => !seen.has(x.id));
      for (const x of fresh) { seen.add(x.id); out.push(x); }
      if (!fresh.length || (!byOffset && page.length < size)) return out;
      query = `limit=${size}&${next(page, pages)}`;
    }
    throw new Error(`${path}: more than ${MAX_PAGES} pages`);
  }
  // a fresh Idempotency-Key per save: a retry of the same request does not write twice
  order(ops) { return this.json("/v1/orders", { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": idempotencyKey() }, body: JSON.stringify({ ops }) }); }

  async start() {
    this.started = true;
    try {
      const list = await this.all(`/v1/types/${encodeURIComponent(this.a("container-type"))}/objects`,
        (page) => `after=${encodeURIComponent(page[page.length - 1].id)}`);
      this.select.replaceChildren(...list.map((o) => el("option", { value: o.id }, o.displayName)));
      if (list.length) await this.open(list[0].id);
      else { this.state.textContent = this.#t("No module yet: create one with New module."); await this.check(); }
    } catch (e) { this.state.textContent = e.message; }
  }

  /** Attribute value of a type part from `GET /v1/objects/{id}`. */
  attr(obj, type, name) { return obj.parts?.find((p) => p.type === type)?.attributes?.[name]; }

  async open(id) {
    if (this.dirtyFiles().length && !confirm(this.#t("Discard unsaved changes?"))) { this.select.value = this.container?.id; return; }
    this.state.textContent = this.#t("Loading…");
    const obj = await this.json(`/v1/objects/${id}`);
    this.container = { id, name: this.attr(obj, this.a("container-type"), this.a("name-attr")), room: obj.room };
    this.diagram.setAttribute("storage-key", `wb:${this.container.name}`);
    this.diagram.restore();
    const ends = await this.all(`/v1/objects/${id}/ends/${encodeURIComponent(this.a("file-end"))}`, (_, pages) => `offset=${pages * PAGE}`, { byOffset: true });
    const load = async (s) => {
      const [o, text] = await Promise.all([this.json(`/v1/objects/${s.id}`), this._api(`/v1/objects/${s.id}/content`).then((r) => r.text()).catch(() => "")]);
      return { id: s.id, path: this.attr(o, this.a("file-type"), this.a("path-attr")) || s.displayName, text, saved: text };
    };
    this.files = [];
    for (let i = 0; i < ends.length; i += BATCH) this.files.push(...await Promise.all(ends.slice(i, i + BATCH).map(load)));
    this.files.sort((x, y) => x.path.localeCompare(y.path));
    this.edit(this.files.find((f) => f.path === "module.ts") || this.files[0] || null);
    this.state.textContent = "";
    await this.check();
  }

  dirtyFiles() { this.capture(); return this.files.filter((f) => f.text !== f.saved); }
  capture() { if (this.current) this.current.text = this.editor.value; }

  edit(file) {
    this.capture();
    this.current = file;
    if (file) this.setMode(modeOf(file.path), false);
    this.fillFiles();
    this.editor.setAttribute("language", languageOf(file?.path));
    this.editor.value = file?.text ?? "";
    this.editor.markSaved();
    if (file) this.editor.toggleAttribute("readonly", false);
    else this.editor.setAttribute("readonly", "");
    this.markers();
  }

  setMode(mode, refill = true) {
    this.mode = mode || "type";
    this.editor.setAttribute("mode", this.mode);
    if (this.modes.activeid !== `wb-${this.mode}`) this.modes.activeid = `wb-${this.mode}`;
    if (refill) {
      this.fillFiles();
      if (this.current && modeOf(this.current.path) !== this.mode) this.edit(this.files.find((f) => modeOf(f.path) === this.mode) || null);
    }
  }

  fillFiles() {
    const list = this.files.filter((f) => modeOf(f.path) === this.mode);
    this.fileSelect.replaceChildren(...list.map((f) => el("option", { value: f.id, selected: f === this.current }, f.text !== f.saved ? `● ${f.path}` : f.path)));
  }

  bufferChanged() {
    this.capture();
    this.fillFiles();
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => this.check(), 500);
  }

  /** Check the unsaved state of all files; show catalog, packages, diagram and issues. */
  async check() {
    const seq = ++this.#seq;
    this.capture();
    let result = null;
    const url = this.a("check");
    if (url && this.checkAvailable && this.container) {
      this.issues.note = this.#t("Checking…");
      try {
        const r = await this._api(url, { method: "POST", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ modules: [{ name: this.container.name, files: this.files.map((f) => ({ path: f.path, text: f.text })) }] }) });
        result = await r.json();
      } catch (e) {
        if (/\((404|405)\)$/.test(e.message)) this.checkAvailable = false;
        else { this.issues.note = fill(this.#t("Check failed: {e}"), { e: e.message }); }
      }
    }
    if (seq !== this.#seq) return;
    if (result) {
      this.catalog = result.catalog || this.catalog;
      this.positions = result.positions || {};
      this.issues.issues = (result.issues || []).map((i) => fromCheckApi(i, this.container.name));
    } else {
      if (!this.catalog) this.catalog = await this.json("/v1/catalog").catch(() => ({ modules: [], types: [], references: [] }));
      this.positions = {};
      if (!url || !this.checkAvailable) this.issues.note = this.#t("The server offers no check yet: the diagram shows the installed catalog.");
    }
    this.diagram.catalog = this.catalog;
    if (!this.diagram.shown.length) {
      const own = (this.catalog.types || []).filter((t) => t.ns === this.container?.name).map((t) => t.name);
      if (own.length) this.diagram.show(...own.slice(0, 6));
    }
    this.renderPackages();
    this.markers();
  }

  markers() {
    const list = this.issues.issues || [];
    this.editor.markers = this.current ? list.filter((i) => i.file === this.current.path).map((i) => ({ line: i.line, severity: i.severity, message: i.description })) : [];
  }

  renderPackages() {
    const groups = [["Types", "types", "type"], ["Aspects", "aspects", "aspect"], ["Profiles", "profiles", "profile"], ["Rooms", "rooms", "room"],
      ["Operations", "operations", "operation"], ["Hooks", "hooks", "hook"], ["Schedules", "schedules", "schedule"],
      ["Filters", "filters", "filter"], ["Carriers", "carriers", "carrier"]];
    const T = this.#t;
    const short = (name) => (name.includes(":") ? name.split(":")[1] : name);
    this.packagesBox.replaceChildren(...packages(this.catalog || {}, this.container?.name).map((p) => {
      const d = el("details", { class: "wb-pkg", open: p.editable });
      d.append(el("summary", {}, p.name, p.editable ? el("span", { class: "count" }, T("editing")) : el("span", { class: "count", title: T("read only") }, "🔒")));
      for (const [label, key, kind] of groups) {
        if (!p[key]?.length) continue;
        d.append(el("div", { class: "wb-group" }, T(label)), el("ul", { class: "wb-items" }, p[key].map((item) => {
          const { name, label: text, nth = 0 } = typeof item === "string" ? { name: item, label: short(item) } : item;
          return el("li", {}, el("a", { class: "link", onclick: () => this.goTo(kind, name, p.editable, p.name, nth) }, text));
        })));
      }
      return d;
    }));
  }

  /** Open the file of a catalog element at its declaration and show a type in the diagram. */
  async goTo(kind, name, editable = true, pkg = null, nth = 0) {
    if (kind === "type") this.diagram.show(name);
    const module = name.includes(":") ? name.split(":")[0] : pkg;
    if (!editable && module && module !== this.container?.name) return this.showInstalled(module, kind, name, nth);
    const pos = positionOf(this.positions, kind, name, this.container?.name) || locate(this.files, kind, name, nth);
    if (!pos) { this.state.textContent = fill(this.#t("{name}: not in the sources of this module"), { name }); return; }
    this.reveal(pos);
  }

  /** Sources of an installed module (`GET /v1/modules/{name}/sources`), shown read only. */
  async showInstalled(module, kind, name, nth = 0) {
    this.installed ??= {};
    try {
      this.installed[module] ??= (await this.json(`/v1/modules/${encodeURIComponent(module)}/sources`)).files
        .map((f) => ({ path: f.path.replace(/^i3cm\//, ""), text: f.text }));
    } catch (e) { this.state.textContent = fill(this.#t("{module}: no sources ({e})"), { module, e: e.message }); return; }
    const pos = locate(this.installed[module], kind, name, nth);
    const f = pos && this.installed[module].find((x) => x.path === pos.file);
    if (!f) { this.state.textContent = fill(this.#t("{name}: not found in the sources of {module}"), { name, module }); return; }
    this.capture();
    this.current = null;
    this.fillFiles();
    this.editor.setAttribute("language", languageOf(f.path));
    this.editor.setAttribute("readonly", "");
    this.editor.value = f.text;
    this.editor.markers = [];
    this.state.textContent = fill(this.#t("{file} (read only)"), { file: `${module}:${f.path}` });
    this.editor.reveal(pos.line, pos.column);
  }

  reveal(issue) {
    if (!issue.file) return;
    const f = this.files.find((x) => x.path === issue.file);
    if (!f) return;
    if (f !== this.current) this.edit(f);
    if (issue.line) this.editor.reveal(issue.line, issue.column || 1);
  }

  /** Save all changed files in one order (content operations): all or nothing. */
  async save() {
    this.capture();
    const dirty = this.files.filter((f) => f.text !== f.saved);
    if (!dirty.length) { this.state.textContent = this.#t("Nothing to save."); return; }
    this.state.textContent = this.#t("Saving…");
    try {
      await this.order(dirty.map((f) => contentOp(f.id, f.path, f.text)));
      for (const f of dirty) f.saved = f.text;
      this.state.textContent = plural(dirty.length, "Saved 1 file.", "Saved {n} files.", this.#t);
      this.editor.markSaved();
      this.fillFiles();
    } catch (e) { this.state.textContent = fill(this.#t("Save failed, nothing saved: {e}"), { e: e.message }); }
  }

  async newModule() {
    const name = prompt(this.#t("Name of the module (as in module.ts):"));
    if (!name) return;
    if (!moduleNameOk(name)) {
      this.state.textContent = fill(this.#t("{name}: a module name starts with a letter, then letters, digits, _ and -, at most 64 characters"), { name });
      return;
    }
    try {
      const rooms = await this.json("/v1/rooms");
      const room = rooms[this.a("room") || "root"];
      const r = await this.order([{ op: "create", ref: "m", ...(room ? { room } : {}), types: { [this.a("container-type")]: { [this.a("name-attr")]: name } } }]);
      this.select.append(el("option", { value: r.created.m }, name));
      this.select.value = r.created.m;
      await this.open(r.created.m);
      await this.createFile("module.ts", moduleTs(name));
    } catch (e) { this.state.textContent = e.message; }
  }

  async newFile() {
    if (!this.container) return;
    const dir = { type: "types/", aspect: "aspects/", view: "ui/" }[this.mode];
    const path = prompt(this.#t("Path of the new file, relative to i3cm/:"), this.mode === "view" ? `ui/${this.container.name}.html` : `${dir}new.ts`);
    if (!path) return;
    // the same rule as the server and i3cm studio: relative, no "..", no hidden or empty parts
    if (path.startsWith("/") || path.includes("\\") || path.split("/").some((c) => !c || c === "." || c === ".." || c.startsWith("."))) {
      this.state.textContent = fill(this.#t("{path}: not a path inside the module."), { path }); return;
    }
    if (this.files.some((f) => f.path === path)) { this.state.textContent = fill(this.#t("{path} exists."), { path }); return; }
    try { await this.createFile(path, ""); } catch (e) { this.state.textContent = e.message; }
  }

  async createFile(path, text) {
    const r = await this.order([
      { op: "create", ref: "f", room: this.container.room, types: { [this.a("file-type")]: { [this.a("path-attr")]: path } } },
      { op: "link", reference: this.a("file-reference"), from: "f", to: this.container.id },
      contentOp("f", path, text)]);
    const id = r.created.f;
    const f = { id, path, text, saved: text };
    this.files.push(f);
    this.files.sort((x, y) => x.path.localeCompare(y.path));
    this.edit(f);
    await this.check();
  }

  async deleteFile() {
    if (!this.current || !confirm(fill(this.#t("Delete {path}?"), { path: this.current.path }))) return;
    try {
      await this.order([{ op: "delete", id: this.current.id }]);
      this.files = this.files.filter((f) => f !== this.current);
      this.current = null;
      this.edit(this.files.find((f) => modeOf(f.path) === this.mode) || null);
      await this.check();
    } catch (e) { this.state.textContent = e.message; }
  }

  /** Let the user pick a target in the diagram and insert `name!: Ref<Target, "end">;`. */
  async setReference() {
    if (!this.current || this.editor.hasAttribute("readonly")) return;
    const name = await this.diagram.pick();
    if (!name) return;
    const local = name.split(":").pop();
    const own = local.charAt(0).toLowerCase() + local.slice(1);
    this.editor.insert(referenceSnippet(local, own, "sources"));
  }
}
customElements.define("base-source-workbench", BaseSourceWorkbench);

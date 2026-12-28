import { el } from "../lib/dom.js";
import "./search-slot.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { serverFeatures } from "../lib/features.js";
import { listSearch, loadedFilter, aborted } from "../lib/search-slot.js";
import { describeFailure } from "../lib/failure.js";
import { deleteSummary, deleteLines, folderCount, folderLine } from "../lib/deleting.js";
import { referencedRefusal, blockerTexts } from "../lib/blockers.js";
import {
  FOLDER_FEATURE, FOLDER_STATE, MAX_CLIMB, folderDetail, isId, addressFolder, withFolder, readerOf,
  folderView, chainOf, underRoot, itemOf, listPage, rootOf, listState, folderActions, itemActions,
  undoable, takesUpload, takesFiling, movePlan, pickerPath, pickerRows, rmdirTexts, unfileQuestion, fileQuestion,
  refusal, focusAfter, moveIndex,
} from "../lib/folders.js";
import { uploadBatch, uploadSender, statusText, batchSummary, UPLOADING, WAITING, REFUSED } from "../lib/uploading.js";

const UUID_OBJECT = "application/x-i3cm-object";
const HOVER_MS = 300;
let blocks = 0;
const enc = encodeURIComponent;
/** The JSON body of an answer, or undefined when there is none or it is not an object. */
const readAnswer = async (r) => { const v = await r.json().catch(() => undefined); return v && typeof v === "object" && !Array.isArray(v) ? v : undefined; };

/**
 * <base-folder folder="<id>" detail="pane|page|none">: a folder of the kernel (`base:Folder`) in a
 * page. Left the tree of folders (the root from `folder`, its compartments, then its free
 * subfolders; without `folder` the readable folders without a parent), right the list of what is
 * filed in the folder selected, with the line about entries the person cannot read. Actions:
 * buttons above the list in the groups "Object" and "Folder" and the same entries in a context
 * menu; files are uploaded with "Upload…" or dropped on the list or a folder of the tree.
 * The address parameter `fo=<id>` names the folder selected (none: the root).
 * Properties: `api` and `apiBase` (set by the frame), `t` (texts; default the frame's), `lang`, `context` (the
 * entry selected, read only). Event `select` (detail: the context of the entry, or null).
 * A server whose `GET /v1/version` does not name the feature `folders` gets only the note
 * "Not available on this server" and no further request.
 */
export class BaseFolder extends HTMLElement {
  static observedAttributes = ["folder", "detail"];
  #api = null;
  #t = frameTexts;
  lang = globalThis.navigator?.language || "en";
  /** The prefix of the API (the frame sets it): the bytes of an upload go to the token's url after it. */
  apiBase = "";
  #uid = ++blocks;
  #started = false;
  #supported = null;      // null: not known yet; false: the server has no folders
  #seats = false;         // the server has seats (the link "Seats" of a coincident folder with a kind)
  #search = false;        // the server's lists take `q`
  #root = null;           // the id of the attribute `folder`, or null (the roots)
  #roots = null;          // without `folder`: { rows, next, q, error, loading }
  #folders = new Map();   // id -> folderView (read)
  #nodes = new Map();     // id -> tree entry {id, title, compartment, hasChildren, may}
  #fail = new Map();      // id -> error of reading the folder (its children)
  #open = new Set();      // expanded ids
  #sel = null;            // the folder selected
  #gone = false;          // the folder selected is not available (404)
  #loadError = null;      // reading the folder selected failed otherwise
  #readOnly = new Set();  // folders the kernel would not let the block change (folder.coincident)
  #list = null;           // { rows, hidden, next, q, loading, error, moreError }
  #item = null;           // the entry selected (id)
  #focusTree = null;      // the tree entry with the roving tab stop
  #context = null;
  #status = "";
  #undo = null;           // { folder, object, title }
  #dialog = null;         // the element of an open dialog
  #actionError = null;
  #batch = null;
  #menu = null;           // { area, items, at }
  #seq = 0;
  #listSeq = 0;
  #pane = null;           // { id, data, error }
  #hover = null;
  #onPop = () => { if (this.owns()) this.#fromAddress(false); };
  #onChanged = (ev) => { if (ev.target !== this && this.#supported) this.#reload(); };
  #onUnload = (ev) => { if (this.#batch?.busy) { ev.preventDefault?.(); ev.returnValue = ""; } };
  #onLeave = (ev) => {
    // a link of the frame elsewhere while files are uploading: asked first
    if (!this.#batch?.busy) return;
    const a = ev.target?.closest?.("a[href]");
    if (!a || this.contains?.(a)) return;
    if (!globalThis.confirm?.(this.#t("Uploads are still running. Leaving cancels them."))) { ev.preventDefault(); ev.stopPropagation(); }
  };

  get api() { return this.#api; }
  set api(fn) { this.#api = fn; if (this.isConnected) this.#start(); }
  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; this.render(); }
  /** The context of the entry selected: `{id, title, type, types, folder}` (null while none is). */
  get context() { return this.#context; }
  /** The id of the folder selected. */
  get selected() { return this.#sel; }
  /** The root of the tree (the attribute `folder`), or null. */
  get rootId() { return this.#root; }
  get detail() { return folderDetail(this.getAttribute?.("detail")); }

  connectedCallback() {
    globalThis.window?.addEventListener?.("popstate", this.#onPop);
    globalThis.window?.addEventListener?.("beforeunload", this.#onUnload);
    globalThis.document?.addEventListener?.("i3cm-changed", this.#onChanged);
    globalThis.document?.addEventListener?.("click", this.#onLeave, true);
    if (!this.#started) this.render();
    if (this.#api) this.#start();
  }
  disconnectedCallback() {
    globalThis.window?.removeEventListener?.("popstate", this.#onPop);
    globalThis.window?.removeEventListener?.("beforeunload", this.#onUnload);
    globalThis.document?.removeEventListener?.("i3cm-changed", this.#onChanged);
    globalThis.document?.removeEventListener?.("click", this.#onLeave, true);
  }
  attributeChangedCallback(name, before, after) {
    if (before === after || !this.#started) return;
    if (name === "folder") { this.#started = false; this.#reset(); this.#start(); }
    else this.render();
  }
  #reset() {
    this.#folders.clear(); this.#nodes.clear(); this.#fail.clear(); this.#open.clear();
    this.#sel = null; this.#list = null; this.#item = null; this.#roots = null; this.#gone = false; this.#loadError = null;
    this.#undo = null; this.#status = ""; this.#dialog = null; this.#menu = null; this.#pane = null; this.#context = null;
  }

  // ---- start and the address ----------------------------------------------------------------------

  async #start() {
    if (this.#started || !this.#api) return;
    this.#started = true;
    const a = this.getAttribute?.("folder");
    this.#root = isId(a) ? a.toLowerCase() : null;
    if (a && !this.#root) console.warn(`i3cm: <base-folder folder="${a}">: not a folder id; the block shows the folders without a parent`);
    this.render();
    let features;
    try { features = await serverFeatures(this.#api); } catch { features = new Set(); }
    const ok = features.has(FOLDER_FEATURE);
    this.#seats = features.has("seats");
    this.#supported = ok;
    if (!ok) { this.render(); return; }
    listSearch(this.#api).then((s) => { this.#search = s; this.render(); });
    // the entry the block starts on is its own: Back to it selects the folder of its address
    this.#mark("replaceState", globalThis.location?.hash ?? "");
    // the root is shown expanded: its compartments and subfolders at once
    if (this.#root) { this.#node({ id: this.#root, title: "", compartment: false, hasChildren: null, may: null }); this.#open.add(this.#root); }
    else this.#loadRoots(true);
    await this.#fromAddress(true);
  }

  /** The key of the page an entry belongs to: the fragment without `fo`. */
  #pageKey(hash = globalThis.location?.hash ?? "") { return withFolder(hash, null); }
  #mark(method, hash) {
    const h = globalThis.history;
    if (!h?.[method]) return;
    const state = h.state && typeof h.state === "object" ? h.state : {};
    h[method]({ ...state, [FOLDER_STATE]: this.#pageKey(hash) }, "", hash || globalThis.location?.href);
  }
  /** Whether the entry of the history shown is one of this block's page (Back and Forward between folders). */
  owns() {
    const h = globalThis.history, loc = globalThis.location;
    return !!this.#supported && !!h && !!loc && h.state?.[FOLDER_STATE] === this.#pageKey(loc.hash);
  }
  /** The other blocks of the page, in order (this one among them). */
  #siblings() {
    const all = this.getRootNode?.()?.querySelectorAll?.("base-folder");
    return all && all.length ? [...all] : [this];
  }

  /** Select the folder of the address (`fo`), or the root. `start`: the first time (focus, warnings). */
  async #fromAddress(start) {
    const fo = addressFolder(globalThis.location?.hash ?? "");
    const target = fo ?? this.#root;
    if (!target) { if (this.#sel) this.#choose(null, { write: false }); return; }
    if (fo && fo !== this.#root) {
      const f = await this.#read(fo).catch((e) => e);
      const view = f instanceof Error ? null : f;
      const siblings = this.#siblings();
      if (view && siblings.length > 1 && siblings[readerOf(siblings.map((b) => b.rootId), chainOf(view))] !== this) {
        // another block reads this address: this one shows its root
        if (this.#root) return this.#choose(this.#root, { write: false });
        return;
      }
      if (view && !underRoot(this.#root, view)) {
        // a folder outside this block's root: the root, and the address without `fo`
        if (globalThis.history?.replaceState) this.#mark("replaceState", withFolder(globalThis.location.hash, null));
        return this.#choose(this.#root, { write: false });
      }
      if (view) await this.#openTo(view);
      return this.#choose(fo, { write: false, error: f instanceof Error ? f : null });
    }
    return this.#choose(target, { write: false });
  }

  /** Expand the tree down to folder `f` (its ancestors from the root; `parent` step by step without `path`). */
  async #openTo(f) {
    let chain = chainOf(f);
    if (!f.path.length && f.parent) {
      // no path in the answer: climb through `parent`, at most MAX_CLIMB steps
      const up = [f.id];
      let p = f.parent;
      for (let i = 0; p && i < MAX_CLIMB; i++) {
        up.unshift(p);
        if (p === this.#root) break;
        const v = await this.#read(p).catch(() => null);
        p = v?.parent ?? null;
      }
      chain = up;
    }
    const start = this.#root ? chain.indexOf(this.#root) : 0;
    for (const id of chain.slice(Math.max(0, start), -1)) {
      if (!this.#folders.has(id)) await this.#read(id).catch(() => null);
      this.#open.add(id);
    }
    if (!this.#root && chain.length && !this.#nodes.has(chain[0])) {
      const top = this.#folders.get(chain[0]);
      if (top) this.#node({ id: top.id, title: top.title, compartment: false, hasChildren: null, may: top.may });
    }
  }

  // ---- reading -----------------------------------------------------------------------------------

  #node(n) { const before = this.#nodes.get(n.id); this.#nodes.set(n.id, before ? { ...before, ...n, title: n.title || before.title } : n); }

  /** Read a folder (`GET /v1/folders/{id}`), keep it and its children as tree entries. */
  async #read(id) {
    try {
      const f = folderView(await (await this.#api(`/v1/folders/${enc(id)}`)).json(), this.lang);
      if (!f) throw new Error(this.#t("The answer of the server could not be read."));
      this.#folders.set(f.id, f);
      this.#fail.delete(f.id);
      this.#node({ id: f.id, title: f.title, compartment: f.compartment, hasChildren: f.children.length > 0 || !!f.childrenNext, may: f.may });
      for (const c of f.children) this.#node(c);
      return f;
    } catch (e) {
      this.#fail.set(id, e);
      throw e;
    }
  }

  /** The roots of `GET /v1/folders` (without `folder`), the first page anew or the next one. */
  async #loadRoots(fresh, q = this.#roots?.q ?? "") {
    const r = this.#roots = fresh ? { rows: [], next: null, q, error: null, loading: true } : { ...this.#roots, loading: true, error: null };
    this.render();
    try {
      const qs = new URLSearchParams({ ...(q.trim() ? { q: q.trim() } : {}), ...(r.next && !fresh ? { cursor: r.next } : {}) });
      const res = await this.#api(`/v1/folders${qs.toString() ? `?${qs}` : ""}`);
      const page = listPage(await res.json(), res.headers?.get?.("I3cm-Next"));
      if (this.#roots !== r) return;
      const rows = page.rows.map(rootOf).filter(Boolean);
      for (const x of rows) this.#node({ id: x.id, title: x.title, compartment: false, hasChildren: null, may: x.may, of: x.of, coincident: x.coincident });
      this.#roots = { ...r, rows: [...r.rows, ...rows], next: page.next, loading: false };
    } catch (e) {
      if (this.#roots === r) this.#roots = { ...r, loading: false, error: e };
    }
    this.render();
  }

  /** The list of folder `id`: the first page (`fresh`) or the next one; `q` the search text. */
  async #loadList(fresh, { q = this.#list?.q ?? "", signal = null } = {}) {
    const id = this.#sel;
    if (!id) return null;
    const seq = ++this.#listSeq;
    const before = this.#list;
    const l = this.#list = fresh ? { rows: before?.rows ?? [], hidden: before?.hidden ?? 0, next: null, q, loading: true, error: null, moreError: null }
      : { ...before, loading: true, moreError: null };
    this.#busy();
    try {
      const qs = new URLSearchParams({ ...(this.#search && q.trim() ? { q: q.trim() } : {}), ...(!fresh && l.next ? { cursor: l.next } : {}) });
      const res = await this.#api(`/v1/folders/${enc(id)}/items${qs.toString() ? `?${qs}` : ""}`, signal ? { signal } : {});
      const page = listPage(await res.json(), res.headers?.get?.("I3cm-Next"));
      if (seq !== this.#listSeq || this.#sel !== id) return null;
      const rows = page.rows.map(itemOf).filter(Boolean);
      this.#list = { ...l, rows: fresh ? rows : [...l.rows, ...rows], hidden: page.hidden, next: page.next, loading: false };
      if (this.#item && !this.#list.rows.some((r) => r.id === this.#item)) this.#item = null;
    } catch (e) {
      if (aborted(e) || seq !== this.#listSeq) return null;
      if (fresh) this.#list = { ...l, loading: false, error: e };
      else this.#list = { ...l, loading: false, moreError: e };
      if (e?.status === 404 && fresh) { this.#gone = true; }
    }
    this.render();
    return this.#list;
  }

  /** The folder selected and its list again (a change of the person or of someone else). */
  async #reload() {
    const id = this.#sel;
    if (!id) { if (!this.#root) this.#loadRoots(true); return; }
    let f = null;
    try { f = await this.#read(id); this.#gone = false; this.#loadError = null; }
    catch (e) { if (e?.status === 404) this.#gone = true; else this.#loadError = e; }
    if (f?.parent && this.#folders.has(f.parent)) await this.#read(f.parent).catch(() => null);
    if (this.#sel !== id) return;
    if (this.#gone) { this.#list = null; this.render(); return; }
    await this.#loadList(true);
  }

  // ---- choosing ------------------------------------------------------------------------------------

  /**
   * Select folder `id` (null: none). `write`: the person chose it (a history entry with `fo`; the
   * root writes the address without `fo`). The folder and its list are read.
   */
  async #choose(id, { write = false, error = null, focus = false } = {}) {
    const seq = ++this.#seq;
    const changed = id !== this.#sel;
    if (write && changed && globalThis.history?.pushState) {
      const hash = withFolder(globalThis.location.hash, id === this.#root ? null : id);
      if (hash !== globalThis.location.hash) this.#mark("pushState", hash);
    }
    if (changed) { this.#undo = null; this.#status = ""; this.#item = null; this.#setContext(null, false); this.#actionError = null; this.#dialog = null; this.#pane = null; }
    this.#sel = id; this.#gone = false; this.#loadError = null;
    if (id) this.#focusTree = id;
    this.#list = changed || !this.#list ? { rows: [], hidden: 0, next: null, q: "", loading: true, error: null, moreError: null } : this.#list;
    this.render();
    if (!id) return;
    if (error) { if (error.status === 404) this.#gone = true; else this.#loadError = error; this.render(); return; }
    try {
      await this.#read(id);
    } catch (e) {
      if (seq !== this.#seq) return;
      if (e?.status === 404) this.#gone = true; else this.#loadError = e;
      this.#list = null;
      this.render();
      return;
    }
    if (seq !== this.#seq) return;
    await this.#loadList(true, { q: "" });
    if (focus) this.#focus(`t:${id}`);
  }

  #setContext(item, fire = true) {
    this.#context = item ? { id: item.id, title: item.title, type: item.type, types: item.types, folder: this.#sel } : null;
    if (fire) this.dispatchEvent(new CustomEvent("select", { detail: this.#context }));
  }

  /** Select an entry of the list (`open`: Enter or a double click). */
  #pick(item, { open = false } = {}) {
    if (!item) return;
    const again = this.#item === item.id;
    this.#item = item.id;
    if (!again) { this.#setContext(item); if (this.detail === "pane" && !item.folder && !item.deleted) this.#loadPane(item.id); }
    this.render();
    this.#focus(`i:${item.id}`);
    if (!open || item.deleted) return;
    if (item.folder) { this.#enterFolder(item.id); return; }
    if (this.detail === "page" && globalThis.location) globalThis.location.hash = `#a=_id&n=o:${item.id}`;
  }

  /** A folder filed in the list (a reference): the block changes to it, with a history entry. */
  async #enterFolder(id) {
    // the tree does not descend into a reference: it opens to the folder's own place, if under the root
    const f = await this.#read(id).catch(() => null);
    if (f && underRoot(this.#root, f)) await this.#openTo(f);
    await this.#choose(id, { write: true, focus: true });
  }

  async #loadPane(id) {
    this.#pane = { id, data: null, error: null };
    this.render();
    try {
      const o = await (await this.#api(`/v1/objects/${enc(id)}`)).json();
      if (this.#pane?.id === id) this.#pane = { id, data: o, error: null };
    } catch (e) { if (this.#pane?.id === id) this.#pane = { id, data: null, error: e }; }
    this.render();
  }

  // ---- actions --------------------------------------------------------------------------------------

  get #cur() { return this.#sel ? this.#folders.get(this.#sel) ?? null : null; }
  #itemById(id) { return this.#list?.rows.find((r) => r.id === id) ?? null; }
  #busyAct() { return !!this.#list?.loading; }
  #describe(e) { return describeFailure(e, this.#t); }

  /** The actions of the area (`tree` or `list`) as `{id, label, group}`. */
  #actions(area) {
    const f = this.#cur;
    if (!f || this.#gone) return [];
    const readOnly = this.#readOnly.has(f.id);
    if (area === "list") return itemActions(f, this.#itemById(this.#item), { readOnly }, this.#t);
    return folderActions(f, { node: this.#nodes.get(f.id), root: f.id === this.#root || (!this.#root && !f.parent), readOnly }, this.#t);
  }

  async #run(id) {
    if (this.#busyAct()) return;
    this.#menu = null;
    // the next own action ends the undo of the one before
    if (id !== "undo") this.#undo = null;
    const item = this.#itemById(this.#item);
    switch (id) {
      case "add": return this.#add();
      case "upload": return this.#chooseFiles();
      case "mkdir": return this.#mkdir();
      case "rename": return this.#rename();
      case "rmdir": return this.#rmdir();
      case "fileIn": return item && this.#fileIn(item, false);
      case "move": return item && this.#fileIn(item, true);
      case "unfile": return item && this.#unfile(item);
      case "delete": return item && this.#deleteObject(item);
      case "undo": return this.#undoIt();
      default: return undefined;
    }
  }

  /** A failure of an action: shown at the list; some ask for reading again (lib/folders.js refusal). */
  async #refused(e, folder = this.#sel) {
    const r = refusal(e);
    this.#actionError = this.#describe(e);
    if (r.readOnly && folder) this.#readOnly.add(folder);
    if (r.reload && folder) await this.#read(folder).catch(() => null);
    if (r.relist) { await this.#loadList(true); this.#actionError = `${this.#t("The entry is gone.")} ${this.#actionError}`; }
    this.render();
  }

  #wrote() { this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { folder: this.#sel }, bubbles: true, composed: true })); }
  #say(text) { this.#status = text; this.render(); }

  /** "Add…": an object chosen in a picker is filed in the folder selected. */
  async #add() {
    const f = this.#cur;
    if (!f) return;
    const object = await this.#objectPicker(f);
    if (!object) return;
    await this.#file(f, object.id);
  }

  /** File `object` in folder `f` (asked first at a coincident folder). Resolves to whether it worked. */
  async #file(f, object, { ask = true } = {}) {
    if (ask && f.coincident) {
      const q = fileQuestion(f.title, this.#t);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: this.#t("File here") }))) return false;
    }
    try {
      await this.#api(`/v1/folders/${enc(f.id)}/items`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ object }) });
    } catch (e) { await this.#refused(e, f.id); return false; }
    this.#actionError = null;
    this.#wrote();
    if (f.id === this.#sel) { await this.#loadList(true); this.#item = this.#itemById(object)?.id ?? this.#item; this.render(); this.#focus(`i:${object}`); }
    return true;
  }

  /** "File in…" (and with `move` "Move to…"): a folder chosen in a picker. */
  async #fileIn(item, move) {
    const from = this.#cur;
    const to = await this.#folderPicker(move ? "Move to…" : "File in…", from?.id);
    if (!to) return;
    if (!move) {
      if (await this.#file(to, item.id)) this.#say(fill(this.#t("Filed in {name}."), { name: to.title }));
      return;
    }
    if (to.coincident) {
      const q = fileQuestion(to.title, this.#t);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: this.#t("Move here") }))) return;
    }
    const plan = movePlan(from, to, item.id);
    const ids = this.#list.rows.map((r) => r.id);
    if (plan.kind === "order") {
      try { await this.#api("/v1/orders", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(plan.body) }); }
      catch (e) { await this.#refused(e); return; }
    } else {
      if (!(await this.#file(to, item.id, { ask: false }))) return;
      try { await this.#api(`/v1/folders/${enc(from.id)}/items/${enc(item.id)}`, { method: "DELETE" }); }
      catch (e) { await this.#refused(e); this.#actionError = `${this.#t("Now in both folders.")} ${this.#actionError}`; this.render(); return; }
    }
    this.#actionError = null;
    this.#wrote();
    await this.#loadList(true);
    this.#afterLeave(ids, item.id, fill(this.#t("Moved to {name}."), { name: to.title }));
  }

  /** Where the focus goes once an entry left the list, and the status line. */
  #afterLeave(ids, gone, text) {
    const next = focusAfter(ids.filter((x) => x === gone || this.#itemById(x)), gone);
    if (next !== -1 && this.#itemById(next)) { this.#item = next; this.#setContext(this.#itemById(next)); }
    else { this.#item = null; this.#setContext(null); }
    if (this.#pane?.id === gone) this.#pane = null;
    this.#status = text;
    this.render();
    this.#focus(next !== -1 ? `i:${next}` : "empty");
  }

  /** "Remove from folder": orthogonal at once with "Undo", coincident after a confirmation. */
  async #unfile(item) {
    const f = this.#cur;
    if (!f) return;
    if (f.coincident) {
      const q = unfileQuestion(f, f.title, this.#t);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: q.confirm }))) return;
    }
    const ids = this.#list.rows.map((r) => r.id);
    try { await this.#api(`/v1/folders/${enc(f.id)}/items/${enc(item.id)}`, { method: "DELETE" }); }
    catch (e) { await this.#refused(e); return; }
    this.#actionError = null;
    this.#wrote();
    if (f.coincident) {
      // the folder itself (a room) may be gone for the person now
      try { await this.#read(f.id); } catch (e) { if (e?.status === 404) { this.#gone = true; this.#list = null; this.#say(this.#t("Removed from folder.")); return; } }
      await this.#loadList(true);
      let text = this.#t("Removed from folder.");
      const readable = await this.#api(`/v1/objects/${enc(item.id)}`).then(() => true, (e) => e?.status !== 404);
      if (!readable) text = `${text} ${this.#t("The object is no longer available to you.")}`;
      this.#afterLeave(ids, item.id, text);
      return;
    }
    await this.#loadList(true);
    this.#undo = undoable(f) ? { folder: f.id, object: item.id, title: item.title } : null;
    this.#afterLeave(ids, item.id, this.#t("Removed from folder."));
  }

  async #undoIt() {
    const u = this.#undo;
    if (!u || u.folder !== this.#sel) return;
    this.#undo = null;
    try {
      await this.#api(`/v1/folders/${enc(u.folder)}/items`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ object: u.object }) });
    } catch (e) { this.#status = this.#describe(e); this.render(); return; }
    this.#wrote();
    await this.#loadList(true);
    const back = this.#itemById(u.object);
    if (back) { this.#item = back.id; this.#setContext(back); }
    this.#status = this.#t("Filed again.");
    this.render();
    this.#focus(`i:${u.object}`);
  }

  /** "Delete object…": a dry run first, its lines and the folders it lies in, then the delete. */
  async #deleteObject(item) {
    const path = `/v1/objects/${enc(item.id)}`;
    let answer;
    this.#say(this.#t("Checking…"));
    try { answer = await readAnswer(await this.#api(`${path}?dry_run=true`, { method: "DELETE" })); }
    catch (e) { this.#status = ""; return this.#deleteRefused(e); }
    this.#status = "";
    const s = deleteSummary(answer, item.id);
    if (!s.dry) { await this.#loadList(true); this.#wrote(); return; }
    const ok = await this.#ask({ question: this.#t("Delete this object?"), lines: deleteLines(s, this.#t), confirm: this.#t("Delete") });
    if (!ok) return;
    const ids = this.#list.rows.map((r) => r.id);
    try { await this.#api(path, { method: "DELETE" }); }
    catch (e) { return this.#deleteRefused(e); }
    this.#wrote();
    await this.#loadList(true);
    this.#afterLeave(ids, item.id, this.#t("Deleted."));
  }
  #deleteRefused(e) {
    const view = referencedRefusal(e);
    const lines = [this.#describe(e)];
    if (view) { const tx = blockerTexts(view, this.#t); for (const l of [tx.count, tx.hidden, tx.settings]) if (l) lines.push(l); }
    const f = folderLine(folderCount(e), this.#t);
    if (f) lines.push(f);
    this.#actionError = lines.join(" ");
    this.render();
  }

  async #mkdir() {
    const f = this.#cur;
    if (!f) return;
    const name = await this.#ask({ question: this.#actions("tree").find((a) => a.id === "mkdir")?.label ?? this.#t("New subfolder"), input: this.#t("New folder"), confirm: this.#t("Create") });
    if (!name) return;
    let answer;
    try { answer = await (await this.#api(`/v1/folders/${enc(f.id)}/children`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }) })).json().catch(() => ({})); }
    catch (e) { await this.#refused(e, f.id); return; }
    this.#wrote();
    await this.#read(f.id).catch(() => null);
    this.#open.add(f.id);
    const id = [answer?.id, answer?.created?.new, answer?.folder].find(isId)?.toLowerCase() ?? null;
    if (id) this.#focusTree = id;
    this.#say(fill(this.#t("{name} created."), { name }));
    this.#focus(`t:${id ?? f.id}`);
  }

  async #rename() {
    const f = this.#cur;
    if (!f) return;
    const name = await this.#ask({ question: this.#actions("tree").find((a) => a.id === "rename")?.label ?? this.#t("Rename"), input: f.title, confirm: this.#t("Rename") });
    if (!name || name === f.title) return;
    try { await this.#api(`/v1/folders/${enc(f.id)}`, { method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }) }); }
    catch (e) { await this.#refused(e, f.id); return; }
    this.#wrote();
    await this.#read(f.id).catch(() => null);
    if (f.parent && this.#folders.has(f.parent)) await this.#read(f.parent).catch(() => null);
    this.render();
    this.#focus(`t:${f.id}`);
  }

  async #rmdir() {
    const f = this.#cur;
    if (!f) return;
    let lines = [];
    if (!f.coincident) {
      // the dry run of deleting a folder; a kernel without one deletes after the question alone
      try {
        const answer = await readAnswer(await this.#api(`/v1/folders/${enc(f.id)}?dry_run=true`, { method: "DELETE" }));
        const s = deleteSummary(answer, f.id);
        if (!s.dry) { await this.#afterRmdir(f); return; }
        lines = deleteLines(s, this.#t);
      } catch (e) {
        if (e?.status !== 400 && e?.status !== 405) { await this.#refused(e, f.id); return; }
      }
    }
    const tx = rmdirTexts(f, f.title, lines, this.#t);
    if (!(await this.#ask({ question: tx.question, lines: tx.lines, confirm: this.#t("Delete") }))) return;
    try { await this.#api(`/v1/folders/${enc(f.id)}`, { method: "DELETE" }); }
    catch (e) { await this.#refused(e, f.id); return; }
    await this.#afterRmdir(f);
  }
  async #afterRmdir(f) {
    this.#wrote();
    this.#folders.delete(f.id); this.#nodes.delete(f.id);
    const parent = f.parent ?? this.#root;
    if (parent) {
      await this.#read(parent).catch(() => null);
      await this.#choose(parent, { write: true });
      this.#say(fill(this.#t("{name} deleted."), { name: f.title }));
      this.#focus(`t:${parent}`);
    } else { this.#choose(null); this.#loadRoots(true); }
  }

  // ---- uploading -------------------------------------------------------------------------------------

  #chooseFiles() {
    // a file input of its own, not in the page: the block draws itself anew meanwhile
    const id = this.#sel;
    const input = el("input", { type: "file", multiple: true, onchange: () => { const files = [...(input.files ?? [])]; if (files.length) this.#upload(id, files); } });
    input.click?.();
  }

  /** Upload files into folder `id`, one after the other; the rows show each file's state. */
  async #upload(id, files) {
    if (!id || !files.length) return;
    if (this.#batch?.busy) { this.#actionError = this.#t("Uploads are still running."); this.render(); return; }
    this.#undo = null;
    const b = this.#batch = uploadBatch({
      api: this.#api, send: uploadSender({ base: this.apiBase ?? "" }), folder: id, files,
      describe: (e) => this.#describe(e),
      tooLarge: (max) => fill(this.#t("Larger than the {max} allowed here."), { max }),
      onchange: () => this.#renderUploads(),
    });
    this.render();
    await b.run();
    if (b.halted) { this.#renderUploads(); return; }
    this.#endBatch(b, id);
  }
  async #endBatch(b, id) {
    this.#status = batchSummary(b.rows, this.#t);
    if (b.rows.some((r) => r.status !== REFUSED && r.object)) this.#wrote();
    if (id === this.#sel) await this.#loadList(true);
    this.render();
  }

  // ---- dialogs and pickers ----------------------------------------------------------------------------

  /**
   * A question in the block: `question`, `lines`, a confirm button, "Cancel"; with `input` a text
   * field preset with it. Resolves to true (or the text) or null; Escape cancels. The focus goes
   * back where it was on Cancel.
   */
  #ask({ question, lines = [], confirm, input = null }) {
    const back = globalThis.document?.activeElement ?? null;
    return new Promise((resolve) => {
      const n = `${this.#uid}-${Math.random().toString(36).slice(2, 7)}`;
      const field = input == null ? null : el("input", { type: "text", class: "bf-input", value: input, "aria-labelledby": `bf-q-${n}` });
      if (field) field.value = input;
      const done = (v) => { this.#dialog = null; this.render(); resolve(v); if (v == null) back?.focus?.(); };
      const go = el("fluent-button", { size: "small", appearance: "primary", onclick: () => done(field ? (field.value.trim() || null) : true) }, confirm);
      const cancel = el("fluent-button", { size: "small", onclick: () => done(null) }, this.#t("Cancel"));
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-labelledby": `bf-q-${n}`, "aria-describedby": `bf-d-${n}`,
        onkeydown: (ev) => {
          if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(null); }
          else if (ev.key === "Enter" && field && ev.target === field) { ev.preventDefault?.(); go.click?.(); }
        } },
        el("strong", { id: `bf-q-${n}` }, question),
        el("div", { id: `bf-d-${n}` }, ...lines.map((l) => el("div", {}, l))),
        field, el("div", { class: "of-bar" }, go, cancel));
      this.#dialog = box;
      this.render();
      (field ?? cancel).focus?.();
    });
  }

  /** The picker of "Add…": the types the folder accepts (a selector with more than one) or the search. */
  #objectPicker(f) {
    const back = globalThis.document?.activeElement ?? null;
    return new Promise((resolve) => {
      const accepts = f.accepts;
      let type = accepts?.[0] ?? null, seq = 0;
      const list = el("ul", { class: "bf-pick", role: "listbox", "aria-label": this.#t("Add…") });
      const note = el("div", { class: "bf-pick-note", role: "status" });
      const done = (v) => { this.#dialog = null; this.render(); resolve(v); if (!v) back?.focus?.(); };
      const show = async () => {
        const mine = ++seq;
        const path = pickerPath(accepts, type, input.value);
        if (!path) { list.replaceChildren(); note.textContent = this.#t("Type a word to search."); return; }
        note.textContent = this.#t("Loading…");
        try {
          const rows = pickerRows(await (await this.#api(path)).json());
          if (mine !== seq) return;
          note.textContent = rows.length ? "" : this.#t("No entries.");
          list.replaceChildren(...rows.map((r) => el("li", { role: "option", tabindex: "0", "aria-selected": "false",
            onclick: () => done(r), onkeydown: (ev) => { if (ev.key === "Enter") { ev.preventDefault?.(); done(r); } } },
          r.title, r.type ? el("span", { class: "bf-type" }, ` ${r.type}`) : "")));
        } catch (e) { if (mine === seq) note.textContent = this.#describe(e); }
      };
      let timer = null;
      const input = el("input", { type: "search", class: "bf-input", "aria-label": this.#t("Search"), placeholder: this.#t("Search…"),
        oninput: () => { clearTimeout(timer); timer = setTimeout(show, 150); } });
      const typeSel = accepts && accepts.length > 1
        ? el("label", {}, this.#t("Type"), " ", el("select", { onchange: (ev) => { type = ev.target.value; show(); } }, ...accepts.map((t) => el("option", { value: t }, t))))
        : null;
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-label": this.#t("Add…"),
        onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(null); } } },
      el("strong", {}, this.#t("Add…")), typeSel, input, note, list,
      el("div", { class: "of-bar" }, el("fluent-button", { size: "small", onclick: () => done(null) }, this.#t("Cancel"))));
      this.#dialog = box;
      this.render();
      input.focus?.();
      show();
    });
  }

  /**
   * The picker of "File in…" and "Move to…": the folders without a parent (with a search) and
   * their subfolders on request. A folder is read when chosen: one whose `_may.file` is false
   * cannot be chosen; a coincident one carries the mark "Room". Resolves to the folder (folderView) or null.
   */
  #folderPicker(title, exclude) {
    const back = globalThis.document?.activeElement ?? null;
    return new Promise((resolve) => {
      const list = el("ul", { class: "bf-pick", role: "tree", "aria-label": this.#t(title) });
      const note = el("div", { class: "bf-pick-note", role: "status" });
      const done = (v) => { this.#dialog = null; this.render(); resolve(v); if (!v) back?.focus?.(); };
      const choose = async (id, li) => {
        note.textContent = this.#t("Loading…");
        let f;
        try { f = await this.#read(id); } catch (e) { note.textContent = this.#describe(e); return; }
        if (!takesFiling(f) || f.id === exclude) { note.textContent = this.#t("Nothing can be filed here."); li?.setAttribute?.("aria-disabled", "true"); return; }
        done(f);
      };
      const entry = (x, level) => {
        const kids = el("ul", { role: "group", hidden: true });
        const li = el("li", { role: "treeitem", "aria-level": String(level), "aria-expanded": "false", tabindex: "0" });
        const expand = el("button", { type: "button", class: "bf-expander", "aria-label": this.#t("Expand"), tabindex: "-1",
          onclick: async (ev) => {
            ev.stopPropagation?.();
            if (!kids.hidden) { kids.hidden = true; li.setAttribute("aria-expanded", "false"); return; }
            const f = await this.#read(x.id).catch(() => null);
            kids.replaceChildren(...(f?.children ?? []).map((c) => entry(c, level + 1)));
            kids.hidden = false; li.setAttribute("aria-expanded", "true");
          } }, "›");
        li.append(expand, el("span", { onclick: () => choose(x.id, li) }, x.title), x.coincident ? el("span", { class: "bf-badge" }, this.#t("Room")) : "",
          x.of ? el("span", { class: "bf-of" }, ` ${x.of}`) : "", kids);
        li.addEventListener("keydown", (ev) => {
          if (ev.target !== li) return;
          if (ev.key === "Enter") { ev.preventDefault?.(); choose(x.id, li); }
          else if (ev.key === "ArrowRight" && kids.hidden) { ev.preventDefault?.(); expand.click?.(); }
          else if (ev.key === "ArrowLeft" && !kids.hidden) { ev.preventDefault?.(); expand.click?.(); }
        });
        return li;
      };
      let seq = 0;
      const show = async () => {
        const mine = ++seq;
        note.textContent = this.#t("Loading…");
        try {
          const q = input.value.trim();
          const page = listPage(await (await this.#api(`/v1/folders${q ? `?${new URLSearchParams({ q })}` : ""}`)).json());
          if (mine !== seq) return;
          const rows = page.rows.map(rootOf).filter(Boolean);
          note.textContent = rows.length ? "" : this.#t("No entries.");
          list.replaceChildren(...rows.map((r) => entry(r, 1)));
        } catch (e) { if (mine === seq) note.textContent = this.#describe(e); }
      };
      let timer = null;
      const input = el("input", { type: "search", class: "bf-input", "aria-label": this.#t("Search"), placeholder: this.#t("Search…"),
        oninput: () => { clearTimeout(timer); timer = setTimeout(show, 150); } });
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-label": this.#t(title),
        onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(null); } } },
      el("strong", {}, this.#t(title)), input, note, list,
      el("div", { class: "of-bar" }, el("fluent-button", { size: "small", onclick: () => done(null) }, this.#t("Cancel"))));
      this.#dialog = box;
      this.render();
      input.focus?.();
      show();
    });
  }

  // ---- keyboard, menu, drag and drop -----------------------------------------------------------------

  /** The entries of the tree as shown, in order: `{id, level, node}`. */
  #visible() {
    const out = [];
    const walk = (id, level) => {
      const n = this.#nodes.get(id);
      if (!n) return;
      out.push({ id, level, node: n });
      if (!this.#open.has(id)) return;
      for (const c of this.#folders.get(id)?.children ?? []) walk(c.id, level + 1);
    };
    if (this.#root) walk(this.#root, 1);
    else for (const r of this.#roots?.rows ?? []) walk(r.id, 1);
    return out;
  }
  #expandable(id) {
    const f = this.#folders.get(id);
    if (f) return f.children.length > 0 || !!f.childrenNext;
    return this.#nodes.get(id)?.hasChildren !== false;
  }
  async #toggle(id, open = !this.#open.has(id)) {
    if (!open) { this.#open.delete(id); this.render(); return; }
    this.#open.add(id);
    this.render();
    if (!this.#folders.has(id)) { await this.#read(id).catch(() => null); this.render(); }
  }

  #treeKey(ev, id) {
    if (ev.isComposing) return;
    const vis = this.#visible(), i = vis.findIndex((v) => v.id === id);
    const to = moveIndex(ev.key, i, vis.length);
    if (to != null) { ev.preventDefault?.(); this.#focusTree = vis[to].id; this.render(); this.#focus(`t:${vis[to].id}`); return; }
    const cur = vis[i];
    if (ev.key === "ArrowRight") {
      ev.preventDefault?.();
      if (this.#expandable(id) && !this.#open.has(id)) this.#toggle(id, true);
      else if (this.#open.has(id) && vis[i + 1]?.level > cur.level) { this.#focusTree = vis[i + 1].id; this.render(); this.#focus(`t:${vis[i + 1].id}`); }
    } else if (ev.key === "ArrowLeft") {
      ev.preventDefault?.();
      if (this.#open.has(id)) this.#toggle(id, false);
      else { const p = vis.slice(0, i).reverse().find((v) => v.level < cur.level); if (p) { this.#focusTree = p.id; this.render(); this.#focus(`t:${p.id}`); } }
    } else if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault?.(); this.#choose(id, { write: true, focus: true });
    } else if (ev.key === "F2") {
      ev.preventDefault?.(); if (id === this.#sel && this.#actions("tree").some((a) => a.id === "rename")) this.#run("rename");
    } else if (ev.key === "Delete" && ev.shiftKey) {
      ev.preventDefault?.(); if (id === this.#sel && this.#actions("tree").some((a) => a.id === "rmdir")) this.#run("rmdir");
    } else this.#common(ev, "tree");
  }

  #listKey(ev, id) {
    if (ev.isComposing) return;
    const rows = this.#list?.rows ?? [], i = rows.findIndex((r) => r.id === id);
    const to = moveIndex(ev.key, i, rows.length);
    if (to != null) { ev.preventDefault?.(); this.#pick(rows[to]); return; }
    const item = rows[i];
    if (ev.key === "Enter") { ev.preventDefault?.(); this.#pick(item, { open: true }); }
    else if (ev.key === "Delete") {
      ev.preventDefault?.();
      const want = ev.shiftKey ? "delete" : "unfile";
      if (this.#actions("list").some((a) => a.id === want)) this.#run(want);
    } else this.#common(ev, "list");
  }

  /** Keys of both areas: Ctrl+Z undoes, the menu key and Shift+F10 open the context menu. */
  #common(ev, area) {
    if ((ev.ctrlKey || ev.metaKey) && (ev.key === "z" || ev.key === "Z")) { if (this.#undo) { ev.preventDefault?.(); this.#run("undo"); } }
    else if (ev.key === "ContextMenu" || (ev.shiftKey && ev.key === "F10")) { ev.preventDefault?.(); this.#openMenu(area); }
  }

  #openMenu(area) {
    const groups = this.#grouped(area);
    if (!groups.length) return;
    this.#menu = { area, groups };
    this.render();
    this.#focus("menu:0");
  }
  /** The actions of an area by group: the object group, then the folder group (each with its title). */
  #grouped(area) {
    const acts = this.#actions(area);
    return [["object", "Object"], ["folder", "Folder"]].map(([g, title]) => ({ title: this.#t(title), items: acts.filter((a) => a.group === g) })).filter((g) => g.items.length);
  }

  #dropTarget(id) {
    // the folder under the pointer is read after a short pause: its `_may` decides what it takes
    clearTimeout(this.#hover?.timer);
    this.#hover = { id, timer: setTimeout(() => { if (!this.#folders.has(id)) this.#read(id).catch(() => null); }, HOVER_MS) };
  }
  /** Whether a drop on folder `id` is taken: files by `_may.upload`, objects by `_may.file` (unknown: yes). */
  #takes(id, files) {
    const f = this.#folders.get(id) ?? { id, frozen: false, may: this.#nodes.get(id)?.may ?? null };
    return files ? takesUpload(f, { readOnly: this.#readOnly.has(id) }) : takesFiling(f) && !this.#readOnly.has(id);
  }
  async #drop(ev, id) {
    ev.preventDefault?.();
    const dt = ev.dataTransfer;
    const files = [...(dt?.files ?? [])];
    if (files.length) { if (this.#takes(id, true)) this.#upload(id, files); return; }
    const object = dt?.getData?.(UUID_OBJECT);
    if (!isId(object) || !this.#takes(id, false)) return;
    let f = this.#folders.get(id);
    if (!f) f = await this.#read(id).catch(() => null);
    if (!f) return;
    // dragging between folders files in addition: the source keeps the entry
    if (await this.#file(f, object)) this.#say(fill(this.#t("Filed in {name}."), { name: f.title }));
  }
  #dragOver(ev, id) {
    const types = [...(ev.dataTransfer?.types ?? [])];
    const files = types.includes("Files");
    if (!files && !types.includes(UUID_OBJECT)) return;
    if (this.#takes(id, files)) { ev.preventDefault?.(); if (ev.dataTransfer) ev.dataTransfer.dropEffect = "copy"; }
  }

  #focus(key) { queueMicrotask(() => this.#focusNow(key)); }

  // ---- rendering -------------------------------------------------------------------------------------

  #busy() { this.render(); }

  render() {
    // drawn anew, the element that had the focus keeps it (the search field is the same element),
    // an entry of the tree or the list gets it back by its key
    const active = globalThis.document?.activeElement;
    const had = active && active !== this && this.contains?.(active) ? active : null;
    const key = had?.closest?.("[data-key]")?.getAttribute?.("data-key") ?? null;
    this.#draw();
    if (had && !had.isConnected && key) this.#focusNow(key);
    else if (had && had.isConnected && globalThis.document?.activeElement !== had) had.focus?.();
  }
  #focusNow(key) {
    for (const e of this.querySelectorAll?.("[data-key]") ?? []) if (e.getAttribute?.("data-key") === key) { e.focus?.(); return; }
  }
  #draw() {
    const T = this.#t;
    this.dataset.detail = this.detail;
    if (!this.#started || this.#supported === null) {
      this.setAttribute("aria-busy", "true");
      this.replaceChildren(el("p", { class: "bf-note" }, T("Loading…")));
      return;
    }
    this.removeAttribute?.("aria-busy");
    if (this.#supported === false) { this.replaceChildren(el("p", { class: "bf-note" }, T("Not available on this server"))); return; }
    const kids = [this.#head(), el("div", { class: "bf-body" }, this.#tree(), this.#listArea(), this.detail === "pane" ? this.#paneArea() : null)];
    this.replaceChildren(...kids.filter(Boolean));
  }

  #head() {
    const T = this.#t, f = this.#cur;
    if (!f || this.#gone) return el("div", { class: "bf-head" }, el("h3", { class: "bf-title" }, f?.title ?? (this.#sel ? "" : T("Folders"))));
    const desc = `bf-room-${this.#uid}`;
    // the way from the root (or the top) to the folder, as links
    const from = this.#root ? f.path.findIndex((s) => s.id === this.#root) : 0;
    const steps = from < 0 ? [] : f.path.slice(from);
    const crumbs = steps.length ? el("nav", { class: "bf-crumbs", "aria-label": T("Path") },
      ...steps.flatMap((s) => [
        el("a", { href: withFolder(globalThis.location?.hash ?? "", s.id === this.#root ? null : s.id), onclick: (ev) => { ev.preventDefault?.(); this.#choose(s.id, { write: true, focus: true }); } }, s.title), " › "])) : null;
    return el("div", { class: "bf-head" }, crumbs,
      el("h3", { class: "bf-title" }, f.title),
      f.frozen ? el("span", { class: "bf-badge" }, T("Frozen")) : null,
      f.coincident ? el("span", { class: "bf-badge", tabindex: "0", title: T("Whatever is filed here is shared with everyone who has rights in this room"), "aria-describedby": desc }, T("Room"),
        el("span", { id: desc, class: "sr-only" }, T("Whatever is filed here is shared with everyone who has rights in this room"))) : null,
      // the seats of the room: on the room's object (a coincident folder is its room)
      f.coincident && f.kind && this.#seats ? el("a", { class: "bf-seats", href: `#a=_id&n=o:${f.room ?? f.id}` }, T("Seats")) : null);
  }

  #tree() {
    const T = this.#t;
    const nav = el("nav", { class: "bf-tree", "aria-label": T("Folders") });
    if (!this.#root) {
      // the same field on every drawing, so that it keeps the focus and what is typed
      const slot = this.#rootsInput ??= el("input", { type: "search", class: "bf-input", "aria-label": T("Search"), placeholder: T("Search…"),
        oninput: (ev) => { clearTimeout(this.#rootTimer); this.#rootTimer = setTimeout(() => this.#loadRoots(true, ev.target.value), 300); },
        onkeydown: (ev) => { if (ev.key === "Enter") { ev.preventDefault?.(); clearTimeout(this.#rootTimer); this.#loadRoots(true, ev.target.value); } } });
      nav.append(slot);
    }
    const vis = this.#visible();
    const focusId = vis.some((v) => v.id === this.#focusTree) ? this.#focusTree : vis.some((v) => v.id === this.#sel) ? this.#sel : vis[0]?.id;
    const tree = el("ul", { role: "tree", class: "bf-nodes", "aria-label": T("Folders"), "aria-busy": this.#roots?.loading ? "true" : null });
    for (const v of vis) {
      const exp = this.#expandable(v.id), open = this.#open.has(v.id);
      const n = v.node;
      const li = el("li", { role: "treeitem", class: `bf-node${v.id === this.#sel ? " selected" : ""}`, "data-key": `t:${v.id}`, "aria-level": String(v.level),
        "aria-selected": v.id === this.#sel ? "true" : "false", "aria-expanded": exp ? String(open) : null, tabindex: v.id === focusId ? "0" : "-1",
        style: `padding-inline-start: ${(v.level - 1) * 16}px`,
        onclick: () => this.#choose(v.id, { write: true, focus: true }),
        onkeydown: (ev) => { if (ev.target === li) this.#treeKey(ev, v.id); },
        oncontextmenu: (ev) => { ev.preventDefault?.(); if (v.id !== this.#sel) this.#choose(v.id, { write: true }); else this.#openMenu("tree"); },
        ondragover: (ev) => { this.#dropTarget(v.id); this.#dragOver(ev, v.id); },
        ondrop: (ev) => this.#drop(ev, v.id) },
      el("span", { class: "bf-expander", "aria-hidden": "true", onclick: (ev) => { ev.stopPropagation?.(); if (exp) this.#toggle(v.id); } }, exp ? (open ? "⌄" : "›") : ""),
      el("span", { class: "bf-node-title" }, n.title || "…"),
      // a root of the tree of all folders: the object it belongs to as a second line
      n.of ? el("span", { class: "bf-of" }, ` ${n.of}`) : null,
      this.#fail.has(v.id) && v.id !== this.#sel && open ? el("span", { class: "error" }, ` ${this.#describe(this.#fail.get(v.id))}`) : null);
      tree.append(li);
    }
    nav.append(tree);
    if (!this.#root) {
      const r = this.#roots;
      if (r?.error) nav.append(el("div", { class: "error", role: "alert" }, this.#describe(r.error)), el("fluent-button", { size: "small", onclick: () => this.#loadRoots(!r.rows.length) }, T("Try again")));
      else if (r && !r.loading && !r.rows.length) nav.append(el("p", { class: "bf-note" }, r.q ? fill(T("No hits for “{q}”"), { q: r.q }) : T("No entries.")));
      if (r?.next && !r.error) nav.append(el("fluent-button", { size: "small", onclick: () => this.#loadRoots(false) }, T("Load more")));
      if (r?.loading) nav.append(el("p", { class: "bf-note", role: "status" }, T("Loading…")));
    }
    return nav;
  }

  #toolbar() {
    const T = this.#t;
    const groups = [...this.#grouped("list"), ...this.#grouped("tree")];
    // one group per title: the entry actions and the folder actions of the same group side by side
    const merged = [];
    for (const g of groups) { const m = merged.find((x) => x.title === g.title); if (m) m.items.push(...g.items); else merged.push({ title: g.title, items: [...g.items] }); }
    // the object group first, then the folder group
    merged.sort((a, b) => (a.title === T("Object") ? -1 : b.title === T("Object") ? 1 : 0));
    if (!merged.length) return null;
    return el("div", { class: "bf-toolbar", role: "toolbar", "aria-label": T("Actions") },
      ...merged.map((g) => el("div", { class: "bf-group", role: "group", "aria-label": g.title },
        el("span", { class: "bf-group-title", "aria-hidden": "true" }, g.title),
        ...g.items.map((a) => el("fluent-button", { size: "small", disabled: this.#busyAct() ? true : null, onclick: () => this.#run(a.id) }, a.label)))));
  }

  #menuArea() {
    const m = this.#menu;
    if (!m) return null;
    const items = m.groups.flatMap((g) => g.items);
    let k = 0;
    const close = () => { this.#menu = null; this.render(); this.#focus(m.area === "tree" ? `t:${this.#sel}` : `i:${this.#item}`); };
    return el("div", { class: "bf-menu", role: "menu", "aria-label": this.#t("Actions"),
      onkeydown: (ev) => {
        const i = items.findIndex((_, j) => ev.target?.getAttribute?.("data-key") === `menu:${j}`);
        const to = moveIndex(ev.key, i, items.length);
        if (to != null) { ev.preventDefault?.(); this.#focus(`menu:${to}`); }
        else if (ev.key === "Escape" || ev.key === "Tab") { ev.preventDefault?.(); close(); }
      } },
    ...m.groups.flatMap((g, gi) => [
      gi > 0 ? el("div", { role: "separator" }) : null,
      el("div", { role: "group", "aria-label": g.title }, ...g.items.map((a) => el("div", { role: "menuitem", tabindex: "-1", "data-key": `menu:${k++}`,
        onclick: () => this.#run(a.id), onkeydown: (ev) => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.#run(a.id); } } }, a.label))),
    ]));
  }

  #listArea() {
    const T = this.#t;
    const box = el("section", { class: "bf-list", "aria-label": T("Contents"),
      ondragover: (ev) => { if (this.#sel) this.#dragOver(ev, this.#sel); },
      ondrop: (ev) => { if (this.#sel) this.#drop(ev, this.#sel); } });
    if (!this.#sel) { box.append(el("p", { class: "bf-note" }, this.#root ? T("Loading…") : T("Select a folder."))); return box; }
    if (this.#gone) {
      box.append(el("p", { class: "bf-note", role: "status" }, T("This folder is not available to you.")));
      if (this.#root && this.#sel !== this.#root) box.append(el("a", { href: withFolder(globalThis.location?.hash ?? "", null), onclick: (ev) => { ev.preventDefault?.(); this.#choose(this.#root, { write: true, focus: true }); } }, T("To the root")));
      if (this.#status) box.append(el("p", { class: "bf-status", role: "status" }, this.#status));
      return box;
    }
    if (this.#loadError) {
      box.append(el("div", { class: "error", role: "alert" }, this.#describe(this.#loadError)),
        el("fluent-button", { size: "small", onclick: () => { this.#loadError = null; this.#reload(); } }, T("Try again")));
      return box;
    }
    const l = this.#list ?? { rows: [], hidden: 0, loading: true, q: "" };
    box.append(...[this.#toolbar(), this.#menuArea(), this.#dialog].filter(Boolean));
    box.append(this.#slot());
    if (l.error) {
      box.append(el("div", { class: "error", role: "alert" }, this.#describe(l.error)), el("fluent-button", { size: "small", onclick: () => this.#loadList(true) }, T("Try again")));
    } else {
      const filter = !this.#search ? loadedFilter(l.q) : null;
      const rows = filter ? l.rows.filter((r) => filter({ displayName: r.title, badge: r.type })) : l.rows;
      const list = el("ul", { role: "listbox", class: "bf-items", "aria-label": T("Contents"), "aria-busy": l.loading ? "true" : null });
      const tabStop = rows.some((r) => r.id === this.#item) ? this.#item : rows[0]?.id;
      for (const r of rows) {
        const li = el("li", { role: "option", class: `bf-item${r.deleted ? " deleted" : ""}${r.id === this.#item ? " selected" : ""}`, "data-key": `i:${r.id}`,
          "aria-selected": r.id === this.#item ? "true" : "false", "aria-disabled": r.deleted ? "true" : null, tabindex: r.id === tabStop ? "0" : "-1",
          draggable: r.deleted ? null : "true",
          onclick: () => this.#pick(r), ondblclick: () => this.#pick(r, { open: true }),
          onkeydown: (ev) => { if (ev.target === li) this.#listKey(ev, r.id); },
          oncontextmenu: (ev) => { ev.preventDefault?.(); this.#pick(r); this.#openMenu("list"); },
          ondragstart: (ev) => { ev.dataTransfer?.setData?.(UUID_OBJECT, r.id); ev.dataTransfer?.setData?.("text/plain", r.title); } },
        el("span", { class: `bf-icon${r.folder ? " folder" : ""}`, "aria-hidden": "true" }),
        el("span", { class: "bf-item-title" }, r.title), r.deleted ? el("span", { class: "bf-deleted" }, ` (${T("deleted")})`) : null,
        r.type ? el("span", { class: "bf-type" }, ` ${r.type}`) : null, r.folder ? el("span", { class: "bf-arrow", "aria-hidden": "true" }, " →") : null);
        list.append(li);
      }
      const st = listState({ rows: rows.length, hidden: l.hidden, q: l.q }, T);
      box.append(list);
      if (st.empty) box.append(el("p", { class: "bf-note", "data-key": "empty", tabindex: "-1" }, st.empty));
      if (st.noHits) box.append(el("p", { class: "bf-note", "data-key": "empty", tabindex: "-1" }, st.noHits));
      if (st.hidden) box.append(el("p", { class: "bf-hidden", role: "note" }, st.hidden));
      if (l.loading) box.append(el("p", { class: "bf-note" }, T("Loading…")));
      if (l.moreError) box.append(el("div", { class: "error", role: "alert" }, this.#describe(l.moreError)));
      if (l.next && !l.loading) box.append(el("fluent-button", { size: "small", onclick: () => this.#loadList(false) }, T("Load more")));
    }
    if (this.#actionError) box.append(el("div", { class: "error", role: "alert" }, this.#actionError));
    // the result of an own action; "Undo" beside it (not inside the live region)
    box.append(el("div", { class: "bf-result" }, el("span", { class: "bf-status", role: "status" }, this.#status),
      this.#undo ? el("fluent-button", { size: "small", "data-key": "undo", onclick: () => this.#run("undo") }, T("Undo")) : null));
    box.append(this.#uploads ??= el("div", { class: "bf-uploads" }));
    this.#renderUploads();
    return box;
  }
  #uploads = null;
  #slotEl = null;
  #rootTimer = null;
  #rootsInput = null;

  /** The search slot over the list: the server searches with `list-search`, else only what is loaded is filtered. */
  #slot() {
    const s = this.#slotEl ??= (() => {
      const x = globalThis.document.createElement("base-search-slot");
      x.setAttribute?.("label", this.#t("Search in this folder"));
      x.search = (text, signal) => {
        if (!this.#search) { this.#list = { ...(this.#list ?? {}), q: text }; this.render(); const f = loadedFilter(text); const rows = (this.#list?.rows ?? []); return Promise.resolve({ items: f ? rows.filter((r) => f({ displayName: r.title, badge: r.type })) : rows, loaded: rows.length }); }
        return this.#loadList(true, { q: text, signal }).then((l) => (l ? { items: l.rows, more: !!l.next } : null));
      };
      x.addEventListener?.("clear", () => { if (this.#list?.q) this.#loadList(true, { q: "" }); });
      return x;
    })();
    if (this.#search) s.removeAttribute?.("loaded"); else s.setAttribute?.("loaded", "");
    return s;
  }

  #renderUploads() {
    const box = this.#uploads, b = this.#batch;
    if (!box) return;
    if (!b) { box.replaceChildren(); return; }
    const T = this.#t;
    const rows = b.rows.map((r, i) => el("li", { class: "bf-upload" },
      el("span", { class: "bf-upload-name" }, r.name), " ",
      r.status === UPLOADING ? el("span", { role: "progressbar", "aria-valuenow": String(Math.round(r.percent)), "aria-valuemin": "0", "aria-valuemax": "100", "aria-label": r.name }, statusText(r, T)) : el("span", {}, statusText(r, T)),
      r.message ? el("div", { class: "error" }, r.message) : null,
      r.status === WAITING || r.status === UPLOADING ? el("fluent-button", { size: "small", onclick: () => b.cancel(i) }, T("Cancel")) : null));
    box.replaceChildren(...[el("ul", { "aria-label": T("Upload…") }, ...rows),
      b.halted ? el("div", { class: "error", role: "alert" }, b.halted.message, " ", el("fluent-button", { size: "small", onclick: async () => { await b.resume(); if (!b.halted) this.#endBatch(b, this.#sel); else this.#renderUploads(); } }, T("Try again"))) : null].filter(Boolean));
  }

  #paneArea() {
    const T = this.#t, p = this.#pane;
    const box = el("section", { class: "bf-pane", "aria-label": T("Details") });
    if (!p) return box;
    const item = this.#itemById(p.id);
    box.append(el("h3", {}, item?.title ?? p.data?.types?.[0]?.displayName ?? p.id));
    if (p.error) box.append(el("div", { class: "error" }, p.error.status === 404 ? T("The object is no longer available to you.") : this.#describe(p.error)));
    else if (!p.data) box.append(el("p", { class: "bf-note" }, T("Loading…")));
    else {
      const rows = (p.data.parts ?? []).flatMap((part) => Object.entries(part.attributes ?? {}).map(([k, v]) => el("tr", {}, el("th", { scope: "row" }, k), el("td", {}, typeof v === "object" ? JSON.stringify(v) : String(v)))));
      if (rows.length) box.append(el("table", { class: "bf-attrs" }, el("tbody", {}, ...rows)));
    }
    box.append(el("a", { class: "link", href: `#a=_id&n=o:${p.id}` }, T("Open")));
    return box;
  }
}
customElements.define("base-folder", BaseFolder);


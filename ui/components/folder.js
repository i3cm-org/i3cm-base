import { el } from "../lib/dom.js";
import "./search-slot.js";
import { frameTexts, fill } from "../lib/frame-texts.js";
import { serverFeatures } from "../lib/features.js";
import { listSearch, loadedFilter, aborted } from "../lib/search-slot.js";
import { describeFailure } from "../lib/failure.js";
import { ProtectionCache, PROTECT_FEATURE } from "../lib/room-protect.js";
import { deleteSummary, deleteLines, folderCount, folderLine } from "../lib/deleting.js";
import { referencedRefusal } from "../lib/blockers.js";
import { blockersList, objectGone, readAnswer } from "../lib/delete-dialog.js";
import { protectedRefusal } from "./room-protect.js";
import {
  FOLDER_FEATURE, FOLDER_STATE, folderDetail, isId, objectAddress, addressFolder, withFolder, folderPage, readerOf,
  folderView, childrenPath, childrenPage, chainOf, underRoot, itemOf, listPage, rootOf, listState, folderActions, itemActions,
  undoable, takesUpload, takesFiling, movePlan, pickerPath, pickerRows, rmdirTexts, unfileQuestion, fileQuestion,
  refusal, focusAfter, moveIndex, readPages, typeLabel,
} from "../lib/folders.js";
import { uploadBatch, uploadSender, statusText, batchSummary, UPLOADING, WAITING, FILED, REFUSED } from "../lib/uploading.js";

const UUID_OBJECT = "application/x-i3cm-object";
/** The folder an entry is dragged from (dropping it there again files nothing). */
const SOURCE_FOLDER = "application/x-i3cm-folder";
const HOVER_MS = 300;
/** A change of someone else (`i3cm-changed`) is read after this pause; changes within it are read once. */
const CHANGED_MS = 250;
let blocks = 0;
const enc = encodeURIComponent;
/** A random key for `Idempotency-Key` (crypto.randomUUID needs a secure context). */
const idempotencyKey = () => globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
/** A value of an attribute as the detail area shows it: text, a list, an amount, a text's content. */
function shown(v) {
  if (v == null) return "";
  if (Array.isArray(v)) return v.map(shown).join(", ");
  if (typeof v === "object") {
    if (v.amount != null && v.currency) return `${v.amount} ${v.currency}`;
    if (typeof v.content === "string") return v.content;
    if (typeof v.title === "string") return v.title;
    if (typeof v.displayName === "string") return v.displayName;
    return JSON.stringify(v);
  }
  return String(v);
}

/**
 * <base-folder folder="<id>" detail="pane|page|none">: a folder of the kernel (`base:Folder`) in a
 * page. Left the tree of folders (the root from `folder`, its compartments, then its free
 * subfolders; without `folder` the readable folders without a parent), right the list of what is
 * filed in the folder selected, with the line about entries the person cannot read. Actions:
 * buttons above the list in the groups "Object" and "Folder" and the same entries in a context
 * menu; files are uploaded with "Upload…" or dropped on the list or a folder of the tree.
 * The address parameter `fo=<id>` names the folder selected (none: the root).
 * Properties: `api` and `apiBase` (set by the frame), `t` (texts; default the frame's), `lang`,
 * `context` (the entry selected, read only), `selected` (the folder selected), `rootId` (the
 * root), `uploading` (files are being uploaded). Methods: `owns()` (the entry of the history shown
 * is one of this block's folders), `cancelUploads()`. Event `select` (detail: the context of the
 * entry, or null).
 * A server whose `GET /v1/version` does not name the feature `folders` gets only the note
 * "Not available on this server" and no further request; a version that cannot be read shows the
 * failure and "Try again".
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
  #gen = 0;               // a new start (another api or root) ends what an older one still reads
  #page = null;           // the page this block stands on (folderPage of the address at the start)
  #supported = null;      // null: not known yet; false: the server has no folders
  #featureError = null;   // the version could not be read
  #seats = false;         // the server has seats (the link "Seats" of a coincident folder with a kind)
  #protect = null;        // the server has protected rooms: their protection, read once per room shown (lib/room-protect.js)
  #lockDraw = false;      // a drawing for marks read meanwhile is queued
  #search = false;        // the server's lists take `q`
  #root = null;           // the id of the attribute `folder`, or null (the roots)
  #roots = null;          // without `folder`: { rows, next, pages, q, error, loading }
  #pinned = new Set();    // without `folder`: tops of folders opened by address that are not among the roots loaded
  #folders = new Map();   // id -> folderView (read)
  #nodes = new Map();     // id -> tree entry {id, title, compartment, hasChildren, may}
  #fail = new Map();      // id -> error of reading the folder (its children)
  #moreFail = new Map();  // id -> error of reading more subfolders
  #open = new Set();      // expanded ids
  #sel = null;            // the folder selected
  #nav = 0;               // a newer choice of a folder ends every older one still reading
  #gone = false;          // the folder selected is not available (404)
  #loadError = null;      // reading the folder selected failed otherwise
  #readOnly = new Set();  // folders the kernel would not let the block change (folder.coincident)
  #list = null;           // { rows, hidden, next, pages, q, loading, error, moreError }
  #item = null;           // the entry selected (id)
  #focusTree = null;      // the tree entry with the roving tab stop
  #context = null;
  #status = "";
  #undo = null;           // { folder, object, title }
  #acting = false;        // an action runs (its dialog is open): no second one
  #refocus = null;        // the key the focus goes back to when the action ends
  #back = null;           // the data-key of what started the action (the focus goes back there on Cancel)
  #dialog = null;         // the element of an open dialog
  #dialogClose = null;    // closes it as cancelled
  #dialogItem = null;     // the entry the dialog is about (another selection closes it)
  #actionError = null;
  #actionRoom = null;    // the link to the protecting room under a refusal `room.protected`
  #statusRoom = null;    // the same under a refusal said in the result line: { text, node }, shown while that text stands
  #batch = null;
  #uploadView = null;     // the rows of the batch shown: { batch, list, rows, halt, haltText }
  #menu = null;           // { area, groups }
  #listSeq = 0;
  #pane = null;           // { id, data, error }
  #hover = null;
  #dragFrom = null;       // the folder an entry of this block is dragged from
  #changedTimer = null;
  #fileInput = null;
  #uploads = null;
  #slotEl = null;
  #rootTimer = null;
  #rootsInput = null;
  #statusEl = null;
  #errorEl = null;
  #onPop = () => { if (this.owns()) this.#fromAddress(); };
  #onChanged = (ev) => {
    if (ev.target === this || !this.#supported) return;
    // a burst of changes is read once
    clearTimeout(this.#changedTimer);
    this.#changedTimer = setTimeout(() => this.#reload(), CHANGED_MS);
  };
  #onUnload = (ev) => { if (this.#batch?.busy) { ev.preventDefault?.(); ev.returnValue = ""; } };

  constructor() {
    super();
    // files dropped anywhere on the block never open in the browser (a refused target says so)
    this.addEventListener?.("dragover", (ev) => {
      if (!this.#hasFiles(ev) || ev.defaultPrevented) return;
      ev.preventDefault?.();
      if (ev.dataTransfer) ev.dataTransfer.dropEffect = "none";
    });
    this.addEventListener?.("drop", (ev) => { if (this.#hasFiles(ev)) ev.preventDefault?.(); });
  }

  get api() { return this.#api; }
  set api(fn) {
    if (fn === this.#api) return;
    this.#api = fn;
    if (this.#started) { this.#started = false; this.#reset(); }
    if (this.isConnected) this.#start();
  }
  get t() { return this.#t; }
  set t(fn) { this.#t = typeof fn === "function" ? fn : frameTexts; this.#uploadView = null; this.render(); }
  /** The context of the entry selected: `{id, title, type, types, folder}` (null while none is). */
  get context() { return this.#context; }
  /** The id of the folder selected. */
  get selected() { return this.#sel; }
  /** The root of the tree (the attribute `folder`), or null. */
  get rootId() { return this.#root; }
  get detail() { return folderDetail(this.getAttribute?.("detail")); }
  /** Whether files are being uploaded (leaving the page cancels them). */
  get uploading() {
    // files that wait or run and can still be cancelled (a cancelled batch is not uploading, even
    // before its loop has ended; a file being filed is sent already and ends by itself)
    const b = this.#batch;
    return !!b && !b.halted && b.rows.some((r, i) => (r.status === WAITING || r.status === UPLOADING) && !b.filing?.(i));
  }
  /** Cancel every upload still waiting or running. */
  cancelUploads() { this.#batch?.cancelAll(); }
  /**
   * The frame stays on this page after the person declined leaving it (Back or Forward): `url`
   * becomes a new entry of the history again, marked as this block's, as its own entries are.
   */
  stay(url) {
    const s = String(url ?? ""), i = s.indexOf("#");
    globalThis.history?.pushState?.({ [FOLDER_STATE]: withFolder(i < 0 ? "" : s.slice(i), null) }, "", s);
  }

  connectedCallback() {
    globalThis.window?.addEventListener?.("popstate", this.#onPop);
    globalThis.window?.addEventListener?.("beforeunload", this.#onUnload);
    globalThis.document?.addEventListener?.("i3cm-changed", this.#onChanged);
    if (!this.#started) this.render();
    if (this.#api) this.#start();
  }
  disconnectedCallback() {
    globalThis.window?.removeEventListener?.("popstate", this.#onPop);
    globalThis.window?.removeEventListener?.("beforeunload", this.#onUnload);
    globalThis.document?.removeEventListener?.("i3cm-changed", this.#onChanged);
    clearTimeout(this.#changedTimer);
    // taken out of the page (not only moved): the uploads end with it
    queueMicrotask(() => { if (!this.isConnected) this.cancelUploads(); });
  }
  attributeChangedCallback(name, before, after) {
    if (before === after || !this.#started) return;
    if (name === "folder") { this.#started = false; this.#reset(); this.#start(); }
    else this.render();
  }
  #reset() {
    this.#gen++; this.#nav++;
    this.#folders.clear(); this.#nodes.clear(); this.#fail.clear(); this.#moreFail.clear(); this.#open.clear(); this.#pinned.clear();
    this.#sel = null; this.#list = null; this.#item = null; this.#roots = null; this.#gone = false; this.#loadError = null;
    this.#undo = null; this.#status = ""; this.#statusRoom = null; this.#actionError = null; this.#actionRoom = null; this.#menu = null; this.#pane = null; this.#context = null;
    this.#closeDialog();
    this.#supported = null; this.#featureError = null;
    this.#protect = null;
  }

  // ---- start and the address ----------------------------------------------------------------------

  async #start() {
    if (this.#started || !this.#api) return;
    this.#started = true;
    const gen = ++this.#gen;
    const live = () => gen === this.#gen && this.isConnected;
    const a = this.getAttribute?.("folder");
    this.#root = isId(a) ? a.toLowerCase() : null;
    if (a && !this.#root) console.warn(`i3cm: <base-folder folder="${a}">: not a folder id; the block shows the folders without a parent`);
    this.#page = folderPage(globalThis.location?.hash ?? "");
    this.#supported = null; this.#featureError = null;
    this.render();
    let features;
    try { features = await serverFeatures(this.#api); }
    catch (e) {
      if (!live()) return;
      // the version could not be read: not "no folders", a failure with "Try again"
      this.#featureError = e; this.render(); return;
    }
    if (!live()) return;
    const ok = features.has(FOLDER_FEATURE);
    this.#seats = features.has("seats");
    this.#protect = features.has(PROTECT_FEATURE) ? new ProtectionCache(this.#api, async () => true) : null;
    this.#supported = ok;
    if (!ok) { this.render(); return; }
    listSearch(this.#api).then((s) => { if (gen === this.#gen) { this.#search = s; this.render(); } });
    // the entry the block starts on is its own: Back to it selects the folder of its address
    this.#mark("replaceState", globalThis.location?.hash ?? "");
    // the root is shown expanded: its compartments and subfolders at once
    if (this.#root) { this.#node({ id: this.#root, title: "", compartment: false, hasChildren: null, may: null }); this.#open.add(this.#root); }
    else this.#loadRoots(true);
    await this.#fromAddress();
  }
  #retryStart() { this.#started = false; this.#featureError = null; this.#start(); }

  #mark(method, hash) {
    const h = globalThis.history;
    if (!h?.[method]) return;
    const state = h.state && typeof h.state === "object" ? h.state : {};
    h[method]({ ...state, [FOLDER_STATE]: withFolder(hash, null) }, "", hash || globalThis.location?.href);
  }
  /**
   * Whether the entry of the history shown is one this block wrote or marked on its own page (Back
   * and Forward between its folders): the mark of the entry, the address without `fo`, and the
   * page of the address the block stands on all agree.
   */
  owns() {
    const h = globalThis.history, loc = globalThis.location;
    if (!this.#supported || !this.isConnected || !h || !loc) return false;
    return h.state?.[FOLDER_STATE] === withFolder(loc.hash, null) && folderPage(loc.hash) === this.#page;
  }
  /** The other blocks of the page, in order (this one among them). */
  #siblings() {
    const all = this.getRootNode?.()?.querySelectorAll?.("base-folder");
    return all && all.length ? [...all] : [this];
  }

  /** Select the folder of the address (`fo`), or the root. A newer choice ends it. */
  async #fromAddress() {
    const nav = ++this.#nav;
    const live = () => nav === this.#nav && this.isConnected;
    const fo = addressFolder(globalThis.location?.hash ?? "");
    const target = fo ?? this.#root;
    if (!target) { if (this.#sel) this.#choose(null); return; }
    if (!fo || fo === this.#root) { this.#choose(target); return; }
    let f = null, error = null;
    try { f = await this.#read(fo); } catch (e) { error = e; }
    if (!live()) return;
    // the way from the top: `path` and the folder itself
    const chain = f ? chainOf(f) : [fo];
    const siblings = this.#siblings();
    if (siblings.length > 1 && siblings[readerOf(siblings.map((b) => b.rootId), chain)] !== this) {
      // another block reads this address: this one shows its root
      // the root, else the folder shown read anew (a choice still running was overtaken)
      if (this.#root) this.#choose(this.#root);
      else if (this.#sel) this.#choose(this.#sel);
      return;
    }
    if (f && !underRoot(this.#root, chain)) {
      // a folder outside this block's root: the root, and the address without `fo`
      this.#mark("replaceState", withFolder(globalThis.location?.hash ?? "", null));
      this.#choose(this.#root);
      return;
    }
    if (f) { await this.#openTo(chain); if (!live()) return; }
    this.#choose(fo, { error });
  }

  /** Expand the tree along `chain` (ids from the top) down to the folder before its last. */
  async #openTo(chain) {
    const from = this.#root ? Math.max(0, chain.indexOf(this.#root)) : 0;
    for (const id of chain.slice(from, -1)) {
      if (!this.#folders.has(id)) await this.#read(id).catch(() => null);
      this.#open.add(id);
    }
    if (!this.#root && chain.length) {
      // without `folder`: the top of the way is shown also when it is not among the roots loaded
      const top = this.#folders.get(chain[0]);
      if (top) { this.#node({ id: top.id, title: top.title, compartment: false, hasChildren: null, may: top.may }); this.#pinned.add(top.id); }
    }
  }

  // ---- reading -----------------------------------------------------------------------------------

  #node(n) {
    const before = this.#nodes.get(n.id);
    this.#nodes.set(n.id, before ? { ...before, ...n, title: n.title || before.title, compartment: !!n.compartment || !!before.compartment } : n);
  }

  /**
   * Read a folder (`GET /v1/folders/{id}`) and, where it has any, the first page of its subfolders
   * (`GET /v1/folders/{id}/children`); keep it and its children as tree entries.
   */
  async #read(id) {
    const gen = this.#gen;
    try {
      const answer = await (await this.#api(`/v1/folders/${enc(id)}`)).json();
      const page = answer?.hasChildren === true ? await (await this.#api(childrenPath(id))).json() : null;
      const f = folderView(answer, this.lang, page);
      if (!f) throw new Error(this.#t("The answer of the server could not be read."));
      if (gen !== this.#gen) return f;
      this.#folders.set(f.id, f);
      this.#fail.delete(f.id);
      this.#node({ id: f.id, title: f.title, compartment: f.compartment, hasChildren: f.hasChildren || f.children.length > 0, may: f.may, of: f.of, coincident: f.coincident });
      for (const c of f.children) this.#node(c);
      return f;
    } catch (e) {
      if (gen === this.#gen) this.#fail.set(id, e);
      throw e;
    }
  }

  /** More subfolders of `id` than the first page listed (`childrenNext`): the next page of them. */
  async #moreChildren(id) {
    const f = this.#folders.get(id);
    if (!f?.childrenNext) return;
    this.#moreFail.delete(id);
    let last = null;
    try {
      // a cursor the server does not know any more: the subfolders anew from the first page, as many
      // pages as were shown (the compartments of the folder answer stay first)
      const pages = f.childrenPages ?? 1;
      const got = await readPages(async (c) => childrenPage(await (await this.#api(childrenPath(id, c))).json(), this.lang),
        { rows: f.children, next: f.childrenNext, pages, upTo: pages + 1, rowsOf: (p) => p.children, base: f.children.filter((c) => c.compartment),
          stale: () => this.#folders.get(id) !== f });
      if (!got) return;
      const shown = new Set(f.children.map((c) => c.id));
      const added = got.rows.filter((c) => !shown.has(c.id));
      for (const c of got.rows) this.#node(c);
      this.#folders.set(id, { ...f, children: got.rows, childrenNext: got.next, childrenPages: got.pages });
      if (added[0]) { this.#focusTree = added[0].id; this.render(); this.#focus(`t:${added[0].id}`); return; }
      // nothing new: the entry "More subfolders…" again, else the last subfolder, else the folder itself
      last = got.next ? null : got.rows.at(-1)?.id ?? id;
    } catch (e) {
      // the failure of a reading no longer wanted (the folder was read anew meanwhile) is dropped
      if (this.#folders.get(id) !== f) return;
      this.#moreFail.set(id, e);
    }
    this.render();
    if (last) { this.#focusTree = last; this.render(); this.#focus(`t:${last}`); } else this.#focus(`more:${id}`);
  }

  /** The roots of `GET /v1/folders` (without `folder`), the first page anew or the next one. */
  async #loadRoots(fresh, q = this.#roots?.q ?? "") {
    const r = this.#roots = fresh ? { rows: [], next: null, pages: 0, q, error: null, loading: true } : { ...this.#roots, loading: true, error: null };
    this.render();
    try {
      const read = async (cursor) => {
        const qs = new URLSearchParams({ ...(q.trim() ? { q: q.trim() } : {}), ...(cursor ? { cursor } : {}) });
        return listPage(await (await this.#api(`/v1/folders${qs.toString() ? `?${qs}` : ""}`)).json());
      };
      // a cursor the server does not know any more: the roots anew from the first page, as many pages as were shown
      const pages = fresh ? 0 : (r.pages ?? 1);
      const got = await readPages(read, { rows: fresh ? [] : r.rows, next: fresh ? null : r.next, pages, upTo: pages + 1,
        rowsOf: (p) => p.rows.map(rootOf), stale: () => this.#roots !== r });
      if (!got) return;
      for (const x of got.rows) this.#node({ id: x.id, title: x.title, compartment: false, hasChildren: x.hasChildren, may: x.may, coincident: x.coincident, of: x.of });
      this.#roots = { ...r, rows: got.rows, next: got.next, pages: got.pages, loading: false };
    } catch (e) {
      if (this.#roots === r) this.#roots = { ...r, loading: false, error: e };
    }
    this.render();
  }

  /**
   * The list of the folder selected: the first page anew (`fresh`) or the next one; `q` the search
   * text; `pages` how many pages to read at once (reading anew what was loaded before);
   * `keepItem`: the caller selects the entry afterwards (an entry that left the list).
   */
  async #loadList(fresh, { q = this.#list?.q ?? "", signal = null, pages = 1, keepItem = false } = {}) {
    const id = this.#sel;
    if (!id) return null;
    const seq = ++this.#listSeq;
    const before = this.#list;
    const l = this.#list = fresh ? { rows: before?.rows ?? [], hidden: before?.hidden ?? 0, next: null, pages: 0, q, loading: true, error: null, moreError: null }
      : { ...before, loading: true, moreError: null };
    this.render();
    const read = async (cursor) => {
      const qs = new URLSearchParams({ ...(this.#search && q.trim() ? { q: q.trim() } : {}), ...(cursor ? { cursor } : {}) });
      return listPage(await (await this.#api(`/v1/folders/${enc(id)}/items${qs.toString() ? `?${qs}` : ""}`, signal ? { signal } : {})).json());
    };
    // `pages` pages anew, or one more; a cursor the server does not know any more reads the list
    // from its start up to the same count, once (what was shown is replaced)
    const had = fresh ? 0 : Math.max(1, l.pages ?? 1);
    try {
      const got = await readPages(read, { rows: fresh ? [] : l.rows, next: fresh ? null : l.next, pages: had, upTo: fresh ? pages : had + 1,
        rowsOf: (p) => p.rows.map((x) => itemOf(x, p.typeTitles)), stale: () => seq !== this.#listSeq || this.#sel !== id });
      if (!got) return null;
      const { rows, next } = got;
      const hidden = got.last ? got.last.hidden : l.hidden;
      this.#list = { ...l, rows, hidden, next, pages: got.pages, loading: false };
      this.#gone = false;
      if (!keepItem && this.#item && !rows.some((r) => r.id === this.#item)) this.#selectItem(null);
    } catch (e) {
      if (aborted(e) || seq !== this.#listSeq || this.#sel !== id) return null;
      if (fresh) this.#list = { ...l, loading: false, error: e };
      else this.#list = { ...l, loading: false, moreError: e };
      if (e?.status === 404 && fresh) { this.#gone = true; this.#selectItem(null); }
    }
    this.render();
    return this.#list;
  }

  /** The folder selected and its list again (a change of someone else): as many pages as were loaded. */
  async #reload() {
    const id = this.#sel, nav = this.#nav;
    const live = () => this.#sel === id && nav === this.#nav && this.isConnected;
    // the marks of protected rooms are read anew with the folders
    this.#protect?.clear();
    if (!id) { if (!this.#root && this.isConnected) this.#loadRoots(true); return; }
    let f = null, error = null;
    try { f = await this.#read(id); } catch (e) { error = e; }
    if (!live()) return;
    if (f?.parent && this.#folders.has(f.parent)) { await this.#read(f.parent).catch(() => null); if (!live()) return; }
    if (error) {
      if (error.status === 404) { this.#gone = true; this.#list = null; this.#selectItem(null); }
      else this.#loadError = error;
      this.render();
      return;
    }
    this.#gone = false; this.#loadError = null;
    await this.#loadList(true, { pages: Math.max(1, this.#list?.pages ?? 1) });
  }

  // ---- choosing ------------------------------------------------------------------------------------

  /**
   * Select folder `id` (null: none). `write`: the person chose it, "push" (a history entry with
   * `fo`; the root writes the address without `fo`) or "replace" (the entry shown changes). The
   * folder and its list are read; a newer choice ends this one.
   */
  async #choose(id, { write = false, error = null, focus = false } = {}) {
    const nav = ++this.#nav;
    const live = () => nav === this.#nav && this.isConnected;
    const changed = id !== this.#sel;
    if (write && changed && globalThis.history && globalThis.location) {
      const hash = withFolder(globalThis.location.hash, id === this.#root ? null : id);
      if (write === "replace") this.#mark("replaceState", hash);
      else if (hash !== globalThis.location.hash) this.#mark("pushState", hash);
    }
    // the same folder keeps its search; another one starts without
    const q = changed ? "" : (this.#list?.q ?? "");
    this.#sel = id; this.#gone = false; this.#loadError = null;
    if (changed || !this.#list) this.#list = { rows: [], hidden: 0, next: null, pages: 0, q: "", loading: !!id, error: null, moreError: null };
    if (changed) this.#leaveFolder();
    if (id) this.#focusTree = id;
    this.render();
    if (!id) return;
    if (error) { if (error.status === 404) this.#gone = true; else this.#loadError = error; this.#list = null; this.render(); return; }
    try {
      await this.#read(id);
    } catch (e) {
      if (!live()) return;
      if (e?.status === 404) this.#gone = true; else this.#loadError = e;
      this.#list = null;
      this.render();
      return;
    }
    if (!live()) return;
    await this.#loadList(true, { q });
    if (focus && live()) this.#focus(`t:${id}`);
  }

  /** What belongs to the folder left: its undo, status, menu, dialog, entry, search text and a batch that ended. */
  #leaveFolder() {
    this.#undo = null; this.#status = ""; this.#statusRoom = null; this.#actionError = null; this.#actionRoom = null; this.#menu = null;
    this.#closeDialog();
    this.#selectItem(null);
    if (this.#slotEl?.value) this.#slotEl.value = "";
    if (this.#batch?.over) { this.#batch = null; this.#uploadView = null; }
  }

  /**
   * Select an entry of the list (null: none): the context, the event `select` and the detail area
   * change together; a dialog about another entry closes.
   */
  #selectItem(item) {
    const id = item?.id ?? null;
    if (id === this.#item && (id === null) === (this.#context === null)) return;
    this.#item = id;
    if (this.#dialogItem && this.#dialogItem !== id) this.#closeDialog();
    this.#context = item ? { id: item.id, title: item.title, type: item.type, typeTitle: item.typeTitle, types: item.types, folder: this.#sel } : null;
    this.dispatchEvent(new CustomEvent("select", { detail: this.#context }));
    this.#pane = null;
    if (item && this.detail === "pane" && !item.folder && !item.deleted) this.#loadPane(item.id);
  }

  /** Select an entry of the list (`open`: Enter or a double click). */
  #pick(item, { open = false } = {}) {
    if (!item) return;
    this.#selectItem(item);
    this.render();
    this.#focus(`i:${item.id}`);
    if (!open || item.deleted) return;
    if (item.folder) { this.#enterFolder(item.id); return; }
    if (this.detail === "page") this.#openObject(item.id);
  }
  #openObject(id) { const h = objectAddress(id); if (h && globalThis.location) globalThis.location.hash = h; }

  /**
   * A folder filed in the list (a reference): under the root the block changes to it (a history
   * entry); a folder outside the root opens as an object, as with `detail="page"`.
   */
  async #enterFolder(id) {
    const nav = ++this.#nav;
    const live = () => nav === this.#nav && this.isConnected;
    let f = null, error = null;
    try { f = await this.#read(id); } catch (e) { error = e; }
    if (!live()) return;
    if (!f) { this.#choose(id, { write: true, focus: true, error }); return; }
    const chain = chainOf(f);
    if (!underRoot(this.#root, chain)) { this.#openObject(id); return; }
    // the tree does not descend into a reference: it opens to the folder's own place
    await this.#openTo(chain);
    if (!live()) return;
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
  #rowIds() { return (this.#list?.rows ?? []).map((r) => r.id); }
  #busyAct() { return !!this.#list?.loading || this.#acting; }
  #describe(e) { return describeFailure(e, this.#t); }
  /** The link to the protecting room under a refusal `room.protected` (components/room-protect.js), or null. */
  #protectedRoom(e) { return protectedRefusal(e, { api: this.#api, t: this.#t }); }
  /** A refusal said in the result line, with the link to a protecting room while it stands there. */
  #sayRefused(e) {
    const text = this.#describe(e), node = this.#protectedRoom(e);
    this.#statusRoom = node ? { text, node } : null;
    this.#say(text);
  }

  /** The actions of the area (`tree` or `list`) as `{id, label, group}`. */
  #actions(area) {
    const f = this.#cur;
    if (!f || this.#gone) return [];
    const readOnly = this.#readOnly.has(f.id);
    if (area === "list") return itemActions(f, this.#itemById(this.#item), { readOnly }, this.#t);
    return folderActions(f, { node: this.#nodes.get(f.id), root: f.id === this.#root || (!this.#root && !f.parent), readOnly }, this.#t);
  }
  #offered(id) { return id === "undo" ? !!this.#undo : [...this.#actions("list"), ...this.#actions("tree")].some((a) => a.id === id); }

  /** The data-key of what has the focus now (an entry of the menu stands for the entry it was opened on). */
  #triggerKey() {
    const a = globalThis.document?.activeElement;
    const k = a && this.contains?.(a) ? a.closest?.("[data-key]")?.getAttribute?.("data-key") ?? null : null;
    if (this.#menu && (!k || k.startsWith("menu:"))) return this.#menu.area === "tree" ? `t:${this.#sel}` : `i:${this.#item}`;
    return k;
  }

  /** Run `fn` as the one action of the block: no second one starts meanwhile (double clicks, keys held). */
  async #exclusive(fn) {
    if (this.#acting) return undefined;
    this.#acting = true;
    this.render();
    try { return await fn(); }
    finally {
      this.#acting = false;
      this.render();
      // a question cancelled gives the focus back only now: its buttons were disabled until here
      const k = this.#refocus;
      this.#refocus = null;
      if (k) this.#focusNow(k);
    }
  }

  async #run(id) {
    if (this.#busyAct() || !this.#offered(id)) return;
    this.#back = this.#triggerKey();
    this.#menu = null;
    const item = this.#itemById(this.#item);
    // choosing files is the browser's dialog: no action runs meanwhile
    if (id === "upload") { this.render(); this.#chooseFiles(); return; }
    await this.#exclusive(() => {
      switch (id) {
        case "add": return this.#add();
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
    });
  }

  /** A failure of an action: shown at the list; some ask for reading again (lib/folders.js refusal). */
  async #refused(e, folder = this.#sel) {
    const r = refusal(e);
    this.#undo = null;
    this.#actionError = this.#describe(e);
    this.#actionRoom = this.#protectedRoom(e);
    if (r.readOnly && folder) this.#readOnly.add(folder);
    if (r.reload && folder) await this.#read(folder).catch(() => null);
    if (r.relist && folder === this.#sel) { await this.#loadList(true); this.#actionError = `${this.#t("The entry is gone.")} ${this.#actionError}`; }
    this.render();
  }

  /** An own write: the undo and the result line of the one before end, the page hears of it. */
  #wrote(folder = this.#sel) {
    this.#undo = null; this.#actionError = null; this.#actionRoom = null; this.#status = ""; this.#statusRoom = null;
    this.dispatchEvent(new CustomEvent("i3cm-changed", { detail: { folder }, bubbles: true, composed: true }));
  }
  #say(text) { this.#status = text; this.render(); }
  /** The focus on the entry selected, else the first, else the note of an empty list. */
  #focusList() {
    const rows = this.#shownRows();
    const id = rows.some((r) => r.id === this.#item) ? this.#item : rows[0]?.id;
    this.#focus(id ? `i:${id}` : "empty");
  }

  /** "Add…": an object chosen in a picker is filed in the folder selected. */
  async #add() {
    const f = this.#cur;
    if (!f) return;
    const object = await this.#objectPicker(f);
    if (!object || this.#sel !== f.id) return;
    if (await this.#file(f, object.id) && this.#sel === f.id) this.#say(fill(this.#t("Filed in {name}."), { name: f.title }));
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
    this.#wrote(f.id);
    if (f.id === this.#sel) {
      await this.#loadList(true);
      if (f.id !== this.#sel) return true;
      const row = this.#itemById(object);
      if (row) this.#selectItem(row);
      this.render();
      this.#focus(`i:${object}`);
    }
    return true;
  }

  /** "File in…" (and with `move` "Move to…"): a folder chosen in a picker. */
  async #fileIn(item, move) {
    const from = this.#cur;
    if (!from) return;
    const T = this.#t;
    const still = () => this.#sel === from.id && this.#item === item.id;
    const to = await this.#folderPicker(move ? "Move to…" : "File in…", from.id, item.id);
    if (!to || !still()) return;
    if (!move) {
      if (await this.#file(to, item.id)) {
        this.#say(fill(T("Filed in {name}."), { name: to.title }));
        // the picker is gone: the focus goes back to the entry (it stays here: filing adds)
        if (still()) this.#focus(`i:${item.id}`); else this.#focusList();
      }
      return;
    }
    // the room the entry leaves (its sharing there ends), then the room it goes to
    if (from.coincident) {
      const q = unfileQuestion(from, from.title, T);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: q.confirm, item: item.id })) || !still()) return;
    }
    if (to.coincident) {
      const q = fileQuestion(to.title, T);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: T("Move here"), item: item.id })) || !still()) return;
    }
    const plan = movePlan(from, to, item.id);
    const ids = this.#rowIds();
    if (plan.kind === "order") {
      try { await this.#api("/v1/orders", { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": idempotencyKey() }, body: JSON.stringify(plan.body) }); }
      catch (e) { await this.#refused(e); return; }
    } else {
      if (!(await this.#file(to, item.id, { ask: false }))) return;
      try { await this.#api(`/v1/folders/${enc(from.id)}/items/${enc(item.id)}`, { method: "DELETE" }); }
      catch (e) { await this.#refused(e, from.id); this.#actionError = `${T("Now in both folders.")} ${this.#actionError}`; this.render(); return; }
    }
    this.#wrote(from.id);
    const text = fill(T("Moved to {name}."), { name: to.title });
    if (this.#sel !== from.id) return;
    if (from.coincident) { await this.#afterRoomLeave(from, ids, item, text); return; }
    await this.#loadList(true, { keepItem: true });
    if (this.#sel === from.id) this.#afterLeave(ids, item.id, text);
  }

  /** Where the focus goes once an entry left the list, and the status line. */
  #afterLeave(ids, gone, text) {
    const next = focusAfter(ids.filter((x) => x === gone || this.#itemById(x)), gone);
    this.#selectItem(next !== -1 ? this.#itemById(next) : null);
    if (this.#pane?.id === gone) this.#pane = null;
    this.#status = text;
    this.render();
    this.#focus(next !== -1 && this.#itemById(next) ? `i:${next}` : "empty");
  }

  /**
   * An entry left a coincident folder (removed or moved): the folder itself (a room) may be gone
   * for the person now, and the object as well; the list is read again.
   */
  async #afterRoomLeave(f, ids, item, text) {
    try { await this.#read(f.id); }
    catch (e) {
      if (e?.status === 404 && this.#sel === f.id) { this.#gone = true; this.#list = null; this.#selectItem(null); this.#say(text); return; }
    }
    if (this.#sel !== f.id) return;
    await this.#loadList(true, { keepItem: true });
    if (this.#sel !== f.id) return;
    const readable = await this.#api(`/v1/objects/${enc(item.id)}`).then(() => true, (e) => e?.status !== 404);
    if (this.#sel !== f.id) return;
    this.#afterLeave(ids, item.id, readable ? text : `${text} ${this.#t("The object is no longer available to you.")}`);
  }

  /** "Remove from folder": orthogonal at once with "Undo", coincident after a confirmation. */
  async #unfile(item) {
    const f = this.#cur;
    if (!f) return;
    if (f.coincident) {
      const q = unfileQuestion(f, f.title, this.#t);
      if (!(await this.#ask({ question: q.question, lines: [q.text], confirm: q.confirm, item: item.id }))) return;
    }
    if (this.#sel !== f.id || !this.#itemById(item.id)) return;
    const ids = this.#rowIds();
    try { await this.#api(`/v1/folders/${enc(f.id)}/items/${enc(item.id)}`, { method: "DELETE" }); }
    catch (e) { await this.#refused(e, f.id); return; }
    this.#wrote(f.id);
    if (f.coincident) { await this.#afterRoomLeave(f, ids, item, this.#t("Removed from folder.")); return; }
    await this.#loadList(true, { keepItem: true });
    if (this.#sel !== f.id) return;
    this.#undo = undoable(f) ? { folder: f.id, object: item.id, title: item.title } : null;
    this.#afterLeave(ids, item.id, this.#t("Removed from folder."));
  }

  async #undoIt() {
    const u = this.#undo;
    if (!u || u.folder !== this.#sel) return;
    this.#undo = null;
    try {
      await this.#api(`/v1/folders/${enc(u.folder)}/items`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ object: u.object }) });
    } catch (e) {
      // the server's text where the result stood; the button is gone, the focus goes to the list
      this.#sayRefused(e); this.#focusList(); return;
    }
    this.#wrote(u.folder);
    await this.#loadList(true);
    if (this.#sel !== u.folder) return;
    const back = this.#itemById(u.object);
    if (back) this.#selectItem(back);
    this.#status = this.#t("Filed again.");
    this.render();
    this.#focus(`i:${u.object}`);
  }

  /**
   * "Delete object…", the same way as the tab "Details": a dry run first, the question naming the
   * object with what the delete would do and the folders it lies in, then the delete; a refusal
   * shows the references in the way with "Show all". An answer that cannot be read is checked by
   * reading the object.
   */
  async #deleteObject(item) {
    const T = this.#t, f = this.#cur;
    const path = `/v1/objects/${enc(item.id)}`;
    const still = () => this.#sel === f?.id && this.#item === item.id;
    const unreadable = () => new Error(T("The answer of the server could not be read, and the object is not known to be gone."));
    this.#say(T("Checking…"));
    let answer;
    try { answer = await readAnswer(await this.#api(`${path}?dry_run=true`, { method: "DELETE" })); }
    catch (e) { this.#say(""); if (still()) await this.#deleteRefused(e, item); return; }
    this.#say("");
    if (answer === undefined) {
      if (await objectGone(this.#api, path)) { await this.#deleted(item); return; }
      if (still()) await this.#deleteRefused(unreadable(), item);
      return;
    }
    const s = deleteSummary(answer, item.id);
    // a server that ignored dry_run has deleted the object already: say so, do not ask
    if (!s.dry) { await this.#deleted(item); return; }
    if (!still()) return;
    const ok = await this.#ask({ question: fill(T("Delete {name}?"), { name: item.title }), lines: deleteLines(s, T), confirm: T("Delete"), item: item.id });
    if (!ok || !still()) return;
    const ids = this.#rowIds();
    let done;
    try { done = await readAnswer(await this.#api(path, { method: "DELETE" })); }
    catch (e) { if (still()) await this.#deleteRefused(e, item); else this.#sayRefused(e); return; }
    if (done === undefined && !(await objectGone(this.#api, path))) { if (still()) await this.#deleteRefused(unreadable(), item); return; }
    await this.#deleted(item, ids);
  }
  async #deleted(item, ids = this.#rowIds()) {
    const sel = this.#sel;
    this.#wrote(sel);
    await this.#loadList(true, { keepItem: true });
    if (this.#sel !== sel) return;
    this.#afterLeave(ids, item.id, this.#t("Deleted."));
  }
  /** The refusal of a delete as a dialog: the server's text, the folders, the references in the way, "Cancel". */
  #deleteRefused(e, item) {
    const T = this.#t, back = this.#back;
    return new Promise((resolve) => {
      const view = referencedRefusal(e);
      const paging = new AbortController();
      let over = false;
      const done = (refocus = true) => {
        if (over) return;
        over = true; paging.abort();
        if (this.#dialog === box) { this.#dialog = null; this.#dialogClose = null; this.#dialogItem = null; }
        this.render(); resolve();
        if (refocus && back) this.#focusBack(back);
      };
      const cancel = el("fluent-button", { size: "small", onclick: () => done() }, T("Cancel"));
      const inFolders = folderLine(folderCount(e), T);
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-label": T("Delete object…"),
        onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(); } } },
      el("div", { class: "error", role: "alert" }, this.#describe(e)),
      this.#protectedRoom(e),
      inFolders ? el("div", {}, inFolders) : null,
      view ? blockersList({ api: this.#api, T, id: item.id, view, signal: paging.signal, cancel }) : null,
      el("div", { class: "of-bar" }, cancel));
      this.#showDialog(box, () => done(false), item.id);
      cancel.focus?.();
    });
  }

  async #mkdir() {
    const f = this.#cur;
    if (!f) return;
    const name = await this.#ask({ question: this.#actions("tree").find((a) => a.id === "mkdir")?.label ?? this.#t("New subfolder"), input: this.#t("New folder"), confirm: this.#t("Create") });
    if (!name || this.#sel !== f.id) return;
    let answer;
    try { answer = await (await this.#api(`/v1/folders/${enc(f.id)}/children`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }) })).json().catch(() => ({})); }
    catch (e) { await this.#refused(e, f.id); return; }
    this.#wrote(f.id);
    await this.#read(f.id).catch(() => null);
    this.#open.add(f.id);
    // the order's answer names the new folder as `created.folder`
    const id = isId(answer?.created?.folder) ? answer.created.folder.toLowerCase() : null;
    if (id) this.#focusTree = id;
    this.#say(fill(this.#t("{name} created."), { name }));
    this.#focus(`t:${id ?? f.id}`);
  }

  async #rename() {
    const f = this.#cur;
    if (!f) return;
    const name = await this.#ask({ question: this.#actions("tree").find((a) => a.id === "rename")?.label ?? this.#t("Rename"), input: f.title, confirm: this.#t("Rename") });
    if (!name || name === f.title || this.#sel !== f.id) return;
    try { await this.#api(`/v1/folders/${enc(f.id)}`, { method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }) }); }
    catch (e) { await this.#refused(e, f.id); return; }
    this.#wrote(f.id);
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
        if (answer !== undefined && !s.dry) { await this.#afterRmdir(f); return; }
        lines = answer === undefined ? [] : deleteLines(s, this.#t);
      } catch (e) {
        if (e?.status !== 400 && e?.status !== 405) { await this.#refused(e, f.id); return; }
      }
      if (this.#sel !== f.id) return;
    }
    const tx = rmdirTexts(f, f.title, lines, this.#t);
    if (!(await this.#ask({ question: tx.question, lines: tx.lines, confirm: this.#t("Delete") })) || this.#sel !== f.id) return;
    try { await this.#api(`/v1/folders/${enc(f.id)}`, { method: "DELETE" }); }
    catch (e) { await this.#refused(e, f.id); return; }
    await this.#afterRmdir(f);
  }
  async #afterRmdir(f) {
    this.#wrote(f.id);
    this.#folders.delete(f.id); this.#nodes.delete(f.id); this.#open.delete(f.id);
    const parent = f.parent ?? this.#root;
    if (parent) {
      await this.#read(parent).catch(() => null);
      // the entry of the deleted folder becomes its parent's (Back does not lead to a folder that is gone)
      await this.#choose(parent, { write: "replace" });
      this.#say(fill(this.#t("{name} deleted."), { name: f.title }));
      this.#focus(`t:${parent}`);
    } else { this.#choose(null, { write: "replace" }); this.#loadRoots(true); }
  }

  // ---- uploading -------------------------------------------------------------------------------------

  #chooseFiles() {
    // a file input of its own, kept on the block until it reports (the block draws itself anew meanwhile)
    const id = this.#sel;
    const input = this.#fileInput = el("input", { type: "file", multiple: true, onchange: () => {
      if (this.#fileInput === input) this.#fileInput = null;
      const files = [...(input.files ?? [])];
      if (files.length) this.#upload(id, files);
    } });
    input.click?.();
  }

  /** Upload files into folder `id`, one after the other; the rows show each file's state. */
  async #upload(id, files) {
    if (!id || !files.length) return;
    if (this.#batch?.busy) { this.#actionError = this.#t("Uploads are still running."); this.#actionRoom = null; this.render(); return; }
    // a halted batch gives way to the new one: its files left are cancelled
    this.#batch?.cancelAll();
    this.#undo = null; this.#actionError = null; this.#actionRoom = null;
    const b = this.#batch = uploadBatch({
      api: this.#api, send: uploadSender({ base: this.apiBase ?? "", lang: this.lang, T: this.#t }), folder: id, files,
      describe: (e) => this.#describe(e),
      tooLarge: (max) => fill(this.#t("Larger than the {max} allowed here."), { max }),
      onchange: () => { if (this.#batch === b) this.#renderUploads(); },
    });
    b.folder = id;
    this.render();
    await b.run();
    if (this.#batch === b) await this.#afterBatch(b);
  }
  /** After a batch ran (also halted, or ended by cancelling): what was filed is read, the end announced. */
  async #afterBatch(b) {
    if (!this.isConnected) return;
    const id = b.folder;
    if (b.rows.some((r) => r.status === FILED)) this.#wrote(id);
    if (b.over && b.rows.some((r) => r.status === FILED || r.status === REFUSED)) this.#status = batchSummary(b.rows, this.#t);
    if (id === this.#sel) await this.#loadList(true, { pages: Math.max(1, this.#list?.pages ?? 1) });
    this.render();
  }

  // ---- dialogs and pickers ----------------------------------------------------------------------------

  /** Show a dialog in the block; `close` cancels it from outside (another folder or entry). */
  #showDialog(box, close, item = null) {
    this.#closeDialog();
    this.#dialog = box; this.#dialogClose = close; this.#dialogItem = item;
    this.render();
  }
  #closeDialog() { const c = this.#dialogClose; this.#dialogClose = null; c?.(); }

  /**
   * A question in the block: `question`, `lines`, a confirm button, "Cancel"; with `input` a text
   * field preset with it. Resolves to true (or the text) or null; Escape cancels. The focus starts
   * on the field, else on Cancel, and goes back to what started the action on Cancel. `item`: the
   * entry it is about (selecting another one cancels it).
   */
  #ask({ question, lines = [], confirm, input = null, item = null }) {
    const back = this.#back;
    return new Promise((resolve) => {
      const n = `${this.#uid}-${Math.random().toString(36).slice(2, 7)}`;
      let over = false;
      const field = input == null ? null : el("input", { type: "text", class: "bf-input", value: input, "aria-labelledby": `bf-q-${n}`, onselect: (ev) => ev.stopPropagation?.() });
      if (field) field.value = input;
      const done = (v, refocus = true) => {
        if (over) return;
        over = true;
        if (this.#dialog === box) { this.#dialog = null; this.#dialogClose = null; this.#dialogItem = null; }
        this.render(); resolve(v);
        if (v == null && refocus && back) this.#focusBack(back);
      };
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
      this.#showDialog(box, () => done(null, false), item);
      // the safe choice has the focus: Enter does not confirm by accident
      (field ?? cancel).focus?.();
    });
  }

  /**
   * Roving focus in a picker's list (one tab stop): the arrows, Home and End move among the
   * entries shown (`items()`), the entry reached gets the tab stop.
   */
  #rove(list, items) {
    list.addEventListener("keydown", (ev) => {
      const all = items(), i = all.indexOf(ev.target);
      if (i < 0) return;
      const to = moveIndex(ev.key, i, all.length);
      if (to == null) return;
      ev.preventDefault?.();
      for (const x of all) x.setAttribute("tabindex", x === all[to] ? "0" : "-1");
      all[to].focus?.();
    });
  }
  /** The first entry of a picker's list gets the tab stop (after it was filled). */
  #firstStop(items) { const all = items(); all.forEach((x, i) => x.setAttribute("tabindex", i === 0 ? "0" : "-1")); }

  /** The picker of "Add…": the types the folder accepts (a selector with more than one) or the search. */
  #objectPicker(f) {
    const back = this.#back, T = this.#t;
    return new Promise((resolve) => {
      const accepts = f.accepts;
      let type = accepts?.[0] ?? null, seq = 0, over = false;
      const list = el("ul", { class: "bf-pick", role: "listbox", "aria-label": T("Add…") });
      const note = el("div", { class: "bf-pick-note", role: "status" });
      const options = () => [...list.children];
      this.#rove(list, options);
      const done = (v, refocus = true) => {
        if (over) return;
        over = true;
        if (this.#dialog === box) { this.#dialog = null; this.#dialogClose = null; this.#dialogItem = null; }
        this.render(); resolve(v);
        if (!v && refocus && back) this.#focusBack(back);
      };
      const show = async () => {
        const mine = ++seq;
        const path = pickerPath(accepts, type, input.value);
        if (!path) { list.replaceChildren(); note.textContent = T("Type a word to search."); return; }
        note.textContent = T("Loading…");
        try {
          const rows = pickerRows(await (await this.#api(path)).json(), f.typeTitles);
          if (mine !== seq || over) return;
          note.textContent = rows.length ? "" : T("No entries.");
          list.replaceChildren(...rows.map((r) => el("li", { role: "option", tabindex: "-1", "aria-selected": "false",
            onclick: () => done(r), onkeydown: (ev) => { if (ev.key === "Enter") { ev.preventDefault?.(); done(r); } } },
          r.title, r.typeTitle ? el("span", { class: "bf-type" }, ` ${r.typeTitle}`) : "")));
          this.#firstStop(options);
        } catch (e) { if (mine === seq && !over) note.textContent = this.#describe(e); }
      };
      let timer = null;
      const input = el("input", { type: "search", class: "bf-input", "aria-label": T("Search"), placeholder: T("Search…"),
        oninput: () => { clearTimeout(timer); timer = setTimeout(show, 150); }, onselect: (ev) => ev.stopPropagation?.() });
      const typeSel = accepts && accepts.length > 1
        ? el("label", {}, T("Type"), " ", el("select", { onchange: (ev) => { type = ev.target.value; show(); } },
          ...accepts.map((t) => el("option", { value: t }, typeLabel(t, f.typeTitles)))))
        : null;
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-label": T("Add…"),
        onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(null); } } },
      el("strong", {}, T("Add…")), typeSel, input, note, list,
      el("div", { class: "of-bar" }, el("fluent-button", { size: "small", onclick: () => done(null) }, T("Cancel"))));
      this.#showDialog(box, () => done(null, false));
      input.focus?.();
      show();
    });
  }

  /**
   * The picker of "File in…" and "Move to…": the folders without a parent (with a search and "Load
   * more") and their subfolders on request. A folder is read when chosen: one whose `_may.file` is
   * false cannot be chosen; a coincident one carries the mark "Room". One tab stop; the arrows
   * move, Right and Left expand and collapse. Resolves to the folder (folderView) or null.
   */
  #folderPicker(title, exclude, item = null) {
    const back = this.#back, T = this.#t;
    return new Promise((resolve) => {
      const list = el("ul", { class: "bf-pick", role: "tree", "aria-label": T(title) });
      const note = el("div", { class: "bf-pick-note", role: "status" });
      // the roots shown: their rows, the cursor after them, the pages read
      let over = false, roots = { rows: [], next: null, pages: 0 }, seq = 0;
      const more = el("fluent-button", { size: "small", hidden: true, onclick: () => show(true) }, T("Load more"));
      // the entries shown, in order: an expanded entry's subfolders after it
      const items = () => {
        const out = [];
        const walk = (ul) => { for (const li of ul.children ?? []) { if (li.getAttribute?.("role") !== "treeitem") continue; out.push(li); if (li._kids && !li._kids.hidden) walk(li._kids); } };
        walk(list);
        return out;
      };
      this.#rove(list, items);
      const done = (v, refocus = true) => {
        if (over) return;
        over = true;
        if (this.#dialog === box) { this.#dialog = null; this.#dialogClose = null; this.#dialogItem = null; }
        this.render(); resolve(v);
        if (!v && refocus && back) this.#focusBack(back);
      };
      const choose = async (id, li) => {
        note.textContent = T("Loading…");
        let f;
        try { f = await this.#read(id); } catch (e) { if (!over) note.textContent = this.#describe(e); return; }
        if (over) return;
        if (!takesFiling(f) || f.id === exclude) { note.textContent = T("Nothing can be filed here."); li?.setAttribute?.("aria-disabled", "true"); return; }
        done(f);
      };
      const entry = (x, level) => {
        const kids = el("ul", { role: "group", hidden: true });
        // a subfolder known to have none is a leaf: no expander, no aria-expanded
        const leaf = x.hasChildren === false;
        const li = el("li", { role: "treeitem", "aria-level": String(level), "aria-expanded": leaf ? null : "false", tabindex: "-1" });
        li._kids = kids; li._id = x.id;
        const toggle = async () => {
          if (leaf) return;
          if (!kids.hidden) { kids.hidden = true; li.setAttribute("aria-expanded", "false"); return; }
          let f;
          try { f = await this.#read(x.id); }
          catch (e) { if (!over) note.textContent = this.#describe(e); return; }
          if (over) return;
          const children = f.children;
          if (!children.length && !f.childrenNext) { li.removeAttribute("aria-expanded"); expand.hidden = true; return; }
          const sub = { rows: children, next: f.childrenNext, pages: 1, base: children.filter((c) => c.compartment) };
          kids.replaceChildren(...children.map((c) => entry(c, level + 1)), ...(f.childrenNext ? [moreEntry(x.id, sub, level + 1)] : []));
          kids.hidden = false; li.setAttribute("aria-expanded", "true");
        };
        const expand = el("button", { type: "button", class: "bf-expander", "aria-hidden": "true", tabindex: "-1", hidden: leaf ? true : null,
          onclick: (ev) => { ev.stopPropagation?.(); toggle(); } }, "›");
        li.append(expand, el("span", { onclick: () => choose(x.id, li) }, x.title), x.of?.title ? el("span", { class: "bf-of" }, ` · ${x.of.title}`) : "",
          x.coincident ? el("span", { class: "bf-badge" }, T("Room")) : "",
          kids);
        li.addEventListener("keydown", (ev) => {
          if (ev.target !== li) return;
          if (ev.key === "Enter") { ev.preventDefault?.(); choose(x.id, li); }
          else if (ev.key === "ArrowRight" && kids.hidden && !leaf) { ev.preventDefault?.(); toggle(); }
          else if (ev.key === "ArrowLeft" && !kids.hidden) { ev.preventDefault?.(); toggle(); }
        });
        return li;
      };
      /** The tab stop and the focus on entry `x` of the picker's tree. */
      const stop = (x) => { for (const y of items()) y.setAttribute("tabindex", y === x ? "0" : "-1"); x.focus?.(); };
      // more subfolders than the pages read (`sub`: rows, next, pages, base): read on
      const moreEntry = (id, sub, level) => {
        const m = el("li", { role: "treeitem", class: "bf-more", "aria-level": String(level), tabindex: "-1" }, T("More subfolders…"));
        let busy = false;
        const go = async () => {
          // once: a second click or key while it reads, or an entry already replaced, does nothing
          if (busy || !m.parentNode) return;
          busy = true;
          let got;
          try {
            got = await readPages(async (c) => childrenPage(await (await this.#api(childrenPath(id, c))).json(), this.lang),
              { rows: sub.rows, next: sub.next, pages: sub.pages, upTo: sub.pages + 1, rowsOf: (p) => p.children, base: sub.base, stale: () => over });
          } catch (e) { busy = false; if (!over) note.textContent = this.#describe(e); return; }
          if (!got || over || !m.parentNode) return;
          const ul = m.parentNode, shown = new Set(sub.rows.map((c) => c.id));
          const after = got.next ? moreEntry(id, { ...sub, rows: got.rows, next: got.next, pages: got.pages }, level) : null;
          // read from the first page again (the cursor was not known any more): the subfolders as the server lists them now
          if (got.restarted && ul) ul.replaceChildren(...got.rows.map((c) => entry(c, level)), ...(after ? [after] : []));
          else m.replaceWith(...got.rows.filter((c) => !shown.has(c.id)).map((c) => entry(c, level)), ...(after ? [after] : []));
          // the first subfolder not shown before, else "More subfolders…" again, else the last subfolder
          const mine = [...(ul?.children ?? [])].filter((x) => x.getAttribute?.("role") === "treeitem");
          const target = mine.find((x) => x._id && !shown.has(x._id)) ?? after ?? mine.at(-1);
          if (target) stop(target);
        };
        m.addEventListener("click", go);
        m.addEventListener("keydown", (ev) => { if (ev.target === m && (ev.key === "Enter" || ev.key === " ")) { ev.preventDefault?.(); go(); } });
        return m;
      };
      const show = async (append = false) => {
        const mine = ++seq;
        note.textContent = T("Loading…");
        try {
          const q = String(input.value ?? "").trim();
          const read = async (cursor) => {
            const qs = new URLSearchParams({ ...(q ? { q } : {}), ...(cursor ? { cursor } : {}) });
            return listPage(await (await this.#api(`/v1/folders${qs.toString() ? `?${qs}` : ""}`)).json());
          };
          // a cursor the server does not know any more: the roots anew from the first page, as many pages as were shown
          const st = append ? roots : { rows: [], next: null, pages: 0 };
          const got = await readPages(read, { rows: st.rows, next: st.next, pages: st.pages, upTo: st.pages + 1,
            rowsOf: (p) => p.rows.map(rootOf), stale: () => mine !== seq || over });
          if (!got) return;
          const shown = new Set(st.rows.map((r) => r.id));
          roots = { rows: got.rows, next: got.next, pages: got.pages };
          more.hidden = !got.next;
          if (append && !got.restarted) list.append(...got.rows.filter((r) => !shown.has(r.id)).map((r) => entry(r, 1)));
          else list.replaceChildren(...got.rows.map((r) => entry(r, 1)));
          note.textContent = list.children.length ? "" : T("No entries.");
          if (!append) this.#firstStop(items);
          else {
            // the first root not shown before, else "Load more" again, else the last root
            const top = [...list.children];
            const first = top.find((x) => !shown.has(x._id));
            if (first) stop(first);
            else if (!more.hidden) more.focus?.();
            else if (top.length) stop(top.at(-1));
          }
        } catch (e) { if (mine === seq && !over) note.textContent = this.#describe(e); }
      };
      let timer = null;
      const input = el("input", { type: "search", class: "bf-input", "aria-label": T("Search"), placeholder: T("Search…"),
        oninput: () => { clearTimeout(timer); timer = setTimeout(() => show(false), 150); }, onselect: (ev) => ev.stopPropagation?.() });
      const box = el("div", { class: "of-note bf-dialog", role: "group", "aria-label": T(title),
        onkeydown: (ev) => { if (ev.key === "Escape") { ev.preventDefault?.(); ev.stopPropagation?.(); done(null); } } },
      el("strong", {}, T(title)), input, note, list, el("div", { class: "of-bar" }, more),
      el("div", { class: "of-bar" }, el("fluent-button", { size: "small", onclick: () => done(null) }, T("Cancel"))));
      this.#showDialog(box, () => done(null, false), item);
      input.focus?.();
      show(false);
    });
  }

  // ---- keyboard, menu, drag and drop -----------------------------------------------------------------

  /**
   * The entries of the tree as shown, in order: `{id, level, node}`; `more` (the id of the
   * parent) for the line "More subfolders" of a folder whose answer has more than it listed.
   */
  #visible() {
    const out = [];
    const walk = (id, level) => {
      const n = this.#nodes.get(id);
      if (!n) return;
      out.push({ id, level, node: n });
      if (!this.#open.has(id)) return;
      const f = this.#folders.get(id);
      for (const c of f?.children ?? []) walk(c.id, level + 1);
      if (f?.childrenNext) out.push({ id: `more:${id}`, level: level + 1, more: id });
    };
    if (this.#root) walk(this.#root, 1);
    else {
      const rows = this.#roots?.rows ?? [];
      for (const r of rows) walk(r.id, 1);
      for (const id of this.#pinned) if (!rows.some((r) => r.id === id)) walk(id, 1);
    }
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
  #moveTree(id) { this.#focusTree = id; this.render(); this.#focus(id.startsWith("more:") ? id : `t:${id}`); }

  /** An action on a folder of the tree by key or menu: the folder is selected first. */
  async #onNode(id, then) {
    if (id !== this.#sel) await this.#choose(id, { write: true });
    if (this.#sel === id) then();
  }

  #treeKey(ev, id) {
    if (ev.isComposing) return;
    const vis = this.#visible(), i = vis.findIndex((v) => v.id === id);
    const to = moveIndex(ev.key, i, vis.length);
    if (to != null) { ev.preventDefault?.(); this.#moveTree(vis[to].id); return; }
    const cur = vis[i];
    if (cur?.more) {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault?.(); this.#moreChildren(cur.more); }
      else if (ev.key === "ArrowLeft") { ev.preventDefault?.(); this.#moveTree(cur.more); }
      return;
    }
    if (ev.key === "ArrowRight") {
      ev.preventDefault?.();
      if (this.#expandable(id) && !this.#open.has(id)) this.#toggle(id, true);
      else if (this.#open.has(id) && vis[i + 1]?.level > cur.level) this.#moveTree(vis[i + 1].id);
    } else if (ev.key === "ArrowLeft") {
      ev.preventDefault?.();
      if (this.#open.has(id)) this.#toggle(id, false);
      else { const p = vis.slice(0, i).reverse().find((v) => v.level < cur.level); if (p) this.#moveTree(p.id); }
    } else if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault?.(); this.#choose(id, { write: true, focus: true });
    } else if (ev.key === "F2") {
      ev.preventDefault?.();
      if (!ev.repeat) this.#onNode(id, () => { if (this.#actions("tree").some((a) => a.id === "rename")) this.#run("rename"); });
    } else if (ev.key === "Delete" && ev.shiftKey) {
      ev.preventDefault?.();
      if (!ev.repeat) this.#onNode(id, () => { if (this.#actions("tree").some((a) => a.id === "rmdir")) this.#run("rmdir"); });
    } else this.#common(ev, "tree", id);
  }

  /** The rows of the list as shown (without the server's search: those the filter of loaded entries keeps). */
  #shownRows() {
    const l = this.#list;
    if (!l) return [];
    const filter = !this.#search ? loadedFilter(l.q) : null;
    return filter ? l.rows.filter((r) => filter({ displayName: r.title, badge: r.typeTitle })) : l.rows;
  }

  #listKey(ev, id) {
    if (ev.isComposing) return;
    const rows = this.#shownRows(), i = rows.findIndex((r) => r.id === id);
    const to = moveIndex(ev.key, i, rows.length);
    if (to != null) { ev.preventDefault?.(); this.#pick(rows[to]); return; }
    const item = rows[i];
    if (ev.key === "Enter") { ev.preventDefault?.(); this.#pick(item, { open: true }); }
    else if (ev.key === "Delete") {
      ev.preventDefault?.();
      if (ev.repeat) return;
      const want = ev.shiftKey ? "delete" : "unfile";
      if (this.#actions("list").some((a) => a.id === want)) this.#run(want);
    } else this.#common(ev, "list", id);
  }

  /** Keys of both areas: Ctrl+Z undoes, the menu key and Shift+F10 open the context menu. */
  #common(ev, area, id) {
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && (ev.key === "z" || ev.key === "Z")) { if (this.#undo) { ev.preventDefault?.(); this.#run("undo"); } }
    else if (ev.key === "ContextMenu" || (ev.shiftKey && ev.key === "F10")) {
      ev.preventDefault?.();
      if (area === "tree") this.#onNode(id, () => this.#openMenu("tree"));
      else this.#openMenu(area);
    }
  }

  #openMenu(area) {
    if (this.#busyAct()) return;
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

  #hasFiles(ev) { return [...(ev.dataTransfer?.types ?? [])].includes("Files"); }
  #dropTarget(id) {
    // the folder under the pointer is read after a short pause: its `_may` decides what it takes
    if (this.#hover?.id === id) return;
    clearTimeout(this.#hover?.timer);
    this.#hover = { id, timer: setTimeout(() => { if (!this.#folders.has(id)) this.#read(id).then(() => this.render(), () => null); }, HOVER_MS) };
  }
  #dropLeave(id) { if (this.#hover?.id === id) { clearTimeout(this.#hover.timer); this.#hover = null; } }
  /** Whether a drop on folder `id` is taken: files by `_may.upload`, objects by `_may.file` (unknown: yes). */
  #takes(id, files) {
    const f = this.#folders.get(id) ?? { id, frozen: false, may: this.#nodes.get(id)?.may ?? null };
    return files ? takesUpload(f, { readOnly: this.#readOnly.has(id) }) : takesFiling(f) && !this.#readOnly.has(id);
  }
  async #drop(ev, id) {
    ev.preventDefault?.();
    this.#dropLeave(id);
    const dt = ev.dataTransfer;
    const files = [...(dt?.files ?? [])];
    if (files.length) { if (this.#takes(id, true)) this.#upload(id, files); return; }
    const object = dt?.getData?.(UUID_OBJECT);
    // an entry dropped on the folder it was dragged from files nothing
    const source = dt?.getData?.(SOURCE_FOLDER) || this.#dragFrom;
    this.#dragFrom = null;
    if (!isId(object) || source === id || !this.#takes(id, false) || this.#busyAct()) return;
    this.#back = null;
    await this.#exclusive(async () => {
      let f = this.#folders.get(id);
      if (!f) f = await this.#read(id).catch(() => null);
      // read only now: its `_may` may refuse what was unknown while dragging
      if (!f || !this.#takes(id, false)) return;
      // dragging between folders files in addition: the source keeps the entry
      if (await this.#file(f, object)) this.#say(fill(this.#t("Filed in {name}."), { name: f.title }));
    });
  }
  #dragOver(ev, id) {
    const types = [...(ev.dataTransfer?.types ?? [])];
    const files = types.includes("Files");
    if (!files && !types.includes(UUID_OBJECT)) return;
    if (!files && this.#dragFrom === id) return;
    if (this.#takes(id, files)) { ev.preventDefault?.(); if (ev.dataTransfer) ev.dataTransfer.dropEffect = "copy"; }
  }

  #focus(key) { if (key) queueMicrotask(() => this.#focusNow(key)); }
  /** The focus back to what started an action: at once, or (an action still running) when it ends. */
  #focusBack(key) { if (this.#acting) this.#refocus = key; else this.#focus(key); }

  // ---- rendering -------------------------------------------------------------------------------------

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
    if (this.#featureError) {
      this.removeAttribute?.("aria-busy");
      this.replaceChildren(el("div", { class: "error", role: "alert" }, this.#describe(this.#featureError)),
        el("fluent-button", { size: "small", "data-key": "retry-start", onclick: () => this.#retryStart() }, T("Try again")));
      return;
    }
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
    if (!f || this.#gone) {
      const title = f?.title ?? (this.#sel ? null : T("Folders"));
      return el("div", { class: "bf-head" }, title ? el("h3", { class: "bf-title" }, title) : null);
    }
    const desc = `bf-room-${this.#uid}`;
    // the way from the root (or the top) to the folder, as links
    const from = this.#root ? f.path.findIndex((s) => s.id === this.#root) : 0;
    const steps = from < 0 ? [] : f.path.slice(from);
    const crumbs = steps.length ? el("nav", { class: "bf-crumbs", "aria-label": T("Path") },
      ...steps.flatMap((s) => [
        el("a", { href: withFolder(globalThis.location?.hash ?? "", s.id === this.#root ? null : s.id), onclick: (ev) => { ev.preventDefault?.(); this.#choose(s.id, { write: true, focus: true }); } }, s.title), " › "])) : null;
    const roomText = T("Whatever is filed here is shared with everyone who has rights in this room");
    const seats = f.coincident && f.kind && this.#seats ? objectAddress(f.room ?? f.id) : null;
    return el("div", { class: "bf-head" }, crumbs,
      el("h3", { class: "bf-title" }, f.title),
      f.frozen ? el("span", { class: "bf-badge" }, T("Frozen")) : null,
      this.#locked(f.id, f.coincident) ? el("span", { class: "bf-badge" }, el("span", { "aria-hidden": "true" }, "🔒 "), T("Write-protected")) : null,
      // the mark of a room: reached with Tab, its text as the description (the tooltip for the pointer)
      f.coincident ? el("span", { class: "bf-badge", role: "img", tabindex: "0", "aria-label": T("Room"), "aria-describedby": desc, title: roomText }, T("Room")) : null,
      f.coincident ? el("span", { id: desc, class: "sr-only" }, roomText) : null,
      // the seats of the room: on the room's object (a coincident folder is its room)
      seats ? el("a", { class: "bf-seats", href: seats }, T("Seats")) : null);
  }

  /**
   * Whether the room of folder `id` (a folder that is also a room) is protected against writing:
   * read once per room while the block shows it (only on a server with protected rooms); until the
   * answer comes, and when it fails, no mark. The block is drawn again once answers came.
   */
  #locked(id, coincident) {
    const cache = this.#protect;
    if (!cache || !coincident) return false;
    const v = cache.peek(id);
    if (v === undefined) {
      cache.get(id).then(() => {
        if (cache !== this.#protect || this.#lockDraw) return;
        this.#lockDraw = true;
        setTimeout(() => { this.#lockDraw = false; if (cache === this.#protect && this.isConnected) this.render(); }, 0);
      });
      return false;
    }
    return !!v && v.state !== "none";
  }

  #tree() {
    const T = this.#t;
    const box = el("div", { class: "bf-tree" });
    if (!this.#root) {
      // the same field on every drawing, so that it keeps the focus and what is typed
      const slot = this.#rootsInput ??= el("input", { type: "search", class: "bf-input", "aria-label": T("Search"), placeholder: T("Search…"),
        oninput: (ev) => { clearTimeout(this.#rootTimer); this.#rootTimer = setTimeout(() => this.#loadRoots(true, ev.target.value), 300); },
        onkeydown: (ev) => { if (ev.key === "Enter") { ev.preventDefault?.(); clearTimeout(this.#rootTimer); this.#loadRoots(true, ev.target.value); } },
        onselect: (ev) => ev.stopPropagation?.() });
      box.append(slot);
    }
    const vis = this.#visible();
    const focusId = vis.some((v) => v.id === this.#focusTree) ? this.#focusTree : vis.some((v) => v.id === this.#sel) ? this.#sel : vis[0]?.id;
    const tree = el("ul", { role: "tree", class: "bf-nodes", "aria-label": T("Folders"), "aria-busy": this.#roots?.loading ? "true" : null });
    for (const v of vis) {
      if (v.more) {
        // more subfolders than the first page listed: read on
        const failed = this.#moreFail.get(v.more);
        const li = el("li", { role: "treeitem", class: "bf-node bf-more", "data-key": v.id, "aria-level": String(v.level), tabindex: v.id === focusId ? "0" : "-1",
          style: `padding-inline-start: ${(v.level - 1) * 16}px`,
          onclick: () => this.#moreChildren(v.more),
          onkeydown: (ev) => { if (ev.target === li) this.#treeKey(ev, v.id); } },
        T("More subfolders…"), failed ? el("span", { class: "error" }, ` ${this.#describe(failed)}`) : null);
        tree.append(li);
        continue;
      }
      const exp = this.#expandable(v.id), open = this.#open.has(v.id);
      const n = v.node;
      const li = el("li", { role: "treeitem", class: `bf-node${v.id === this.#sel ? " selected" : ""}`, "data-key": `t:${v.id}`, "aria-level": String(v.level),
        "aria-selected": v.id === this.#sel ? "true" : "false", "aria-expanded": exp ? String(open) : null, tabindex: v.id === focusId ? "0" : "-1",
        style: `padding-inline-start: ${(v.level - 1) * 16}px`,
        onclick: () => this.#choose(v.id, { write: true, focus: true }),
        onkeydown: (ev) => { if (ev.target === li) this.#treeKey(ev, v.id); },
        oncontextmenu: (ev) => { ev.preventDefault?.(); this.#focusTree = v.id; this.#onNode(v.id, () => this.#openMenu("tree")); },
        ondragover: (ev) => { this.#dropTarget(v.id); this.#dragOver(ev, v.id); },
        ondragleave: () => this.#dropLeave(v.id),
        ondrop: (ev) => this.#drop(ev, v.id) },
      el("span", { class: "bf-expander", "aria-hidden": "true", onclick: (ev) => { ev.stopPropagation?.(); if (exp) this.#toggle(v.id); } }, exp ? (open ? "⌄" : "›") : ""),
      el("span", { class: "bf-node-title" }, n.title || "…"), n.of?.title ? el("span", { class: "bf-of" }, ` · ${n.of.title}`) : null,
      this.#locked(v.id, n.coincident || this.#folders.get(v.id)?.coincident) ? el("span", { class: "bf-lock" }, el("span", { "aria-hidden": "true", title: T("write-protected") }, "🔒"), el("span", { class: "sr-only" }, ` ${T("write-protected")}`)) : null,
      this.#fail.has(v.id) && v.id !== this.#sel && open ? el("span", { class: "error" }, ` ${this.#describe(this.#fail.get(v.id))}`) : null);
      tree.append(li);
    }
    box.append(tree);
    if (!this.#root) {
      const r = this.#roots;
      if (r?.error) box.append(el("div", { class: "error", role: "alert" }, this.#describe(r.error)), el("fluent-button", { size: "small", "data-key": "roots-retry", onclick: () => this.#loadRoots(!r.rows.length) }, T("Try again")));
      else if (r && !r.loading && !r.rows.length) box.append(el("p", { class: "bf-note" }, r.q ? fill(T("No hits for “{q}”"), { q: r.q }) : T("No entries.")));
      if (r?.next && !r.error) box.append(el("fluent-button", { size: "small", "data-key": "roots-more", onclick: () => this.#loadRoots(false) }, T("Load more")));
      if (r?.loading) box.append(el("p", { class: "bf-note", role: "status" }, T("Loading…")));
    }
    return box;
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
    const busy = this.#busyAct();
    return el("div", { class: "bf-toolbar", role: "toolbar", "aria-label": T("Actions") },
      ...merged.map((g) => el("div", { class: "bf-group", role: "group", "aria-label": g.title },
        el("span", { class: "bf-group-title", "aria-hidden": "true" }, g.title),
        ...g.items.map((a) => el("fluent-button", { size: "small", "data-key": `act:${a.id}`, disabled: busy ? true : null, onclick: () => this.#run(a.id) }, a.label)))));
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
        onclick: () => this.#run(a.id), onkeydown: (ev) => { if ((ev.key === "Enter" || ev.key === " ") && !ev.repeat) { ev.preventDefault?.(); this.#run(a.id); } } }, a.label))),
    ]));
  }

  /** A text kept in a node that stays (a live region announces only what changed). */
  #keep(node, text) {
    if (node.textContent !== text) node.textContent = text;
    if (text) node.removeAttribute?.("hidden"); else node.setAttribute?.("hidden", "");
    return node;
  }

  #listArea() {
    const T = this.#t;
    const status = this.#keep(this.#statusEl ??= el("span", { class: "bf-status", role: "status" }), this.#status);
    status.removeAttribute?.("hidden");
    const box = el("section", { class: "bf-list", "aria-label": T("Contents"),
      ondragover: (ev) => { if (this.#sel) this.#dragOver(ev, this.#sel); },
      ondrop: (ev) => { if (this.#sel) this.#drop(ev, this.#sel); } });
    if (!this.#sel) { box.append(el("p", { class: "bf-note" }, this.#root ? T("Loading…") : T("Select a folder."))); return box; }
    if (this.#gone) {
      box.append(el("p", { class: "bf-note", "data-key": "gone", tabindex: "-1" }, T("This folder is not available to you.")));
      if (this.#root && this.#sel !== this.#root) box.append(el("a", { href: withFolder(globalThis.location?.hash ?? "", null), "data-key": "to-root", onclick: (ev) => { ev.preventDefault?.(); this.#choose(this.#root, { write: true, focus: true }); } }, T("To the root")));
      box.append(el("div", { class: "bf-result" }, status));
      return box;
    }
    if (this.#loadError) {
      box.append(el("div", { class: "error", role: "alert" }, this.#describe(this.#loadError)),
        el("fluent-button", { size: "small", "data-key": "load-retry", onclick: () => { this.#loadError = null; this.#reload(); } }, T("Try again")));
      return box;
    }
    const l = this.#list ?? { rows: [], hidden: 0, loading: true, q: "" };
    box.append(...[this.#toolbar(), this.#menuArea(), this.#dialog].filter(Boolean));
    box.append(this.#slot());
    if (l.error) {
      box.append(el("div", { class: "error", role: "alert" }, this.#describe(l.error)), el("fluent-button", { size: "small", "data-key": "list-retry", onclick: () => this.#loadList(true) }, T("Try again")));
    } else {
      const rows = this.#shownRows();
      const list = el("ul", { role: "listbox", class: "bf-items", "aria-label": T("Contents"), "aria-busy": l.loading ? "true" : null });
      const tabStop = rows.some((r) => r.id === this.#item) ? this.#item : rows[0]?.id;
      for (const r of rows) {
        const li = el("li", { role: "option", class: `bf-item${r.deleted ? " deleted" : ""}${r.id === this.#item ? " selected" : ""}`, "data-key": `i:${r.id}`,
          "aria-selected": r.id === this.#item ? "true" : "false", "aria-disabled": r.deleted ? "true" : null, tabindex: r.id === tabStop ? "0" : "-1",
          draggable: r.deleted ? null : "true",
          onclick: () => this.#pick(r), ondblclick: () => this.#pick(r, { open: true }),
          onkeydown: (ev) => { if (ev.target === li) this.#listKey(ev, r.id); },
          oncontextmenu: (ev) => { ev.preventDefault?.(); this.#pick(r); this.#openMenu("list"); },
          ondragstart: (ev) => {
            this.#dragFrom = this.#sel;
            ev.dataTransfer?.setData?.(UUID_OBJECT, r.id); ev.dataTransfer?.setData?.(SOURCE_FOLDER, this.#sel ?? ""); ev.dataTransfer?.setData?.("text/plain", r.title);
          },
          ondragend: () => { this.#dragFrom = null; } },
        el("span", { class: `bf-icon${r.folder ? " folder" : ""}`, "aria-hidden": "true" }),
        el("span", { class: "bf-item-title" }, r.title), r.deleted ? el("span", { class: "bf-deleted" }, ` (${T("deleted")})`) : null,
        r.typeTitle ? el("span", { class: "bf-type" }, ` ${r.typeTitle}`) : null, r.folder ? el("span", { class: "bf-arrow", "aria-hidden": "true" }, " →") : null);
        list.append(li);
      }
      const st = listState({ rows: rows.length, hidden: l.hidden, q: l.q }, T);
      box.append(list);
      // "Load more" right after the list; a failure of it below
      if (l.next && !l.loading) box.append(el("fluent-button", { size: "small", "data-key": "list-more", onclick: () => this.#more() }, T("Load more")));
      if (l.moreError) box.append(el("div", { class: "error", role: "alert" }, this.#describe(l.moreError)));
      // the slot says "No hits for …" itself; the list says only "empty"
      if (st.empty) box.append(el("p", { class: "bf-note", "data-key": "empty", tabindex: "-1" }, st.empty));
      // without rows the line about entries one cannot read is where the focus goes
      if (st.hidden) box.append(el("p", { class: "bf-hidden", role: "note", ...(rows.length || st.empty ? {} : { "data-key": "empty", tabindex: "-1" }) }, st.hidden));
      if (l.loading) box.append(el("p", { class: "bf-note" }, T("Loading…")));
    }
    box.append(this.#keep(this.#errorEl ??= el("div", { class: "error", role: "alert" }), this.#actionError ?? ""));
    if (this.#actionError && this.#actionRoom) box.append(this.#actionRoom);
    // the result of an own action; "Undo" beside it (not inside the live region)
    // the link stays only while the refusal it belongs to is the result line
    if (this.#statusRoom && this.#statusRoom.text !== this.#status) this.#statusRoom = null;
    box.append(el("div", { class: "bf-result" }, status, this.#statusRoom?.node ?? null,
      this.#undo ? el("fluent-button", { size: "small", "data-key": "undo", onclick: () => this.#run("undo") }, T("Undo")) : null));
    box.append(this.#uploads ??= el("div", { class: "bf-uploads" }));
    this.#renderUploads();
    return box;
  }

  /** "Load more" of the list: the focus goes to the first entry added (else stays on the list). */
  async #more() {
    const before = this.#list?.rows.length ?? 0;
    const l = await this.#loadList(false);
    const added = l?.rows[before];
    if (added) this.#focus(`i:${added.id}`);
    else if (l) this.#focusList();
  }

  /** The search slot over the list: the server searches with `list-search`, else only what is loaded is filtered. */
  #slot() {
    const s = this.#slotEl ??= (() => {
      const x = globalThis.document.createElement("base-search-slot");
      x.setAttribute?.("label", this.#t("Search in this folder"));
      x.search = (text, signal) => {
        if (!this.#search) { this.#list = { ...(this.#list ?? {}), q: text }; this.render(); const f = loadedFilter(text); const rows = (this.#list?.rows ?? []); return Promise.resolve({ items: f ? rows.filter((r) => f({ displayName: r.title, badge: r.typeTitle })) : rows, loaded: rows.length }); }
        return this.#loadList(true, { q: text, signal }).then((l) => (l ? { items: l.rows, more: !!l.next } : null));
      };
      x.addEventListener?.("clear", () => { if (this.#list?.q) this.#loadList(true, { q: "" }); });
      // the field's own `select` (text selected) is not the block's event
      x.addEventListener?.("select", (ev) => ev.stopPropagation?.());
      return x;
    })();
    if (this.#search) s.removeAttribute?.("loaded"); else s.setAttribute?.("loaded", "");
    return s;
  }

  /** The rows of the batch: drawn once per batch, then changed in place (buttons and focus stay). */
  #renderUploads() {
    const box = this.#uploads, b = this.#batch;
    if (!box) return;
    if (!b) { if (box.children?.length) box.replaceChildren(); this.#uploadView = null; return; }
    const T = this.#t;
    let u = this.#uploadView;
    if (!u || u.batch !== b) {
      const list = el("ul", { class: "bf-upload-list", "aria-label": T("Upload…") });
      const rows = b.rows.map((r, i) => {
        const state = el("span", {});
        const msg = el("div", { class: "error" });
        const cancel = el("fluent-button", { size: "small", "data-key": `up:${i}`, "aria-label": fill(T("Cancel {name}"), { name: r.name }),
          onclick: () => { b.cancel(i); if (b.over && this.#batch === b) this.#afterBatch(b); } }, T("Cancel"));
        const li = el("li", { class: "bf-upload" }, el("span", { class: "bf-upload-name" }, r.name), " ", state, msg, cancel);
        list.append(li);
        return { state, msg, cancel };
      });
      const halt = el("div", { class: "error", role: "alert" });
      u = this.#uploadView = { batch: b, list, rows, halt, haltText: null };
      box.replaceChildren(list, halt);
    } else if (box.children?.[0] !== u.list) box.replaceChildren(u.list, u.halt);
    b.rows.forEach((r, i) => {
      const x = u.rows[i];
      if (r.status === UPLOADING) {
        x.state.setAttribute("role", "progressbar");
        x.state.setAttribute("aria-label", r.name);
        x.state.setAttribute("aria-valuemin", "0"); x.state.setAttribute("aria-valuemax", "100");
        // one request has no progress to tell: an indeterminate bar
        if (r.single) x.state.removeAttribute("aria-valuenow"); else x.state.setAttribute("aria-valuenow", String(Math.round(r.percent)));
      } else for (const a of ["role", "aria-label", "aria-valuemin", "aria-valuemax", "aria-valuenow"]) x.state.removeAttribute(a);
      this.#keep(x.state, statusText(r, T));
      this.#keep(x.msg, r.message ?? "");
      if (r.status === WAITING || r.status === UPLOADING) x.cancel.removeAttribute("hidden"); else x.cancel.setAttribute("hidden", "");
    });
    const haltText = b.halted?.message ?? null;
    if (haltText !== u.haltText) {
      u.haltText = haltText;
      u.halt.replaceChildren(...(haltText ? [haltText, " ", el("fluent-button", { size: "small", "data-key": "up-resume",
        onclick: async () => { await b.resume(); if (this.#batch === b) this.#afterBatch(b); } }, T("Try again"))] : []));
      if (haltText) u.halt.removeAttribute("hidden"); else u.halt.setAttribute("hidden", "");
    }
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
      const rows = (p.data.parts ?? []).flatMap((part) => Object.entries(part.attributes ?? {}).map(([k, v]) =>
        el("tr", {}, el("th", { scope: "row" }, part.attributeTitles?.[k] ?? k), el("td", {}, shown(v)))));
      if (rows.length) box.append(el("table", { class: "bf-attrs" }, el("tbody", {}, ...rows)));
    }
    const open = objectAddress(p.id);
    if (open) box.append(el("a", { class: "link", href: open }, T("Open")));
    return box;
  }
}
customElements.define("base-folder", BaseFolder);

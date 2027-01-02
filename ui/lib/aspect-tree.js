// The decisions of the building block <base-aspect-tree> without DOM: which aspects it shows, what
// the address selects, how a selection is written into the address, and the context the page's
// components get. `ui/frame.js` keeps the trees (the frame's own tree code) and renders what this
// decides. Everything that reaches the network, the history or the page is injected, so that it
// runs under node --test.
import { readAddress, pageAddress, placeContext, placeNode, readNodeContext } from "./pagenav.js";
import { parsePageKey, pageKey } from "./pages.js";

/** Parameters of a page that belong to the node shown: a new node drops them, the same node keeps them. */
export const DROPPED = Object.freeze(["v", "q", "filter", "all"]);
/** The key in `history.state` that marks an entry of a page whose building block owns its `a` and `n`. */
export const STATE_KEY = "i3cmTree";
/** The values of `detail`; anything else is `pane`. */
export const DETAILS = Object.freeze(["pane", "page", "none"]);
/** The aspect of the stable object address `a=_id&n=o:<id>`: every object under its root. */
export const ID_ASPECT = "_id";

/**
 * Whether the tree is opened to `target`: not for an object in the aspect `_id` (an object opened
 * at its stable address), whose root lists every object; any other node is searched for.
 */
export const searched = (target) => !(target?.aspect === ID_ASPECT && String(target?.node ?? "").startsWith("o:"));

/**
 * Where the focus goes once a page with the building block is built: on the entry selected
 * ("entry"), else on the tree ("tree"); nowhere (null) when the page was not built by a navigation
 * (a typed address, Back or Forward) or the focus is elsewhere than on the body.
 */
export const buildFocus = ({ navigated = false, idle = false, selected = false } = {}) => (!navigated || !idle ? null : selected ? "entry" : "tree");

/**
 * The aspects a building block shows, in order: `*` (alone or among other names) every aspect the
 * person may read, in the order of `readable` (GET /v1/aspects); otherwise the names given,
 * separated by spaces, in their order, each once, those the person may not read left out.
 */
export function treeAspects(attr, readable) {
  const list = (Array.isArray(readable) ? readable : []).filter((a) => a && typeof a.name === "string" && a.name);
  const want = String(attr ?? "").trim().split(/\s+/).filter(Boolean);
  if (want.includes("*")) return list;
  const byName = new Map(list.map((a) => [a.name, a]));
  return [...new Set(want)].map((n) => byName.get(n)).filter(Boolean);
}

/** The detail of a building block: `pane` (default), `page` or `none`. */
export const treeDetail = (value) => (DETAILS.includes(value) ? value : "pane");

/** The selector of several aspects: `tabs` as given, otherwise `select`. */
export const treeSwitch = (value) => (value === "tabs" ? "tabs" : "select");

/**
 * Mark the tab `id` of a tab list as the aspect shown: its `activeid` (the property, which the
 * list mirrors to the attribute only later), the one tab stop and `focusgroupstart` on it (the
 * list sets both only when it is built), and the focus on it if it stood on another tab of the
 * list, so that focusing a tab never names another aspect than the one shown. Returns whether
 * the focus moved. `tabs` are the list's tabs, `focused` the element with the focus; `native`
 * whether the browser has its own `focusgroup` (the tab stops are then left to it).
 */
/**
 * The aspect a `change` of the tab list switches to, or null: only a change of the list itself
 * (not one bubbling from inside), after an aspect is shown, to a tab of another aspect. The list
 * reports its own start and every tab the frame marks as a change too.
 */
export function tabSwitch(ev, list, shown) {
  if (!ev || ev.target !== list || !shown) return null;
  const name = ev.detail?.dataset?.aspect ?? null;
  return name && name !== shown ? name : null;
}

export function markTab(list, tabs, id, focused, { native = false } = {}) {
  const tab = tabs.find((t) => t.id === id);
  if (!tab) return false;
  if (list.activeid !== id) list.activeid = id;
  for (const t of tabs) {
    // a browser's own focusgroup keeps the tab stops itself (from focusgroupstart)
    if (!native) t.tabIndex = t === tab ? 0 : -1;
    t.toggleAttribute("focusgroupstart", t === tab);
  }
  if (!focused || focused === tab || !tabs.includes(focused)) return false;
  tab.focus();
  return true;
}

/** The id of the object a tree entry stands for, or null (groups, folders, the root, files). */
export function objectOf(target) {
  if (!target || target.file) return null;
  if (target.entry?.id) return String(target.entry.id);
  const n = String(target.node ?? "");
  return n.startsWith("o:") ? n.slice(2) : null;
}

/** Whether two selections name the same node (`null`: nothing selected in that aspect). */
export function sameNode(x, y) {
  return (x?.aspect ?? null) === (y?.aspect ?? null) && (x?.node ?? null) === (y?.node ?? null) && (x?.file ?? null) === (y?.file ?? null);
}

/** What an address names: `{aspect, node, file}`; `aspect` null without `a`, `node` null without `n`. */
export function addressTarget(hash) {
  const h = readAddress(hash);
  return { aspect: h.a ?? null, node: h.a != null && h.n != null ? h.n : null, file: h.a != null && h.n != null && h.f != null ? h.f : null };
}

/**
 * The address with `target` selected (`{aspect, node, file}`; `node` null: the aspect, nothing
 * selected): `a`, `n` and `f` set, every other parameter kept in its place; a different node drops
 * `v`, `q`, `filter` and `all`, the same node keeps them (as does an address without `a`).
 */
export function nodeAddress(hash, target) {
  const cur = readAddress(hash);
  const out = { ...cur };
  // completing an address that named no aspect changes no node
  const was = addressTarget(hash);
  if (was.aspect != null && !sameNode(was, target)) for (const k of DROPPED) delete out[k];
  out.a = target.aspect;
  out.n = target.node ?? null;
  out.f = target.node != null ? target.file ?? null : null;
  return pageAddress(out);
}

/**
 * How a selection is written: `{method, hash}` with `pushState` for the person's choice (Back
 * returns to the node before) and `replaceState` for completing the address without one; null when
 * the address names that selection already. The person's choice of the node of the address drops
 * `q` by `replaceState` (no second entry for the same node), else writes nothing.
 */
export function addressStep(hash, target, { person = false } = {}) {
  if (sameNode(addressTarget(hash), target)) {
    // the person chose the node selected again: the search (`q`) closes, in the same entry
    const cur = readAddress(hash);
    if (!person || cur.q == null) return null;
    delete cur.q;
    return { method: "replaceState", hash: pageAddress(cur) };
  }
  return { method: person ? "pushState" : "replaceState", hash: nodeAddress(hash, target) };
}

/**
 * The selection of one building block on a page:
 *   api        the frame's api() (GET /v1/aspects/{a}/node)
 *   history, location  where the address is written and read
 *   key()      the key of the page shown (the frame's nav.shown)
 *   aspects    the aspects shown ([{name, displayName}], treeAspects)
 *   detail     "pane" | "page" | "none"
 *   tree       { show(aspect), mark(target, live) => Promise<boolean>, clear() }: the trees of
 *              the frame; `show` puts the tree of an aspect in view, `mark` selects a node in it
 *              (expanding the path as far as it can; no events) and selects nothing once `live()`
 *              is false, `clear` selects nothing
 *   apply(r)   `{target, context, detail, notice, failure, setContext}`: give the page's
 *              components `context` (when `setContext`) and draw the detail
 *   selected(context)  dispatch `select` on the building block
 *   open(id)   detail "page": open the object of an object node
 *   given()    the context the frame gave the page for the node of its address (at the start)
 *   drives()   whether this block owns the page's address (the first block of the page); another
 *              block writes and reads no address and leaves the page's context alone
 * A selection overtaken by a newer one is not applied; a newer selection, `clear`, a switch of the
 * aspect and Back or Forward end every expansion still running (its `live()` turns false).
 */
export function aspectTreeNav({ api, history, location, key, aspects, detail = "pane", tree, apply = () => {}, selected = () => {}, open = () => {}, drives = () => true, given = () => null }) {
  const names = aspects.map((a) => a.name);
  let shown = names[0] ?? null, drawn = false, current = null, context = null, seq = 0, gen = 0;

  const mark = () => ({ ...(history.state && typeof history.state === "object" ? history.state : {}), [STATE_KEY]: key() });
  const pageOf = (hash) => { const k = parsePageKey(readAddress(hash).p); return k ? pageKey(k) : null; };
  const showAspect = (aspect) => { if (aspect !== shown || !drawn) { shown = aspect; drawn = true; tree.show(aspect); } };
  /**
   * Select `target` in its tree; an expansion that fails or is overtaken selects nothing (false).
   * An object of `_id` is not searched for: nothing is selected (false).
   */
  const markTo = (target) => {
    if (!searched(target)) { clearTree(); return Promise.resolve(false); }
    const g = ++gen; return Promise.resolve().then(() => tree.mark(target, () => g === gen)).then((x) => !!x && g === gen, () => false); };
  const clearTree = () => { ++gen; tree.clear(); };
  /** The root of an aspect, marked when the address names the aspect and no node (context null). */
  const rootOf = (aspect) => ({ aspect, node: "" });
  const write = (target) => {
    if (!drives()) return;
    const step = addressStep(location.hash, target, { person: true });
    if (step) history[step.method](mark(), "", step.hash);
  };

  /**
   * Read and apply the context of `target` (null: none). `setContext` false: the page's context is
   * left as it is (the frame gave it, or this block does not drive the page); the node is still
   * read for the pane and for `select`. `event`: dispatch `select`. Resolves to the context, or
   * undefined when overtaken or the session ended. Independent of the expansion of the tree.
   */
  async function take(target, { setContext = true, event = false } = {}) {
    const n = ++seq;
    let r = { context: null, detail: null, notice: null, failure: null };
    const read = !!target && (setContext || event || detail === "pane" || !own());
    const quick = target ? quickContext(target) : null;
    // detail none: `select` at once (the address is written), the context of a node read follows
    if (event && detail === "none") { selected(quick ?? null); event = false; }
    if (read) {
      if (quick !== undefined) r = { ...r, context: quick };
      else {
        try { r = await readNodeContext(api, target.aspect, target.node, target.entry ?? null, { readable: names }); }
        catch { return undefined; } // the session ended
      }
    }
    if (n !== seq) return undefined;
    // not read: the node of the address, whose context the frame gave the page
    context = read || !target ? r.context : given() ?? null;
    apply({ ...r, target, setContext });
    if (event) selected(r.context);
    return r.context;
  }
  const own = () => drives();
  /** The context of a node that is not read (a place), else undefined. */
  function quickContext(target) {
    // a file, and a folder the kernel listed (whatever the shape of its id), are places
    if (target.file || (target.entry && String(target.node).startsWith("f:"))) return placeContext(target.aspect, target.entry ?? { node: target.node, file: true, name: target.file });
    if (placeNode(target.aspect, target.node, names)) return placeContext(target.aspect, target.entry ?? { node: target.node });
    return undefined;
  }

  return {
    get aspect() { return shown; },
    get current() { return current; },
    /** The context of the node selected (null while none is). */
    get context() { return context; },
    /** Whether this block owns the entry of the history shown (Back and Forward between its nodes). */
    owns: () => own() && !!key() && history.state?.[STATE_KEY] === key() && pageOf(location.hash) === key(),
    /**
     * The start, reading the address as it is now: the entry is marked; without `a` the first
     * aspect is shown with its root marked, and `a` completes the address (replaceState). `a` of an
     * aspect shown: its tree, the node of `n` selected, without `n` its root marked. `a` of another
     * aspect: the first aspect, nothing selected, the page's context as it is. A block that does
     * not drive the page shows its first aspect and reads no address.
     */
    async start() {
      if (!names.length) return;
      if (!own()) { showAspect(names[0]); return; }
      const at = addressTarget(location.hash);
      if (at.aspect == null) {
        showAspect(names[0]);
        history.replaceState(mark(), "", nodeAddress(location.hash, { aspect: names[0], node: null }));
        await markTo(rootOf(names[0]));
        return;
      }
      history.replaceState(mark(), "", location.hash);
      if (!names.includes(at.aspect)) { showAspect(names[0]); return; }
      showAspect(at.aspect);
      // an aspect without a node: its root marked, as after a switch in the selector
      if (at.node == null) { await markTo(rootOf(at.aspect)); return; }
      current = at;
      // the frame read the node for the page already; the pane draws it
      await Promise.all([markTo(at), take(at, { setContext: false })]);
    },
    /** The person selected a node in the tree of `aspect` (entry of the listing). */
    async choose(aspect, entry) {
      const target = { aspect, node: entry.node ?? "", file: entry.file ? entry.name || entry.displayName || "" : null, entry };
      // the tree shows the person's selection: an expansion still running stops
      ++gen;
      if (detail === "page" && objectOf(target)) { open(objectOf(target)); return undefined; }
      write(target);
      current = target;
      return take(target, { setContext: own(), event: true });
    },
    /**
     * The person chose another aspect in the selector: its tree with its root marked (the address
     * names no node), context null.
     */
    async switchTo(aspect) {
      if (!names.includes(aspect) || aspect === shown) return undefined;
      showAspect(aspect);
      clearTree();
      current = null;
      write({ aspect, node: null });
      const [, c] = await Promise.all([markTo(rootOf(aspect)), take(null, { setContext: own(), event: true })]);
      return c;
    },
    /**
     * Back or Forward: an entry this block owns selects the node of its address and sets the
     * context anew, without writing the address; true then (the frame does not rebuild the page).
     * An address with `a` of an aspect shown and no `n` marks its root, context null.
     */
    async popstate() {
      if (!this.owns()) return false;
      const at = addressTarget(location.hash);
      current = at.aspect != null && at.node != null ? at : null;
      let marked = null;
      if (current && names.includes(at.aspect)) { showAspect(at.aspect); marked = markTo(current); }
      else if (at.aspect != null && names.includes(at.aspect)) { showAspect(at.aspect); clearTree(); marked = markTo(rootOf(at.aspect)); }
      else clearTree();
      // a node of an aspect not shown is still the node the page is about
      await Promise.all([marked, take(current, { event: true })]);
      return true;
    },
    /** Select a node from code: in the tree and as context; no address, no `select` event. Resolves to whether the tree shows it. */
    async select(aspect, node, file = null) {
      if (!names.includes(aspect)) return false;
      const target = { aspect, node: String(node ?? ""), file: file ?? null };
      showAspect(aspect);
      current = target;
      const [found] = await Promise.all([markTo(target), take(target, { setContext: own() })]);
      return found;
    },
    /** The node selected read again (after a write in the detail). */
    again: () => take(current, { setContext: own() }),
  };
}

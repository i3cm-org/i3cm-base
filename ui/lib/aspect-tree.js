// The decisions of the building block <base-aspect-tree> without DOM: which aspects it shows, what
// the address selects, how a selection is written into the address, and the context the page's
// components get. `ui/frame.js` keeps the trees (the frame's own tree code) and renders what this
// decides. Everything that reaches the network, the history or the page is injected, so that it
// runs under node --test.
import { readAddress, pageAddress, placeContext, readNodeContext } from "./pagenav.js";
import { parsePageKey, pageKey } from "./pages.js";

/** Parameters of a page that belong to the node shown: a new node drops them, the same node keeps them. */
export const DROPPED = Object.freeze(["v", "q", "filter", "all"]);
/** The key in `history.state` that marks an entry of a page whose building block owns its `a` and `n`. */
export const STATE_KEY = "i3cmTree";
/** The values of `detail`; anything else is `pane`. */
export const DETAILS = Object.freeze(["pane", "page", "none"]);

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
 * the address names that selection already.
 */
export function addressStep(hash, target, { person = false } = {}) {
  if (sameNode(addressTarget(hash), target)) return null;
  return { method: person ? "pushState" : "replaceState", hash: nodeAddress(hash, target) };
}

/**
 * The selection of one building block on a page:
 *   api        the frame's api() (GET /v1/aspects/{a}/node)
 *   history, location  where the address is written and read
 *   key()      the key of the page shown (the frame's nav.shown)
 *   aspects    the aspects shown ([{name, displayName}], treeAspects)
 *   detail     "pane" | "page" | "none"
 *   tree       { show(aspect), mark(target) => Promise<boolean>, clear() }: the trees of the frame;
 *              `show` puts the tree of an aspect in view, `mark` selects a node in it (expanding
 *              the path as far as it can; no events), `clear` selects nothing
 *   apply(r)   `{target, context, detail, notice, failure, setContext}`: give the page's
 *              components `context` (when `setContext`) and draw the detail
 *   selected(context)  dispatch `select` on the building block
 *   open(id)   detail "page": open the object of an object node
 * A selection overtaken by a newer one is not applied.
 */
export function aspectTreeNav({ api, history, location, key, aspects, detail = "pane", tree, apply = () => {}, selected = () => {}, open = () => {} }) {
  const names = aspects.map((a) => a.name);
  let shown = names[0] ?? null, drawn = false, current = null, context, seq = 0;

  const mark = () => ({ ...(history.state && typeof history.state === "object" ? history.state : {}), [STATE_KEY]: key() });
  const pageOf = (hash) => { const k = parsePageKey(readAddress(hash).p); return k ? pageKey(k) : null; };
  const showAspect = (aspect) => { if (aspect !== shown || !drawn) { shown = aspect; drawn = true; tree.show(aspect); } };

  /**
   * Read and apply the context of `target` (null: none). `setContext` false: only draw the detail
   * (the frame gave the page its context); then the node is read only for the pane. `event`:
   * dispatch `select`. Resolves to the context, or undefined when overtaken or the session ended.
   */
  async function take(target, { setContext = true, event = false } = {}) {
    const n = ++seq;
    let r = { context: null, detail: null, notice: null, failure: null };
    if (target && (setContext || detail === "pane")) {
      try {
        r = target.file ? { ...r, context: placeContext(target.aspect, target.entry ?? { node: target.node, file: true, name: target.file }) }
          : await readNodeContext(api, target.aspect, target.node, target.entry ?? null);
      } catch { return undefined; } // the session ended
    }
    if (n !== seq) return undefined;
    if (setContext) context = r.context;
    apply({ ...r, target, setContext });
    if (event) selected(r.context);
    return r.context;
  }

  return {
    get aspect() { return shown; },
    get current() { return current; },
    /** The context last given to the page's components (undefined before the first). */
    get context() { return context; },
    /** Whether this block owns the entry of the history shown (Back and Forward between its nodes). */
    owns: () => !!key() && history.state?.[STATE_KEY] === key() && pageOf(location.hash) === key(),
    /**
     * The start: the entry is marked; without `a` the first aspect is shown, nothing selected, and
     * `a` completes the address (replaceState). `a` of an aspect shown: its tree, the node of `n`
     * selected. `a` of another aspect: the first aspect, nothing selected, the page's context as it is.
     */
    async start() {
      if (!names.length) return;
      const at = addressTarget(location.hash);
      if (at.aspect == null) {
        showAspect(names[0]);
        history.replaceState(mark(), "", nodeAddress(location.hash, { aspect: names[0], node: null }));
        return;
      }
      history.replaceState(mark(), "", location.hash);
      if (!names.includes(at.aspect)) { showAspect(names[0]); return; }
      showAspect(at.aspect);
      if (at.node == null) return;
      current = at;
      // the frame read the node for the page already; the pane draws it
      await Promise.all([tree.mark(at), take(at, { setContext: false })]);
    },
    /** The person selected a node in the tree of `aspect` (entry of the listing). */
    async choose(aspect, entry) {
      const target = { aspect, node: entry.node ?? "", file: entry.file ? entry.name ?? entry.displayName ?? "" : null, entry };
      if (detail === "page" && objectOf(target)) { open(objectOf(target)); return undefined; }
      const step = addressStep(location.hash, target, { person: true });
      if (step) history[step.method](mark(), "", step.hash);
      current = target;
      return take(target, { event: true });
    },
    /** The person chose another aspect in the selector: its tree, nothing selected, context null. */
    async switchTo(aspect) {
      if (!names.includes(aspect) || aspect === shown) return undefined;
      showAspect(aspect);
      tree.clear();
      current = null;
      const step = addressStep(location.hash, { aspect, node: null }, { person: true });
      if (step) history[step.method](mark(), "", step.hash);
      return take(null, { event: true });
    },
    /**
     * Back or Forward: an entry this block owns selects the node of its address and sets the
     * context anew, without writing the address; true then (the frame does not rebuild the page).
     */
    async popstate() {
      if (!this.owns()) return false;
      const at = addressTarget(location.hash);
      current = at.aspect != null && at.node != null ? at : null;
      let marked = null;
      if (at.aspect != null && names.includes(at.aspect)) {
        showAspect(at.aspect);
        if (current) marked = tree.mark(current); else tree.clear();
      } else tree.clear();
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
      const [found] = await Promise.all([tree.mark(target), take(target)]);
      return !!found;
    },
    /** The node selected read again (after an operation of the detail). */
    again: () => take(current),
  };
}

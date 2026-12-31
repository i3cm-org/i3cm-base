// Activation of entries of the navigation tree, without the rest of the frame: an entry is
// activated when the person clicks it or presses Enter on it, also when it is selected already, and
// one gesture activates once. The tree component may derive a click from Enter, synchronously or in
// a later task; that click is the same gesture. The marker is set in the capture phase, before any
// listener of the item or of the component can run, so the order of their listeners does not
// matter. Space only selects (the convention of a tree): it activates nothing.

/**
 * Whether a click comes from the expander of its entry: the chevron of fluent-tree-item (the part
 * `chevron` of its shadow root, or content of the entry in its slot `chevron`). The composed path
 * is walked up to the first tree entry; an entry nested in it is a click on that entry.
 */
export function fromExpander(ev) {
  const path = typeof ev?.composedPath === "function" ? ev.composedPath() : [];
  for (const n of path) {
    if (n?.localName === "fluent-tree-item") return false;
    const part = typeof n?.getAttribute === "function" ? n.getAttribute("part") ?? "" : "";
    if (part.split(/\s+/).includes("chevron")) return true;
    if (typeof n?.getAttribute === "function" && n.getAttribute("slot") === "chevron") return true;
  }
  return false;
}

/**
 * Wire activation on `tree` (an element or any EventTarget):
 *   pageOf(item)   the page of a tree entry, or null (an entry of an aspect)
 *   open(page)     an entry of a page is activated: open the page (a new history entry)
 *   entry(item)    any other entry is activated (before the component handles the gesture, so
 *                  `item.selected` is still what it was before), e.g. to show its node again
 *   acting(item)   the person acts on this entry, by click or any key (before anything else runs), e.g. to forget a
 *                  selection the frame set itself
 *   ignore(ev)     a click that activates nothing (still a gesture: `acting` runs), e.g. fromExpander
 *   defer(fn)      run fn after the current task (default: setTimeout 0)
 * Returns `{ activated(item) }`: whether a click or Enter on this entry is being handled in the
 * current task (a selection it causes is the activation's; any other selection, by Space, is not).
 */
export function treeActivation(tree, { pageOf, open, entry = () => {}, acting = () => {}, ignore = () => false, defer = (fn) => setTimeout(fn, 0) }) {
  /** The entry Enter was pressed on, until the task ends. */
  let entered = null;
  /** The entry clicked or entered, until the task ends. */
  let activated = null;
  const itemOf = (ev) => ev.target?.closest?.("fluent-tree-item") ?? null;
  const activate = (item) => {
    activated = item;
    defer(() => { if (activated === item) activated = null; });
    const page = pageOf(item);
    if (page) open(page); else entry(item);
  };
  tree.addEventListener("keydown", (ev) => {
    const item = itemOf(ev);
    if (!item) return;
    acting(item);
    if (ev.key !== "Enter") return;
    entered = item;
    defer(() => { if (entered === item) entered = null; });
    activate(item);
  }, true);
  tree.addEventListener("click", (ev) => {
    const item = itemOf(ev);
    if (!item) return;
    acting(item);
    if (entered === item || ignore(ev)) return;
    activate(item);
  }, true);
  return { activated: (item) => item != null && activated === item };
}

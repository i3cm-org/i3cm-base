// Activation of entries of the navigation tree, without the rest of the frame: a page opens when
// the person clicks its entry or presses Enter on it, also when the entry is selected already, and
// one gesture opens once. The tree component may derive a click from Enter, synchronously or in a
// later task; that click is the same gesture. The marker is set in the capture phase, before any
// listener of the item or of the component can run, so the order of their listeners does not matter.

/**
 * Wire activation on `tree` (an element or any EventTarget):
 *   pageOf(item)   the page of a tree entry, or null (entries of aspects are left to `change`)
 *   open(page)     open the page (a new history entry)
 *   acting(item)   the person acts on this entry, by click or any key (before anything else runs), e.g. to forget a
 *                  selection the frame set itself
 *   defer(fn)      run fn after the current task (default: setTimeout 0)
 */
export function treeActivation(tree, { pageOf, open, acting = () => {}, defer = (fn) => setTimeout(fn, 0) }) {
  /** The entry Enter was pressed on, until the task ends. */
  let entered = null;
  const itemOf = (ev) => ev.target?.closest?.("fluent-tree-item") ?? null;
  tree.addEventListener("keydown", (ev) => {
    const item = itemOf(ev);
    if (!item) return;
    acting(item);
    if (ev.key !== "Enter") return;
    const page = pageOf(item);
    if (!page) return;
    entered = item;
    defer(() => { if (entered === item) entered = null; });
    open(page);
  }, true);
  tree.addEventListener("click", (ev) => {
    const item = itemOf(ev);
    if (!item) return;
    acting(item);
    const page = pageOf(item);
    if (!page || entered === item) return;
    open(page);
  }, true);
}

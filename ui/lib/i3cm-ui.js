// @i3cm/ui: the building blocks the frame shares with module code (import map "@i3cm/ui").
//   import { el, svg, ApiError, I3cmElement, pageHref, fetchAll } from "@i3cm/ui";
// Module code imports nothing else but its own files (typecat check: ui.import).
// module names as the kernel documents them, page names lower case
import { MODULE_NAME, PAGE_NAME } from "./names.js";

/** Create an element: attributes (on… names add listeners, true sets an empty attribute), children. */
export function el(tag, attrs = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs ?? {})) {
    if (k.startsWith("on") && typeof v === "function") e.addEventListener(k.slice(2), v);
    else if (v === true) e.setAttribute(k, "");
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  for (const k of kids.flat()) if (k != null) e.append(k instanceof Node ? k : String(k));
  return e;
}

/** Like el, in the SVG namespace. */
export function svg(tag, attrs = {}, ...kids) {
  const e = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs ?? {})) {
    if (k.startsWith("on") && typeof v === "function") e.addEventListener(k.slice(2), v);
    else if (v !== false && v != null) e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k != null) e.append(k instanceof Node ? k : String(k));
  return e;
}

export { ApiError } from "./api-error.js";
export { renderMarkdown, renderDescription, splitFrontMatter } from "./markdown.js";
export { fetchAll, loadBatches } from "./fetching.js";

/**
 * Actions on files that module code offers (e.g. "Open in office"): the frame shows a button
 * for each action whose `applies({ id, name, api })` is (or resolves to) true next to a file of an
 * object, and calls
 * `run({ id, name, api, show })`; `show(element)` puts an element into the file's preview area.
 */
export const fileActions = [];
export function registerFileAction(action) {
  if (!action || typeof action.label !== "string" || typeof action.applies !== "function" || typeof action.run !== "function"
    || (action.module !== undefined && typeof action.module !== "string") || (action.labelKey !== undefined && typeof action.labelKey !== "string"))
    throw new TypeError("registerFileAction({ label, applies, run, module?, labelKey? })");
  fileActions.push(action);
}

export { apiPath } from "./api-path.js";
// the search slot of the server's lists: its query parameters and whether the server takes them;
// without them, the filter of the entries already loaded
export { slotParams, withSlot, listSearch, aborted, matchesLoaded, loadedFilter } from "./search-slot.js";
// the features a server names (GET /v1/version), and the address parameter `fo` of <base-folder>
// (the folder selected; reserved by the frame, a page does not use the name itself)
export { serverFeatures, hasFeature } from "./features.js";
export { FOLDER_PARAM, addressFolder, withFolder } from "./folders.js";

// helpers for tool pages built from the frame's <base-code-editor>, <base-diagram> and
// <base-issue-list> (registered by the frame for every page)
export { packages } from "./catalog.js";
export { fromCheckApi, positionOf, modeOf } from "./issues.js";
export { languageOf } from "./highlight.js";
export { referenceSnippet } from "./diagram.js";

// the building blocks <base-operation-form> (one operation with the parameters typed in) and
// <base-principal-picker> (people, groups, drones or objects by name), registered by the frame for
// every page; their classes and helpers for module code that builds them itself
export { BaseOperationForm } from "../components/operation-form.js";
export { BasePrincipalPicker } from "../components/principal-picker.js";
export { operationPath, readSchema, operationBody } from "./operation-form.js";
export { PRINCIPAL_TYPES, principalTypes } from "./principal-search.js";

/**
 * The invitation secret in a location hash (`#invite=<secret>`), or null. The frame redeems it
 * and removes the fragment at once, so it stays neither in the address bar nor in the history.
 */
export function inviteFromHash(hash) {
  const m = /^#?invite=([A-Za-z0-9_-]{16,200})$/.exec(String(hash ?? ""));
  return m ? m[1] : null;
}

/** Messages of a Fluent (.ftl) file: simple `key = value` entries, continuation lines indented. */
export function parseFtl(text) {
  const out = {};
  let key = null;
  for (const line of String(text ?? "").split(/\r?\n/)) {
    if (/^\s*#/.test(line) || !line.trim()) { key = null; continue; }
    const m = /^([A-Za-z][\w-]*)\s*=\s*(.*)$/.exec(line);
    if (m) { key = m[1]; out[key] = m[2]; }
    else if (key && /^\s/.test(line)) out[key] += (out[key] ? " " : "") + line.trim();
  }
  return out;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
/** The stable address of an object in the frame: `#a=_id&n=o:<id>` (the object in the view `_id`).
 *  Guaranteed across versions; throws for anything that is not an object id. */
export function objectHref(id) {
  if (!UUID.test(String(id))) throw new TypeError(`not an object id: ${id}`);
  return `#a=_id&n=o:${String(id).toLowerCase()}`;
}
/** The address of a page of a module: `#p=<module>/<name>`, with `a`, `n` and `v` appended where given
 *  (each encoded). Throws a TypeError for a module or page name outside these rules. */
export function pageHref(module, name = "main", { a, n, v } = {}) {
  if (typeof module !== "string" || !MODULE_NAME.test(module)) throw new TypeError(`not a module name: ${module}`);
  if (typeof name !== "string" || !PAGE_NAME.test(name)) throw new TypeError(`not a page name: ${name}`);
  let h = `#p=${module}/${name}`;
  for (const [k, x] of [["a", a], ["n", n], ["v", v]]) if (x != null) h += `&${k}=${encodeURIComponent(x)}`;
  return h;
}
/** Open an object in the frame (the view `_id`), e.g. from a calendar entry or a list of a page. */
export function open(id, loc = globalThis.location) {
  const h = objectHref(id);
  if (loc) loc.hash = h;
  return h;
}

/** The title of a tool page template: `data-title-key` translated with the module's texts `t`,
 *  else `data-title`, else the page's name. */
export function toolPageTitle(template, t = (k) => k) {
  const { titleKey: key, title, page } = template.dataset ?? {};
  if (key) { const s = t(key); if (s && s !== key) return s; }
  return title || page;
}

/** t(key, args) over a module's i18n ({lang: ftl}) for a language ("de-DE" falls back to "de", then "en"). */
export function translator(i18n = {}, lang = "en") {
  // key by key: the chosen language over its base language over English (a missing key shows the next one, not its name)
  const chain = [...new Set([lang, lang.split("-")[0], "en"])].filter((l) => i18n[l] != null);
  if (!chain.length) { const any = Object.keys(i18n).find((l) => i18n[l] != null); if (any) chain.push(any); }
  const msgs = Object.assign({}, ...chain.reverse().map((l) => parseFtl(i18n[l])));
  return (key, args = {}) => (msgs[key] ?? key).replace(/\{\s*\$(\w+)\s*\}/g, (_, n) => (args[n] ?? `{$${n}}`));
}

/**
 * Base class for module components. The frame sets, after the element is in the document:
 *   api      authenticated fetch of the frame; throws ApiError for answers that are not ok
 *   context  { id, aspect, type, node, attrs } of the object the snippet shows (null on pages)
 *   lang     language of the user ("de-DE")
 *   theme    "light" | "dark" (the frame sets it again on every change)
 *   t        t(key, args): texts from the module's .ftl files
 *   catalog  () => Promise of the catalog (fetched once, on request)
 * Each change calls update(); override it to render. Dispatch `changed()` after a write, so that
 * the frame reloads what it shows.
 */
// outside a browser (tests without installDom) the class still loads
export class I3cmElement extends (globalThis.HTMLElement ?? class {}) {
  static get frameProps() { return ["api", "context", "lang", "theme", "t", "catalog"]; }
  connectedCallback() { this.#schedule(); }
  /** Render; called (once per microtask) after the frame set or changed one of its properties. */
  update() {}
  /** Tell the frame that data changed (event i3cm-changed, bubbles out of shadow roots). */
  changed(detail = {}) { this.dispatchEvent(new CustomEvent("i3cm-changed", { detail, bubbles: true, composed: true })); }
  #pending = false;
  #schedule() {
    if (this.#pending) return;
    this.#pending = true;
    queueMicrotask(() => { this.#pending = false; if (this.isConnected && this.__frame?.api) this.update(); });
  }
  static {
    for (const p of this.frameProps) {
      Object.defineProperty(this.prototype, p, {
        // t answers the key until the frame gave the module's texts
        get() { return this.__frame?.[p] ?? (p === "t" ? (key) => key : undefined); },
        set(v) { (this.__frame ??= {})[p] = v; this.#schedule(); },
        configurable: true,
      });
    }
  }
}

/** The frame properties for module components (an object, or a function of the element), set on every
 *  custom element of root except the frame's own (fluent-*, base-*). */
export function wire(root, props) {
  const els = [...(root.querySelectorAll?.("*") ?? [])].filter((e) => e.localName.includes("-") && !/^(fluent|base)-/.test(e.localName));
  for (const e of els) {
    const set = () => { for (const [k, v] of Object.entries(typeof props === "function" ? props(e) : props)) e[k] = v; };
    // properties set before the element is upgraded would hide the class's setters
    if (customElements.get(e.localName)) set();
    else customElements.whenDefined(e.localName).then(set);
  }
  return els.length;
}

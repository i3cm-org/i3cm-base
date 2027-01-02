// How the frame wires <base-operation-form> and a <base-principal-picker> of its own: each asks for
// it with an event when it is connected without `api` (the form also when its attribute
// `operation` changes); the frame listens on the document and answers here. This is the only way
// the frame wires them, so each is wired once per request. Those already in the tree when the frame
// starts to listen (a static page) are wired once right after.
import { splitOp } from "./actions.js";
import { pageAddress } from "./pagenav.js";

/** The address of an object (where "Open" in an answer goes). */
export const objectAddress = (id) => pageAddress({ a: "_id", n: `o:${id}` });

/** The element that fired a request, also from inside a shadow root. */
const sourceOf = (ev) => ev?.composedPath?.()[0] ?? ev?.target ?? null;

/**
 * Answer the requests of forms and pickers below `target` (the frame: the document).
 * A form gets `api`, `t`, `mt` (the texts of the module of its `operation`, from `textsOf(ns)`),
 * `open` (goes to the object: `go(address)`, by default the location's hash) and `save`; a picker
 * gets `api` and `t`. A form or picker that has an `api` of its own (set by module code) keeps it,
 * and `t`, `open` and `save` with it: a form gets only `mt` then, a picker nothing. Forms and
 * pickers of their own already below `target` without `api` are wired at once. Returns a function
 * that stops listening.
 */
export function wireOperationForms(target, { api, t, textsOf, save, go = (hash) => { globalThis.location.hash = hash; } }) {
  const open = (id) => go(objectAddress(id));
  const onForm = (ev) => {
    const e = sourceOf(ev);
    if (e?.localName !== "base-operation-form") return;
    const mt = textsOf(splitOp(e.getAttribute("operation"))?.[0] ?? "");
    if (foreign(e)) e.mt = mt; else Object.assign(e, { api, t, mt, open, save });
  };
  const onPicker = (ev) => {
    const e = sourceOf(ev);
    if (e?.localName === "base-principal-picker" && !foreign(e)) Object.assign(e, { api, t });
  };
  // set by module code: not the frame's
  const foreign = (e) => typeof e.api === "function" && e.api !== api;
  target.addEventListener("i3cm-operation-form", onForm);
  target.addEventListener("i3cm-principal-picker", onPicker);
  // connected before the frame listened: their request went unheard (shadow roots are not searched)
  const below = (tag) => [...(target.querySelectorAll?.(tag) ?? [])].filter((e) => !e.api);
  for (const e of below("base-operation-form")) onForm({ target: e });
  for (const e of below("base-principal-picker")) if (!e.closest?.("base-operation-form")) onPicker({ target: e });
  return () => {
    target.removeEventListener?.("i3cm-operation-form", onForm);
    target.removeEventListener?.("i3cm-principal-picker", onPicker);
  };
}

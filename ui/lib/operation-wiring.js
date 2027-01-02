// How the frame wires <base-operation-form> and a <base-principal-picker> of its own: each asks for
// it with an event when it is connected without `api` (the form also when its attribute
// `operation` changes); the frame listens on the document and answers here. This is the only way
// the frame wires them, so each is wired once per request.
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
 * gets `api` and `t`. Returns a function that stops listening.
 */
export function wireOperationForms(target, { api, t, textsOf, save, go = (hash) => { globalThis.location.hash = hash; } }) {
  const open = (id) => go(objectAddress(id));
  const onForm = (ev) => {
    const e = sourceOf(ev);
    if (e?.localName !== "base-operation-form") return;
    Object.assign(e, { api, t, mt: textsOf(splitOp(e.getAttribute("operation"))?.[0] ?? ""), open, save });
  };
  const onPicker = (ev) => {
    const e = sourceOf(ev);
    if (e?.localName === "base-principal-picker") Object.assign(e, { api, t });
  };
  target.addEventListener("i3cm-operation-form", onForm);
  target.addEventListener("i3cm-principal-picker", onPicker);
  return () => {
    target.removeEventListener?.("i3cm-operation-form", onForm);
    target.removeEventListener?.("i3cm-principal-picker", onPicker);
  };
}

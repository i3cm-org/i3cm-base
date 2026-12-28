// Parts of the delete dialog that the frame's tab "Details" and <base-folder> share: reading the
// answer of a delete, whether an object is gone, and the list of the references in the way of a
// delete with "Show all". Everything that reaches the network comes in as `api`.
import { el } from "./dom.js";
import { describeFailure } from "./failure.js";
import { aborted } from "./search-slot.js";
import { mergeBlockers, hasMore, blockerTexts, blockerDetail, readBlockers } from "./blockers.js";
import { objectAddress } from "./folders.js";

/** The JSON body of an answer, or undefined when there is none or it is not an object. */
export async function readAnswer(r) {
  const v = await r.json().catch(() => undefined);
  return v && typeof v === "object" && !Array.isArray(v) ? v : undefined;
}

/** Whether the object of `path` is gone: not found, or read as deleted. Any other failure counts as not gone. */
export async function objectGone(api, path) {
  try { return (await (await api(path)).json())?.deleted === true; }
  catch (e) { return e?.status === 404; }
}

let lists = 0;
/**
 * The references in the way of deleting `id` (`view` from lib/blockers.js): the count, a list of
 * links to the referencing objects (type and id, the field beside), the hints on hidden ones and
 * on settings, and "Show all" while the server counts more than shown: it reads the pages of
 * `GET /v1/objects/{id}/blockers` into the list. `signal` aborts the reading; `cancel` is the
 * button the focus goes to when "Show all" goes away and the list has no count; `T` the texts.
 */
export function blockersList({ api, T = (s) => s, id, view, signal: outer, cancel = null }) {
  // its own controller: the caller's, or the box being gone from the page, stops the reading
  const reading = new AbortController(), signal = reading.signal;
  if (outer?.aborted) reading.abort(); else outer?.addEventListener?.("abort", () => reading.abort(), { once: true });
  const n = ++lists;
  let items = view.items, last = view;
  const count = el("div", { id: `blockers-h-${n}` });
  const list = el("ul", { "aria-labelledby": count.id });
  const hints = el("div");
  const msg = el("div");
  const more = el("fluent-button", { size: "small", onclick: () => showAll() }, T("Show all"));
  const render = () => {
    const tx = blockerTexts(last, T);
    count.textContent = tx.count ?? T("References in the way");
    count.hidden = !tx.count && items.length === 0;
    list.hidden = items.length === 0;
    list.replaceChildren(...items.map((b) => {
      const detail = blockerDetail(b, id, T);
      return el("li", {}, el("a", { class: "link", href: objectAddress(b.object) ?? "#", title: b.object }, `${b.type ?? T("object")} ${b.object.slice(0, 8)}…`), detail ? ` — ${detail}` : "");
    }));
    hints.replaceChildren(...[tx.hidden, tx.settings].filter(Boolean).map((h) => el("div", { class: "error-hint" }, h)));
    more.hidden = !hasMore(last, items.length);
  };
  const page = async (path) => {
    const r = await api(path, { signal });
    return { body: await r.json(), next: r.headers?.get?.("I3cm-Next") ?? null };
  };
  const frame = (f) => (typeof globalThis.requestAnimationFrame === "function" ? globalThis.requestAnimationFrame(f) : setTimeout(f, 0));
  const showAll = async () => {
    const doc = globalThis.document;
    // whether the person started it from the button (disabling it takes the focus away)
    const had = doc?.activeElement === more || !!more.matches?.(":focus-within");
    // the focus left nothing behind meanwhile (the person did not move it elsewhere)
    const lost = () => had && (doc?.activeElement === doc?.body || doc?.activeElement === more || !doc?.activeElement);
    // the button is enabled again (Fluent updates `disabled` after a frame): it takes the focus back
    const back = () => { if (lost()) frame(() => more.focus?.()); };
    more.disabled = true; msg.replaceChildren(el("div", { role: "status" }, T("Loading…")));
    try {
      const done = await readBlockers(id, page, { onPage: (v) => {
        // the box was replaced from outside (the view changed): stop reading
        if (!list.isConnected) reading.abort();
        if (signal.aborted) return;
        items = mergeBlockers(items, v.items);
        // a hint once shown stays: the flags of all pages and the refusal together
        last = { ...v, total: Math.max(v.total, items.length), moreHidden: last.moreHidden || v.moreHidden,
          hiddenSettings: last.hiddenSettings || v.hiddenSettings, capped: last.capped || v.capped };
        render();
      } });
      if (signal.aborted) return;
      msg.replaceChildren();
      // the end of the list: nothing more to show; a list the frame stopped reading keeps the button
      if (done.complete) {
        // the button goes away: the focus moves to the list's count, else to Cancel
        more.hidden = true;
        if (lost()) { if (!count.hidden) { count.tabIndex = -1; count.focus?.(); } else cancel?.focus?.(); }
      } else { more.disabled = false; msg.replaceChildren(el("div", { class: "error-hint" }, T("The server lists only the first of them."))); back(); }
    } catch (e) {
      if (signal.aborted || aborted(e) || !msg.isConnected) return;
      msg.replaceChildren(el("div", { class: "error" }, describeFailure(e, T)));
      more.disabled = false; back();
    }
  };
  render();
  return el("div", {}, count, list, hints, el("div", { class: "of-bar" }, more), msg);
}

// The search slot of lists, trees and pickers, and the suggestions of the header search: what does
// not need a DOM (pure, testable with node --test).
//   queryable(text, min)              whether a text is long enough to ask the server
//   searchAsYouType({ fetch, … })     debounce, cancel and drop late answers while the person types
//   hitCount({ n, more, q, shown }, T) the line above the hits: "{n} hits", "More than {n} hits", none
//   escapeAction(text)                what Escape does: "clear" a text, else "leave"

/** Characters a slot needs before it asks (a list, a tree, a picker). */
export const SLOT_MIN = 2;
/** Characters the header search needs: it searches everything, so it waits for one more. */
export const HEADER_MIN = 3;
/** Milliseconds after the last key press before the slot asks. */
export const SLOT_DELAY = 150;

/** Whether `text`, trimmed, has at least `min` characters (code points, so an emoji is one). */
export function queryable(text, min = SLOT_MIN) {
  return [...String(text ?? "").trim()].length >= Math.max(1, min);
}

/** A text of the frame with `{name}` filled in. */
const fill = (s, args = {}) => s.replace(/\{(\w+)\}/g, (m, k) => (args[k] != null ? String(args[k]) : m));

/**
 * The line above the hits, with the frame's texts `T`: "1 hit", "{n} hits", "More than {n} hits"
 * when the server said there is a further page (`more`), "No hits for “{q}”" for none. With
 * `shown` fewer than `n` (a short list of suggestions): "{shown} of {n} hits", "{shown} of more
 * than {n} hits".
 */
export function hitCount({ n = 0, more = false, q = "", shown = null } = {}, T = (s) => s) {
  if (!n) return fill(T("No hits for “{q}”"), { q: String(q ?? "").trim() });
  if (shown != null && shown < n) return fill(T(more ? "{shown} of more than {n} hits" : "{shown} of {n} hits"), { shown, n });
  if (more) return fill(T("More than {n} hits"), { n });
  return n === 1 ? T("1 hit") : fill(T("{n} hits"), { n });
}

/** What Escape does in a slot: with a text it clears it (and everything shows again); an empty
 *  slot is left (a picker closes). */
export function escapeAction(text) {
  return String(text ?? "") ? "clear" : "leave";
}

const DEFAULT_TIMER = { set: (f, ms) => setTimeout(f, ms), clear: (h) => clearTimeout(h) };

/**
 * Search as you type. `input(text)` on every change: after `delay` ms without a further change the
 * controller calls `fetch(text, signal)` with the trimmed text, if it is `queryable` (`min`); a
 * shorter text (also a first character) cancels what is running and reports `onclear()` each time. A new request aborts the previous
 * one (AbortController) and an answer that arrives after a newer request started is dropped
 * (sequence number), also from a `fetch` that ignores the signal. The same text as the request
 * running or answered last is not asked again (`run` asks it all the same). Callbacks: `onstart(text)`, `onresult(result, text)`,
 * `onerror(error, text)` (never for an abort), `onclear()`. `timer` ({ set, clear }) can be replaced
 * in tests; `delay` and `min` can be changed later.
 */
export function searchAsYouType({ fetch, onstart, onresult, onerror, onclear, min = SLOT_MIN, delay = SLOT_DELAY, timer = DEFAULT_TIMER } = {}) {
  let seq = 0, pending = null, ctl = null, last = null;
  const c = {
    min, delay,
    /** The text changed: ask after the delay (or clear at once when it is too short). */
    input(text) {
      if (pending != null) { timer.clear(pending); pending = null; }
      const q = String(text ?? "").trim();
      if (!queryable(q, c.min)) {
        c.cancel();
        onclear?.();
        return;
      }
      if (q === last) return;
      pending = timer.set(() => { pending = null; c.run(q); }, c.delay);
    },
    /** Ask now, without the delay (Enter); returns the promise of this request (it does not reject). */
    run(text) {
      if (pending != null) { timer.clear(pending); pending = null; }
      const q = String(text ?? "").trim();
      ctl?.abort();
      const mine = ++seq;
      const own = ctl = typeof AbortController === "function" ? new AbortController() : null;
      last = q;
      // an exception of a callback is reported, never left as an unhandled rejection
      const report = (e) => (globalThis.reportError ?? console.error)(e);
      try { onstart?.(q); } catch (e) { report(e); }
      return Promise.resolve()
        .then(() => fetch(q, own?.signal))
        .then((result) => ({ ok: true, result }), (error) => ({ ok: false, error }))
        .then(({ ok, result, error }) => {
          if (mine !== seq) return;
          ctl = null;
          try {
            if (ok) { onresult?.(result, q); return; }
            last = null;
            if (error?.name !== "AbortError") onerror?.(error, q);
          } catch (e) { report(e); }
        });
    },
    /** Stop: no request waits or runs any more, a late answer is dropped. */
    cancel() {
      if (pending != null) { timer.clear(pending); pending = null; }
      seq++;
      ctl?.abort(); ctl = null; last = null;
    },
    /** Whether a request waits for its delay or runs. */
    get busy() { return pending != null || ctl != null; },
  };
  return c;
}

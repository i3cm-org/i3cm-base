// The search slot of lists, trees and pickers, and the suggestions of the header search: what does
// not need a DOM (pure, testable with node --test).
//   queryable(text, min)              whether a text is long enough to ask the server
//   searchAsYouType({ fetch, … })     debounce, cancel and drop late answers while the person types
//   hitCount({ n, more, q, shown }, T) the line above the hits: "{n} hits", "More than {n} hits", none
//   escapeAction(text)                what Escape does: "clear" a text, else "leave"
//   slotParams(text, opts)            the query parameters `q` and `prefix` of a list's route
//   withSlot(path, text, opts)        a list's path with them
//   probeVerdict(outcome)             what the answer to the probe says: the lists filter or not
//   serverFeatures(api)               the features of GET /v1/version (asked once per `api`)
//   listSearch(api)                   whether the server's lists take `q` (asked once per `api`)
//   aborted(error)                    whether an error is only the abort of a stale request
//   matchesLoaded(item, text)         whether an entry already loaded shows every word of a text
//   loadedFilter(text)                that as a predicate for a list's `filter` (null: show all)
//   loadedCount({ n, loaded }, T)     the line of a slot that filters loaded entries only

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
 * when the server said there is a further page (`more`), "No hits for “{q}”" for none ("No hits
 * so far; …" when none came but a further page does). With
 * `shown` fewer than `n` (a short list of suggestions): "{shown} of {n} hits", "{shown} of more
 * than {n} hits".
 */
export function hitCount({ n = 0, more = false, q = "", shown = null } = {}, T = (s) => s) {
  // none on the pages read so far, but the list goes on (it may read only part of it per page)
  if (!n && more) return T("No hits so far; “Load more” reads on");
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

/**
 * The query parameters of the search slot for a list's route (`GET /v1/types/{type}/objects`,
 * `/v1/rooms/{id}/objects`, `/v1/objects/{id}/ends/{end}`, `/v1/aspects/{aspect}/tab` and
 * `/children`): `{ q, prefix: "true" }` for a text long enough (`min`, trimmed), else `{}` (the
 * plain list). `prefix: false` leaves `prefix` out (whole words only, a search sent with Enter).
 */
export function slotParams(text, { prefix = true, min = SLOT_MIN } = {}) {
  const q = String(text ?? "").trim();
  if (!queryable(q, min)) return {};
  return prefix ? { q, prefix: "true" } : { q };
}

/** `path` with the parameters of `slotParams(text, opts)` added (after the query it already has). */
export function withSlot(path, text, opts) {
  const p = new URLSearchParams(slotParams(text, opts)).toString();
  if (!p) return path;
  return path + (path.includes("?") ? (/[?&]$/.test(path) ? "" : "&") : "?") + p;
}

/**
 * The probe: a list route with a `prefix` that is neither `true` nor `false`. A server whose lists
 * take the search slot refuses it as a bad query string (400, before it reads anything); one that
 * does not know the slot ignores the parameter and answers the list (or that the type is unknown).
 */
export const PROBE_PATH = "/v1/types/i3cm.probe/objects?limit=1&prefix=probe";

/**
 * What the answer to the probe says. `outcome` is `{ ok: true }` for an answer that is not an
 * error, else the error (`status`, `error_id`). True: a 400 of the query string (`request.*`,
 * `query.*`: the server refused `prefix` before it read anything). False: the list, or any other
 * refusal. The status alone never decides: a server that ignores `prefix` answers 400 too, for the
 * type it does not know (`type.unknown`), and a 400 without an error id comes from something in
 * between (a proxy), not from the server. Null: unknown (no answer, signed out, a server error):
 * ask again later.
 */
export function probeVerdict(outcome) {
  if (outcome?.ok) return false;
  const status = outcome?.status, id = outcome?.error_id;
  if (typeof status !== "number" || status === 401 || status === 408 || status === 429 || status >= 500) return null;
  return status === 400 && /^(query|request)\./.test(String(id ?? ""));
}

const versions = new WeakMap();
/**
 * The features the server names in `GET /v1/version` (`features`), read once per `api` and shared
 * by everything that asks (the search slot, the seats of rooms). An answer without them is []; a
 * failed read is [] this time and asked again next time.
 */
export function serverFeatures(api) {
  if (typeof api !== "function") return Promise.resolve([]);
  let p = versions.get(api);
  if (!p) {
    p = Promise.resolve()
      .then(() => api("/v1/version", { retry: false }))
      .then((r) => r.json())
      .then((v) => (Array.isArray(v?.features) ? v.features.filter((f) => typeof f === "string") : []),
        () => { versions.delete(api); return []; });
    versions.set(api, p);
  }
  return p;
}

const support = new WeakMap();
/**
 * Whether the server's lists take the search slot (`q`, `prefix`): resolves to true or false. True
 * when `GET /v1/version` names the feature `list-search`; otherwise it sends the probe, once per
 * `api` (the frame's `api(path, init)`) and keeps the answer; an unknown
 * one (no answer, a server error) is false this time and asked again next time. An older server
 * ignores `q`, so a list "searched" there would show everything: without support the slot filters
 * only the entries already loaded (`loadedFilter`) and asks the server nothing.
 */
export function listSearch(api) {
  if (typeof api !== "function") return Promise.resolve(false);
  let p = support.get(api);
  if (!p) {
    const probe = () => Promise.resolve()
      .then(() => api(PROBE_PATH, { retry: false }))
      .then(() => ({ ok: true }), (e) => e ?? {})
      .then((o) => {
        const v = probeVerdict(o);
        if (v == null) support.delete(api);
        return v === true;
      });
    // a kernel that names the feature is asked nothing more; one that does not (older, or no
    // answer) is probed, since kernels took the slot before they named it
    p = serverFeatures(api)
      .then((features) => features.includes("list-search"))
      .then((named) => named || probe());
    support.set(api, p);
  }
  return p;
}

/** Whether `e` is only the abort of a request a newer one replaced (also wrapped as a network error). */
export function aborted(e) {
  return e?.name === "AbortError" || e?.cause?.name === "AbortError";
}

// ---- a server without the slot: filter what is loaded -----------------------------------------
// An older server ignores `q`, so its lists are not asked with it at all: the slot filters the
// entries the browser has loaded already, with the same minimum length as on the server, and says
// that it does ("only loaded entries").

/** A text folded for comparison: lower case, without accents ("Café" and "cafe" are the same). */
export function fold(text) {
  return String(text ?? "").normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

/** A cell of a grid row as it is shown (an amount with its currency, a text's content). */
function cellText(v) {
  if (v == null) return "";
  if (Array.isArray(v)) return v.map(cellText).join(", ");
  if (typeof v === "object") return v.amount != null && v.currency ? `${v.amount} ${v.currency}` : v.content ?? JSON.stringify(v);
  return String(v);
}

/** The texts of an entry the filter looks at: only what a list or grid shows of it. A grid row
 *  with cells shows only its cells; any other entry its display name, badge and secondary line. */
function shownTexts(item) {
  if (item == null || typeof item !== "object") return [cellText(item)];
  if (Array.isArray(item.cells) && item.cells.length) return item.cells.map(cellText);
  return ["displayName", "badge", "secondary"].map((k) => item[k]).filter((v) => typeof v === "string" || typeof v === "number").map(String);
}

/**
 * Whether an entry already loaded matches `text`: every word of it (split at white space) occurs
 * as a substring of what is shown of the entry, ignoring case and accents. What is shown: the
 * `cells` of a grid row that has any, else `displayName`, `badge` and `secondary` (as a list shows
 * them). A text shorter than `min` (trimmed) matches everything, as the plain list.
 */
export function matchesLoaded(item, text, { min = SLOT_MIN } = {}) {
  const q = String(text ?? "").trim();
  if (!queryable(q, min)) return true;
  const hay = fold(shownTexts(item).join("\n"));
  return fold(q).split(/\s+/).filter(Boolean).every((w) => hay.includes(w));
}

/** The predicate of `matchesLoaded` for `text`, or null when the text is too short (show all). */
export function loadedFilter(text, { min = SLOT_MIN } = {}) {
  return queryable(text, min) ? (item) => matchesLoaded(item, text, { min }) : null;
}

/** The line of a slot that filters loaded entries only: "{n} of {loaded} loaded entries". */
export function loadedCount({ n = 0, loaded = 0 } = {}, T = (s) => s) {
  return fill(T("{n} of {loaded} loaded entries"), { n, loaded });
}

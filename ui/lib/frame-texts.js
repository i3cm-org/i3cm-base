// The frame's texts for its building blocks (<base-diagram>, <base-issue-list>, <base-search-slot>, …).
// The frame registers its translation once at start; a building block without a `t` of its own
// uses it, so it speaks the person's language also where module code places it. Outside the
// frame (tests, the operator page, another host) nothing is registered and the English key stays.
// No import of frame.js: the components import this file, the frame imports them.

let registered = null;

/** Register the frame's translation (English key -> text in the person's language); null removes it. */
export function setFrameTexts(fn) { registered = typeof fn === "function" ? fn : null; }

/** A text of the frame in the person's language; the English key when no frame registered one. */
export function frameTexts(en) { return registered ? registered(en) : en; }

/** Fill `{name}` placeholders of a text; unknown ones stay. */
export function fill(text, args = {}) {
  return String(text).replace(/\{(\w+)\}/g, (m, k) => (args[k] != null ? String(args[k]) : m));
}

/** A count in words: the key `one` for 1, else the key `many` with `{n}` (e.g. "1 error", "{n} errors"). */
export function plural(n, one, many, T = frameTexts) { return n === 1 ? T(one) : fill(T(many), { n }); }

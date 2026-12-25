// Full-text search in the frame: the request of GET /v1/search and what a hit shows (pure, no DOM).
//   searchPath({ q, after, limit, all, prefix, views })  the path of one page of hits
//   searchHref(query, all), searchFromHash(hash)  the frame's address of the hits (`#s=<words>[&all=1]`)
//   showSearchIn(parts, query, opts) shows the hits in the frame's page (testable without the frame)
//   hitView(hit)                     title, type, icon, description, fields, views, snippet of a hit
//   snippetParts(snippet)            the snippet as [{ text, mark }] (matches between `**`)
//   searchMessage(e)                 [text, hint] of an error answer, for people
//   searchNotes(body)                [textKey, args] of what the answer warns about
//   focusesSearch(ev, active)        whether a key press `/` should move the focus to the field
import { objectHref } from "./i3cm-ui.js";

/** Hits per page (the endpoint allows 1 to 100). */
export const SEARCH_PAGE = 20;

/** The path of one page of hits; `after` is the marker of `I3cm-Next` from the previous page.
 *  `all` (asked for by the person, never by default) also searches types without a default view;
 *  `prefix` lets the last word match as the start of a word (suggestions while typing); `views`
 *  `declared` skips the view providers of the default views (faster, for suggestions). */
export function searchPath({ q, after = null, limit = SEARCH_PAGE, all = false, prefix = false, views = null }) {
  const p = new URLSearchParams({ q: String(q ?? "").trim(), limit: String(limit) });
  if (all) p.set("all", "true");
  if (prefix) p.set("prefix", "true");
  if (views === "declared") p.set("views", "declared");
  if (after) p.set("after", after);
  return `/v1/search?${p}`;
}

/** The frame's address of the hits of `query`: `#s=<words>`, with `&all=1` for all types. */
export function searchHref(query, all = false) {
  return `#${new URLSearchParams(all ? { s: query, all: "1" } : { s: query })}`;
}
/** The search an address names ({ query, all }), or null. */
export function searchFromHash(hash) {
  const h = new URLSearchParams(String(hash ?? "").replace(/^#/, ""));
  const s = h.get("s");
  return s && s.trim() ? { query: s, all: h.get("all") === "1" } : null;
}
/**
 * Show the hits of `query` in the frame: `results` (one <base-search-results>, kept, so that its
 * live region stays) in `page` instead of `main`, the field filled, the address set (`keep`: an
 * address that came from the location, replaced; else a new history entry, so Back returns).
 * parts: { page, main, field, results, loc, hist }.
 */
export function showSearchIn({ page, main, field, results, loc, hist }, query, { keep = false, all = false } = {}) {
  const h = searchHref(query, all);
  if (loc.hash !== h) (keep ? hist.replaceState(null, "", h) : hist.pushState(null, "", h));
  field.value = query;
  if (results.parentNode !== page) page.replaceChildren(results);
  main.hidden = true;
  page.hidden = false;
  results.all = all;
  results.query = query;
}

/** The marker of the next page in an answer's headers (Headers or a Map), or null at the end. */
export function nextMarker(headers) {
  const v = headers?.get?.("i3cm-next");
  return v ? String(v) : null;
}

const ICON_PATH = /^\/v1\/ui\/modules\/[A-Za-z0-9._~\/%-]+$/;
/**
 * An icon of a module: under /v1/ui/modules/, without an empty segment, a dot segment (`.` or `..`,
 * also as `%2e`) or an encoded slash or backslash (a proxy may decode them and resolve the dots).
 */
const iconPath = (p) => ICON_PATH.test(p) && !/%(?:2f|5c)/i.test(p)
  && p.slice("/v1/ui/modules/".length).split("/").every((seg) => seg !== "" && !/^(?:\.|%2e){1,2}$/i.test(seg));
const VIEW_HREF = /^#a=[^&\s]+&n=[^\s]*$/;

/**
 * What a hit shows, from its default view: the first entry of `defaultViews` (the server orders
 * them by icon weight) gives title, type, icon, description, fields and views; without one the
 * hit's own display name and types stand in. `href` is the frame's stable address of the object.
 * The room comes from the hit where the endpoint names one (`roomName`, else none).
 */
export function hitView(hit) {
  const entry = Array.isArray(hit?.defaultViews) ? hit.defaultViews.find((e) => e && typeof e === "object") : null;
  const types = Array.isArray(hit?.types) ? hit.types.filter((t) => typeof t === "string") : [];
  let href = null;
  try { href = objectHref(hit?.id); } catch {}
  return {
    id: hit?.id ?? null,
    href,
    title: entry?.displayName || hit?.displayName || (hit?.id ? String(hit.id).slice(0, 8) : ""),
    type: entry?.type || types[0] || "",
    icon: typeof entry?.icon === "string" && iconPath(entry.icon) ? entry.icon : null,
    description: typeof entry?.description === "string" ? entry.description : "",
    fields: Array.isArray(entry?.fields) ? entry.fields.filter((f) => f && f.label != null && f.value != null).map((f) => ({ label: String(f.label), value: String(f.value) })) : [],
    views: Array.isArray(entry?.views) ? entry.views.filter((v) => typeof v?.href === "string" && VIEW_HREF.test(v.href)).map((v) => ({ label: String(v.label ?? v.aspect ?? ""), href: v.href })) : [],
    room: typeof hit?.roomName === "string" && hit.roomName ? hit.roomName : null,
    snippet: typeof hit?.snippet === "string" ? hit.snippet : "",
  };
}

/** The snippet as parts: the matches the server put between `**` are marked, the rest is text. */
export function snippetParts(snippet) {
  return String(snippet ?? "").split("**").map((text, i) => ({ text, mark: i % 2 === 1 })).filter((p) => p.text);
}

/**
 * The text of an error answer for the result list, with the frame's texts `T`: not signed in (401)
 * and not allowed (403) in plain words, a query the endpoint refuses (400) with its description and
 * hint, anything else with its message.
 */
export function searchMessage(e, T = (s) => s) {
  if (e?.status === 401) return [T("Sign in again to search."), null];
  // the API answers "not allowed" as 404 rights.denied (it does not tell whether something exists)
  if (e?.error_id === "rights.denied" || e?.status === 403) return [T("You may not search here."), null];
  if (e?.error_id === "search.unavailable" || e?.status === 503) return [T("The search is not available right now. Try again later."), null];
  // the limits of a query (the same for the search and the search slot of lists)
  if (e?.error_id === "search.too_many_terms") return [T("Too many words: a search takes at most 32."), null];
  if (e?.error_id === "search.query_too_long") return [T("The search text is too long: at most 1 KiB."), null];
  // the server's own words (in the language asked for where it has them), never the status suffix
  return [e?.description || T("The search failed."), e?.hint ?? null];
}

/** Texts of the warnings the search answer can carry (the frame's texts are keyed by English). */
const WARNINGS = {
  "search.no_default_view": "The types searched have no default view, so their objects are not found.",
  "config.fallback": "A language setting of the search is not available; another stands in, so some word forms may not be found.",
  "config.unknown": "A language setting of the search is not known to the database and was left out.",
};
/**
 * What the answer warns about, as [text key, args] for a short note above the hits: an index still
 * being built (`complete: false`), a rebuild running (`rebuilding`), and each entry of `warnings`
 * (known ids in words, others by their id), each once.
 */
export function searchNotes(body) {
  const out = [];
  if (body?.complete === false) out.push(["The search index is still being built ({p} %); results may be missing.", { p: body.progress ?? 0 }]);
  if (body?.rebuilding === true) out.push(["The search index is being rebuilt; some objects may be missing or out of date.", {}]);
  const seen = new Set();
  for (const w of Array.isArray(body?.warnings) ? body.warnings : []) {
    const id = typeof w === "string" ? w : w?.id;
    if (typeof id !== "string" || seen.has(id)) continue;
    seen.add(id);
    // an id the frame does not know yet: the server's description, else the id
    const own = typeof w?.description === "string" && w.description ? [w.description, w.hint].filter(Boolean).join(" ") : null;
    out.push(WARNINGS[id] ? [WARNINGS[id], {}] : own ? [own, {}] : ["Note from the search: {id}", { id }]);
  }
  return out;
}

/** `/` focuses the search field unless a field, an editor or a control that takes text has the focus
 *  (also inside a component's shadow root). */
export function focusesSearch(ev, active) {
  if (ev?.key !== "/" || ev.ctrlKey || ev.metaKey || ev.altKey) return false;
  for (let a = active, i = 0; a && i < 10; a = a.shadowRoot?.activeElement, i++) {
    const tag = String(a.localName ?? a.tagName ?? "").toLowerCase();
    if (["input", "textarea", "select"].includes(tag)) return false;
    if (/^fluent-(text|textarea|combobox|dropdown|select|number|search|spin)/.test(tag)) return false;
    if (a.isContentEditable || a.getAttribute?.("role") === "textbox" || a.getAttribute?.("role") === "combobox") return false;
  }
  return true;
}

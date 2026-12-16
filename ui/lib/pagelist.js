// The list of pages during a session: its own loader for GET /v1/ui/pages, not the generic api(),
// so that the frame sets If-None-Match itself and a 304 reaches it (cache "no-store": the browser
// neither answers from its cache nor adds validators of its own).
import { ApiError } from "./api-error.js";
import { NetworkError, ShapeError } from "./failure.js";
import { readPages } from "./pages.js";

/** A list loaded or confirmed less than this long ago is fresh (only for the "not available" check). */
export const FRESH_MS = 10000;

/**
 * A loader of the list of pages.
 *   fetch     the browser's fetch (or a fake)
 *   url       the address of GET /v1/ui/pages
 *   headers   () => headers of every call (authorisation, language)
 *   now       () => milliseconds (a clock for tests)
 * check({ after }): one request at a time. Without `after` a call while one runs joins it (enough
 * before "not available"). With `after` (a trigger after a change: activation, assignment) the
 * running request may have been answered before the change, so one more request follows it; further
 * such calls meanwhile join that one. Answers
 *   { changed: true, pages }   200: the new list (readPages; `pages.dropped` names what was left out)
 *   { changed: false, pages }  304: unchanged
 *   { discarded: true }        the session was reset while the request ran (also instead of its failure)
 * and throws for anything else: ApiError (401 too, with `auth.not_signed_in`), NetworkError,
 * ShapeError for a body that is not a list. A failure keeps the list and the ETag as they were.
 * fresh(): loaded or confirmed less than FRESH_MS ago. reset(): forget list, ETag and age (sign-out).
 */
export function pageListLoader({ fetch, url, headers = () => ({}), now = () => Date.now() }) {
  let etag = null, pages = null, confirmed = null, running = null, queued = null, session = 0;
  const request = async (mine) => {
    const gone = () => mine !== session;
    let r;
    try {
      r = await fetch(url, { cache: "no-store", credentials: "same-origin", headers: { ...headers(), ...(etag && pages ? { "If-None-Match": etag } : {}) } });
    } catch (e) { if (gone()) return { discarded: true }; throw new NetworkError(e); }
    if (gone()) return { discarded: true };
    if (r.status === 304 && pages) { confirmed = now(); return { changed: false, pages }; }
    if (r.status === 401) throw new ApiError(401, { error_id: "auth.not_signed_in", description: "not signed in" });
    if (!r.ok) { const e = await ApiError.from(r); if (gone()) return { discarded: true }; throw e; }
    let body;
    try { body = await r.json(); } catch { if (gone()) return { discarded: true }; throw new ShapeError("the answer is not a list of pages"); }
    if (gone()) return { discarded: true };
    const list = readPages(body);
    pages = list; etag = r.headers?.get?.("ETag") ?? null; confirmed = now();
    return { changed: true, pages };
  };
  const start = () => {
    const p = request(session).finally(() => { if (running === p) running = null; });
    running = p;
    return p;
  };
  return {
    check({ after = false } = {}) {
      if (!running) return start();
      if (!after) return running;
      if (!queued) {
        const mine = session;
        const q = running.catch(() => {}).then(() => { if (queued === q) queued = null; return mine === session ? (running ?? start()) : { discarded: true }; });
        queued = q;
      }
      return queued;
    },
    fresh() { return confirmed != null && now() - confirmed < FRESH_MS; },
    reset() { etag = null; pages = null; confirmed = null; running = null; queued = null; session++; },
    get pages() { return pages; },
    get etag() { return etag; },
  };
}

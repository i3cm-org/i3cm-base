// The frame's api(): the authenticated fetch for paths of the API, without DOM, so that the frame's
// requests can be tested with a fake fetch. It resolves with the Response and rejects with
// ApiError (an error answer) or NetworkError (no answer).
import { ApiError } from "./api-error.js";
import { apiPath } from "./api-path.js";
import { NetworkError } from "./failure.js";

/** How long a call may wait in total for a tenant brought to the installed module versions. */
export const RETRY_BUDGET_MS = 60000;

/**
 * An api(path, opts) over `fetch`:
 *   base          prefix of every path (the configured API base)
 *   headers       () => headers of every call (authorisation, language); `opts.headers` add to them
 *   now, sleep    clock and wait (for tests)
 *   waiting(d)    +1 when a call starts waiting for a repetition, -1 when it stops (for a notice)
 *   unauthorized  called on a 401, before the ApiError is thrown (the session ends)
 *   session       () => the current session (a counter); a 401 to a call begun in an earlier session
 *                 does not call `unauthorized` (it would end the new one), it only throws; the
 *                 ApiError of a 401 that ended the session carries `ended: true`; nor is it
 *                 repeated after a 503 once the session changed (its 503 is thrown with `stale: true`)
 * A 503 with `Retry-After` is repeated after that time (at most 30 seconds each, a minute in all);
 * a body that is a stream is not sent twice. `opts.retry: false` sends the request exactly once.
 */
export function apiCaller({ fetch, base = "", headers = () => ({}), now = () => Date.now(),
  sleep = (ms) => new Promise((ok) => setTimeout(ok, ms)), waiting = () => {}, unauthorized = () => {}, session = () => 0 }) {
  return async function api(path, opts = {}) {
    const { retry = true, ...init } = opts;
    // only paths of the API: nothing goes to another host
    const url = base + apiPath(path);
    const request = () => ({ credentials: "same-origin", ...init, headers: { ...headers(), ...(init.headers || {}) } });
    const started = now(), begun = session();
    // a request without an answer is told apart from an error answer
    const send = async () => { try { return await fetch(url, request()); } catch (e) { throw new NetworkError(e); } };
    let r = await send();
    while (retry && r.status === 503 && !(typeof ReadableStream !== "undefined" && init.body instanceof ReadableStream)) {
      const raw = parseInt(r.headers?.get?.("Retry-After") || "", 10);
      if (!(raw > 0)) break;
      const secs = Math.min(30, raw);
      if (now() - started + secs * 1000 > RETRY_BUDGET_MS) break;
      waiting(+1);
      try {
        await sleep(secs * 1000);
        // a request of an earlier session is not sent again (the cookie and the token are the new
        // session's now): the 503 it got is thrown, marked `stale`
        if (session() !== begun) { const e = await ApiError.from(r); e.stale = true; throw e; }
        r = await send();
      } finally { waiting(-1); }
    }
    if (r.status === 401) {
      const e = new ApiError(401, { error_id: "auth.not_signed_in", description: "not signed in" });
      // `ended`: this 401 ended the session (its caller still reports it, e.g. a sign-in that failed)
      if (session() === begun) { unauthorized(); e.ended = true; }
      throw e;
    }
    // errors carry status, error_id, description, hint and params (module code: instanceof ApiError)
    if (!r.ok) throw await ApiError.from(r);
    return r;
  };
}

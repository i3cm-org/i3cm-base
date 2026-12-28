// Uploading files into a folder (`base:Folder`), without DOM: one upload token per batch, the bytes
// of each file to the token's `url` (one request up to `maxPartSize`, else a session in parts),
// the pickup ticket filed with `POST /v1/folders/{id}/upload`. One file after the other; a refusal
// of one file does not stop the others. ui/components/folder.js shows the rows of a batch.
// The kernel has no route for filing a ticket in a folder yet and answers `_may.upload: false` for
// every folder, so the block offers no upload; the route and its answer (`object`, `readable`) are
// the frame's expectation.
import { fill, plural } from "./frame-texts.js";
import { ApiError } from "./api-error.js";
import { NetworkError } from "./failure.js";
import { apiPath } from "./api-path.js";

/** States of a file in a batch. */
export const WAITING = "waiting", UPLOADING = "uploading", FILED = "filed", REFUSED = "refused", CANCELLED = "cancelled";

/** A size in bytes as people read it ("64 MiB", "900 KiB", "12 bytes"). */
export function formatSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n < 0) return "";
  const units = ["bytes", "KiB", "MiB", "GiB", "TiB"];
  let v = n, u = 0;
  while (v >= 1024 && u < units.length - 1) { v /= 1024; u++; }
  return u === 0 ? `${n} bytes` : `${Number.isInteger(v) ? v : v.toFixed(1)} ${units[u]}`;
}

/**
 * The sender of the bytes: a fetch to the token's `url`, resolving with the answer and rejecting
 * with an ApiError (an error answer) or a NetworkError (none). A path is checked as every path of
 * the API (apiPath) and put after `base`, the frame's API prefix; an absolute URL is taken only at
 * the origin of the API (`base` when it is absolute, else the page's), since the upload token and
 * the bytes go with it; any other address is refused ("The upload address is not one of the API.",
 * through `T`). `lang` goes along as `Accept-Language` (the server's texts of a refusal).
 * Not the frame's api: a 401 of the upload route (an expired upload token) must not end the
 * person's session.
 */
export function uploadSender({ fetch = globalThis.fetch, base = "", lang = null, origin = globalThis.location?.origin ?? null, T = (s) => s } = {}) {
  const elsewhere = () => new TypeError(T("The upload address is not one of the API."));
  const absolute = (u) => /^https?:\/\//i.test(u);
  const home = absolute(base) ? new URL(base).origin : origin;
  return async (url, init = {}) => {
    const { retry, ...rest } = init;
    let u;
    if (absolute(url)) {
      if (!home || new URL(url).origin !== home) throw elsewhere();
      u = url;
    } else {
      try { u = base + apiPath(url); } catch { throw elsewhere(); }
    }
    let r;
    const headers = { "X-I3cm-Request": "1", ...(lang ? { "Accept-Language": lang } : {}), ...(rest.headers ?? {}) };
    try { r = await fetch(u, { credentials: "same-origin", ...rest, headers }); }
    catch (e) { throw e?.name === "AbortError" ? e : new NetworkError(e); }
    if (!r.ok) throw await ApiError.from(r);
    return r;
  };
}

/** The media type sent for a file: what the browser says, else `application/octet-stream`. */
export const mediaTypeOf = (file) => (typeof file?.type === "string" && file.type ? file.type : "application/octet-stream");

/** How a file goes: `single` (one request) up to `maxPartSize`, else in `parts` parts of that size. */
export function uploadPlan(size, maxPartSize) {
  const part = Number(maxPartSize) > 0 ? Number(maxPartSize) : Infinity;
  if (!(size > part)) return { single: true, parts: 1, partSize: size };
  return { single: false, parts: Math.ceil(size / part), partSize: part };
}

/**
 * What the batch does with a refusal, by its error id:
 *   renew  a new token, then this file goes on where it stopped (`upload.token_expired`; a session
 *          goes on at the part that failed)
 *   wait   wait until another upload of the person ended, then this file again (`upload.too_many`)
 *   halt   stop the batch with the server's text; "Try again" goes on (`upload.staging_full`)
 *   fail   this file is refused with the server's text and hint; the others go on (all others)
 */
export function uploadReaction(e) {
  switch (e?.error_id) {
    case "upload.token_expired": return "renew";
    case "upload.too_many": return "wait";
    case "upload.staging_full": return "halt";
    default: return "fail";
  }
}

/** The announcement at the end of a batch: "{n} uploaded, {m} refused" (each part with its singular, parts left out at 0). */
export function batchSummary(rows, T = (s) => s) {
  const n = rows.filter((r) => r.status === FILED).length, m = rows.filter((r) => r.status === REFUSED).length;
  const parts = [];
  if (n > 0 || m === 0) parts.push(plural(n, "1 uploaded", "{n} uploaded", T));
  if (m > 0) parts.push(plural(m, "1 refused", "{n} refused", T));
  return parts.join(T(", "));
}

/**
 * The status text of a row: waiting, uploading {p} % (a file sent in one request has no progress
 * to tell: "uploading…"), filed, refused (cancelled rows say nothing).
 */
export function statusText(row, T = (s) => s) {
  switch (row.status) {
    case WAITING: return T("waiting");
    case UPLOADING: return row.single ? T("uploading…") : fill(T("uploading {p} %"), { p: Math.round(row.percent ?? 0) });
    case FILED: return row.unreadable ? T("Uploaded; filed in a place you cannot read") : T("filed");
    case REFUSED: return T("refused");
    default: return "";
  }
}

/** At most this many new tokens for one file (a new expiry after progress may renew again). */
export const MAX_RENEWALS = 5;

/**
 * A batch of files for the folder `folder` (an id):
 *   api        the frame's api(path, init): the token, filing, releasing a ticket
 *   send       the sender of the bytes (uploadSender), with the same signature
 *   files      File-like objects ({name, size, type, slice})
 *   onchange   called with the rows after each change
 *   describe   (error) => text of a refusal (the server's text and hint)
 *   sleep      wait (ms), for `upload.too_many`; tests pass their own
 * `rows`: `{name, size, status, percent, single, message, unreadable, object}` per file. `run()`
 * uploads them one after the other and resolves when the batch ended or halted (`halted`: the
 * server's staging is full; `resume()` goes on). `cancel(i)` cancels a waiting or running file (a
 * running session is ended, a ticket not filed yet is released) and resolves to whether it did: a
 * file whose ticket is being filed cannot be cancelled any more. `cancelAll()` cancels every
 * such file; `filing(i)` tells a file being filed. `busy` while files are waiting or running (not while halted: nothing is sent then).
 * A session that ends otherwise than complete (a refusal, waiting, a halt) is ended at the server.
 */
export function uploadBatch({ api, send: put = uploadSender(), folder, files, onchange = () => {}, describe = (e) => e?.message ?? String(e), sleep = (ms) => new Promise((r) => setTimeout(r, ms)), tooLarge = (max) => `Larger than the ${max} allowed here.`, waitMs = 2000, maxWaits = 30 }) {
  const rows = [...files].map((f) => ({ name: String(f?.name ?? ""), size: Number(f?.size) || 0, status: WAITING, percent: 0, single: false, message: null, unreadable: false, object: null }));
  const ctl = rows.map(() => null);
  let token = null, halted = null, running = false;
  const changed = () => onchange(rows);
  const auth = () => ({ Authorization: `Upload ${token.token}` });

  const newToken = async () => {
    const r = await api("/v1/upload-tokens", { method: "POST" });
    token = await r.json();
    if (!token || typeof token.token !== "string" || typeof token.url !== "string") throw new Error("the upload token answer has no token or url");
  };

  /**
   * The bytes of file i to the token's url: resolves to the pickup ticket. A session already open
   * (`c.session`, after a new token) goes on at its next part.
   */
  const send = async (i, c) => {
    const file = files[i], row = rows[i], signal = c.abort.signal, media = mediaTypeOf(file);
    if (!c.session) {
      const plan = uploadPlan(row.size, token.maxPartSize);
      if (row.single !== plan.single) { row.single = plan.single; changed(); }
      if (plan.single) {
        const r = await put(`${token.url}?${new URLSearchParams({ single: "1", mediaType: media })}`, { method: "POST", signal, retry: false,
          headers: { ...auth(), "X-Filename": encodeURIComponent(row.name) }, body: file });
        const b = await r.json();
        row.percent = 100; changed();
        return b?.ticket;
      }
      const base = token.url;
      const s = await (await put(`${base}/sessions`, { method: "POST", signal, retry: false, headers: auth() })).json();
      if (typeof s?.id !== "string" || !s.id) throw new Error("the upload session answer has no id");
      c.session = { base, id: s.id, plan, next: 1 };
    }
    const sess = c.session, plan = sess.plan;
    for (; sess.next <= plan.parts; sess.next++) {
      const n = sess.next, from = (n - 1) * plan.partSize;
      await put(`${sess.base}/sessions/${encodeURIComponent(sess.id)}/parts/${n}`, { method: "PUT", signal, retry: false, headers: auth(), body: file.slice(from, Math.min(row.size, from + plan.partSize)) });
      c.progressed = true;
      row.percent = (n / plan.parts) * 100; changed();
    }
    const done = await (await put(`${sess.base}/sessions/${encodeURIComponent(sess.id)}/complete`, { method: "POST", signal, retry: false,
      headers: { ...auth(), "Content-Type": "application/json" }, body: JSON.stringify({ parts: plan.parts, mediaType: media, filename: row.name }) })).json();
    c.session = null;
    return done?.ticket;
  };

  const release = (ticket) => api("/v1/tickets/release", { method: "POST", retry: false, headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ticket }) }).catch(() => {});
  const endSession = (sess) => (sess && token ? put(`${sess.base}/sessions/${encodeURIComponent(sess.id)}`, { method: "DELETE", retry: false, headers: auth() }).catch(() => {}) : Promise.resolve());

  /** One file: send, then file the ticket. Resolves when the row is final (or the batch halted). */
  const one = async (i) => {
    const row = rows[i];
    if (token?.maxSize > 0 && row.size > token.maxSize) { row.status = REFUSED; row.message = tooLarge(formatSize(token.maxSize)); changed(); return; }
    let waits = 0, renewals = 0;
    // one controller for the whole file: cancel aborts whatever request of it runs
    const c = ctl[i] = { abort: new AbortController(), session: null, ticket: null, filing: false, progressed: false };
    try {
      for (;;) {
        if (row.status === CANCELLED) return;
        // a session that goes on keeps its progress
        if (!c.session) row.percent = 0;
        row.status = UPLOADING; changed();
        try {
          const ticket = c.ticket = await send(i, c);
          if (typeof ticket !== "string" || !ticket) throw new Error("the upload answer has no ticket");
          if (row.status === CANCELLED) { await release(ticket); return; }
          // from here the ticket is being filed: too late to cancel
          c.filing = true;
          let filed;
          try {
            filed = await (await api(`/v1/folders/${encodeURIComponent(folder)}/upload`, { method: "POST", retry: false,
              headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ticket, filename: row.name }) })).json();
          } catch (e) {
            // a refused filing leaves the ticket valid: give it back
            await release(ticket);
            throw e;
          }
          row.status = FILED; row.percent = 100; row.object = filed?.object ?? null; row.unreadable = filed?.readable === false;
          changed();
          return;
        } catch (e) {
          if (row.status === CANCELLED) return;
          if (e?.name === "AbortError" || e?.cause?.name === "AbortError") { row.status = CANCELLED; changed(); return; }
          c.filing = false; c.ticket = null;
          const how = e instanceof ApiError ? uploadReaction(e) : "fail";
          // an expired token: a new one, and the file goes on (a session at the part that failed);
          // again only after progress, so that a token that expires at once does not loop
          if (how === "renew" && renewals < MAX_RENEWALS && (renewals === 0 || c.progressed)) {
            renewals++; c.progressed = false;
            try { await newToken(); continue; } catch (e2) { e = e2; }
          }
          // every other end of this attempt ends a session still open
          if (c.session) { const sess = c.session; c.session = null; await endSession(sess); }
          if (how === "wait" && waits < maxWaits) { waits++; row.status = WAITING; changed(); await sleep(waitMs); continue; }
          if (how === "halt") { row.status = WAITING; row.percent = 0; halted = { index: i, message: describe(e) }; changed(); return; }
          row.status = REFUSED; row.message = describe(e); changed();
          return;
        }
      }
    } finally { if (ctl[i] === c) ctl[i] = null; }
  };

  const loop = async () => {
    running = true; halted = null; changed();
    try {
      if (!token) {
        try { await newToken(); }
        catch (e) {
          for (const r of rows) if (r.status === WAITING) { r.status = REFUSED; r.message = describe(e); }
          changed(); return;
        }
      }
      for (let i = 0; i < rows.length; i++) {
        if (rows[i].status !== WAITING) continue;
        await one(i);
        if (halted) return;
      }
    } finally { running = false; changed(); }
  };

  const cancel = (i) => {
    const row = rows[i];
    if (!row || (row.status !== WAITING && row.status !== UPLOADING)) return false;
    const c = ctl[i];
    if (c?.filing) return false;
    row.status = CANCELLED;
    if (c) {
      c.abort.abort();
      if (c.session) { const sess = c.session; c.session = null; endSession(sess); }
      else if (c.ticket) release(c.ticket);
    }
    // a halted batch without files left to send is over
    if (halted && !rows.some((r) => r.status === WAITING)) halted = null;
    changed();
    return true;
  };

  return {
    rows,
    get halted() { return halted; },
    get busy() { return running || (!halted && rows.some((r) => r.status === WAITING || r.status === UPLOADING)); },
    /** Nothing waits, runs or is halted: the batch is over. */
    get over() { return !running && !halted && !rows.some((r) => r.status === WAITING || r.status === UPLOADING); },
    run: loop,
    resume: () => (running ? Promise.resolve() : loop()),
    cancel,
    /** Whether file `i` is being filed (its bytes are sent; it can no longer be cancelled). */
    filing: (i) => !!ctl[i]?.filing,
    cancelAll() { let n = 0; for (let i = 0; i < rows.length; i++) if (cancel(i)) n++; return n; },
  };
}

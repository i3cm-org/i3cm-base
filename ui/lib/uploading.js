// Uploading files into a folder (`base:Folder`), without DOM: one upload token per batch, the bytes
// of each file to the token's `url` (one request up to `maxPartSize`, else a session in parts),
// the pickup ticket filed with `POST /v1/folders/{id}/upload`. One file after the other; a refusal
// of one file does not stop the others. ui/components/folder.js shows the rows of a batch.
import { fill, plural } from "./frame-texts.js";
import { ApiError } from "./api-error.js";
import { NetworkError } from "./failure.js";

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
 * The sender of the bytes: a fetch to the token's `url` (a path is put after `base`, the frame's
 * API prefix; an absolute URL is taken as it is), resolving with the answer and rejecting with an
 * ApiError (an error answer) or a NetworkError (none). Not the frame's api: a 401 of the upload
 * route (an expired upload token) must not end the person's session.
 */
export function uploadSender({ fetch = globalThis.fetch, base = "" } = {}) {
  return async (url, init = {}) => {
    const { retry, ...rest } = init;
    const u = /^https?:\/\//i.test(url) ? url : base + url;
    let r;
    try { r = await fetch(u, { credentials: "same-origin", ...rest, headers: { "X-I3cm-Request": "1", ...(rest.headers ?? {}) } }); }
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
 *   renew  a new token, then this file once more (`upload.token_expired`)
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

/** The status text of a row: waiting, uploading {p} %, filed, refused (cancelled rows say nothing). */
export function statusText(row, T = (s) => s) {
  switch (row.status) {
    case WAITING: return T("waiting");
    case UPLOADING: return fill(T("uploading {p} %"), { p: Math.round(row.percent ?? 0) });
    case FILED: return row.unreadable ? T("Uploaded; filed in a place you cannot read") : T("filed");
    case REFUSED: return T("refused");
    default: return "";
  }
}

/**
 * A batch of files for the folder `folder` (an id):
 *   api        the frame's api(path, init): the token, filing, releasing a ticket
 *   send       the sender of the bytes (uploadSender), with the same signature
 *   files      File-like objects ({name, size, type, slice})
 *   onchange   called with the rows after each change
 *   describe   (error) => text of a refusal (the server's text and hint)
 *   sleep      wait (ms), for `upload.too_many`; tests pass their own
 * `rows`: `{name, size, status, percent, message, unreadable, object}` per file. `run()` uploads
 * them one after the other and resolves when the batch ended or halted (`halted`: the server's
 * staging is full; `resume()` goes on). `cancel(i)` cancels a waiting or running file (a running
 * session is ended, a ticket not filed yet is released). `busy` while files are waiting or running.
 */
export function uploadBatch({ api, send: put = uploadSender(), folder, files, onchange = () => {}, describe = (e) => e?.message ?? String(e), sleep = (ms) => new Promise((r) => setTimeout(r, ms)), tooLarge = (max) => `Larger than the ${max} allowed here.`, waitMs = 2000, maxWaits = 30 }) {
  const rows = [...files].map((f) => ({ name: String(f?.name ?? ""), size: Number(f?.size) || 0, status: WAITING, percent: 0, message: null, unreadable: false, object: null }));
  const ctl = rows.map(() => null);
  let token = null, halted = null, running = false;
  const changed = () => onchange(rows);
  const auth = () => ({ Authorization: `Upload ${token.token}` });

  const newToken = async () => {
    const r = await api("/v1/upload-tokens", { method: "POST" });
    token = await r.json();
    if (!token || typeof token.token !== "string" || typeof token.url !== "string") throw new Error("the upload token answer has no token or url");
  };

  /** The bytes of file i to the token's url: resolves to the pickup ticket. */
  const send = async (i, signal) => {
    const file = files[i], row = rows[i];
    const base = token.url, media = mediaTypeOf(file);
    const plan = uploadPlan(row.size, token.maxPartSize);
    if (plan.single) {
      const r = await put(`${base}?${new URLSearchParams({ single: "1", mediaType: media })}`, { method: "POST", signal, retry: false,
        headers: { ...auth(), "X-Filename": encodeURIComponent(row.name) }, body: file });
      const b = await r.json();
      row.percent = 100; changed();
      return b.ticket;
    }
    const s = await (await put(`${base}/sessions`, { method: "POST", signal, retry: false, headers: auth() })).json();
    ctl[i].session = { base, id: s.id };
    for (let n = 1; n <= plan.parts; n++) {
      const from = (n - 1) * plan.partSize;
      await put(`${base}/sessions/${encodeURIComponent(s.id)}/parts/${n}`, { method: "PUT", signal, retry: false, headers: auth(), body: file.slice(from, Math.min(row.size, from + plan.partSize)) });
      row.percent = (n / plan.parts) * 100; changed();
    }
    const done = await (await put(`${base}/sessions/${encodeURIComponent(s.id)}/complete`, { method: "POST", signal, retry: false,
      headers: { ...auth(), "Content-Type": "application/json" }, body: JSON.stringify({ parts: plan.parts, mediaType: media, filename: row.name }) })).json();
    ctl[i].session = null;
    return done.ticket;
  };

  const release = (ticket) => api("/v1/tickets/release", { method: "POST", retry: false, headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ticket }) }).catch(() => {});
  const endSession = (sess) => (sess && token ? put(`${sess.base}/sessions/${encodeURIComponent(sess.id)}`, { method: "DELETE", retry: false, headers: auth() }).catch(() => {}) : null);

  /** One file: send, then file the ticket. Resolves when the row is final (or the batch halted). */
  const one = async (i) => {
    const row = rows[i];
    if (token?.maxSize > 0 && row.size > token.maxSize) { row.status = REFUSED; row.message = tooLarge(formatSize(token.maxSize)); changed(); return; }
    let renewed = false, waits = 0;
    for (;;) {
      if (row.status === CANCELLED) return;
      const c = ctl[i] = { abort: new AbortController(), session: null, ticket: null };
      row.status = UPLOADING; row.percent = 0; changed();
      try {
        const ticket = c.ticket = await send(i, c.abort.signal);
        if (typeof ticket !== "string" || !ticket) throw new Error("the upload answer has no ticket");
        if (row.status === CANCELLED) { await release(ticket); return; }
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
        const how = e instanceof ApiError ? uploadReaction(e) : "fail";
        if (how === "renew" && !renewed) { renewed = true; try { await newToken(); continue; } catch (e2) { e = e2; } }
        else if (how === "wait" && waits < maxWaits) { waits++; row.status = WAITING; changed(); await sleep(waitMs); continue; }
        else if (how === "halt") { row.status = WAITING; row.percent = 0; halted = { index: i, message: describe(e) }; changed(); return; }
        row.status = REFUSED; row.message = describe(e); changed();
        return;
      } finally { if (ctl[i]?.abort) ctl[i] = null; }
    }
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

  return {
    rows,
    get halted() { return halted; },
    get busy() { return running || rows.some((r) => r.status === WAITING || r.status === UPLOADING); },
    run: loop,
    resume: () => (running ? Promise.resolve() : loop()),
    cancel(i) {
      const row = rows[i];
      if (!row || (row.status !== WAITING && row.status !== UPLOADING)) return;
      const c = ctl[i];
      row.status = CANCELLED; changed();
      if (c) {
        c.abort.abort();
        if (c.session) endSession(c.session);
        else if (c.ticket) release(c.ticket);
      }
    },
  };
}

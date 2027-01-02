// Reading long lists and many objects through the frame's `api` (the authenticated fetch that
// resolves with the Response and rejects with ApiError): page by page, batch by batch.
//   const { items, truncated } = await fetchAll(this.api, "/v1/types/ns%3AType/objects?attr=due");
//   const objects = await loadBatches(this.api, items.map((s) => s.id));

/** The next page from the header `I3cm-Next`, or null when the server sends none (or an empty one). */
const nextOf = (r) => {
  const n = r?.headers?.get?.("I3cm-Next");
  return n == null || n === "" ? null : n;
};

/** The server's largest page of a list route, and its largest batch read. */
export const MAX_PAGE = 1000;
export const MAX_BATCH = 200;

/**
 * Every row of a list route that pages with `offset` and `limit` (appended to a query the path
 * may already have): the lists of a type (`/v1/types/{type}/objects`) and of a reference end
 * (`/v1/objects/{id}/ends/{end}`). The objects of a room (`/v1/rooms/{id}/objects`) are not
 * supported until the server names the next page there: it leaves out unreadable objects after
 * paging, so a short page is not the end. Not for routes paged by key either: the versions of an
 * object (there `I3cm-Next` is a version for `after=`) and lists with `after=` or `where=` (an
 * offset would be wrong or refused). A path to `/versions`, or with `after=`, `where=`, `offset=`
 * or `limit=` already in it, is refused (TypeError).
 * Stops at a page shorter than `pageSize` or after `maxPages` pages. Where the server sends
 * `I3cm-Next` (the offset of the next page), that is followed instead, also after a short page,
 * and its absence ends the list. `truncated` says that rows were left unread: the last page read
 * was full, or the server named a next page. Rows that change while the pages are read may be
 * repeated or skipped (offset paging).
 */
export async function fetchAll(api, path, { pageSize = 1000, maxPages = 5 } = {}) {
  if (typeof api !== "function") throw new TypeError("fetchAll(api, path): api is the frame's api function");
  if (typeof path !== "string") throw new TypeError("fetchAll(api, path): path is a string");
  if (/[?&](after|where|offset|limit)=/.test(path) || /\/versions(\?|$)/.test(path))
    throw new TypeError("fetchAll(api, path): only for lists paged with offset and limit (not versions, after= or where=); offset and limit are added here");
  if (!(Number.isInteger(pageSize) && pageSize >= 1 && pageSize <= MAX_PAGE)) throw new TypeError(`fetchAll: pageSize is an integer from 1 to ${MAX_PAGE}`);
  if (!(Number.isInteger(maxPages) && maxPages > 0)) throw new TypeError("fetchAll: maxPages is a positive integer");
  const sep = path.includes("?") ? "&" : "?";
  const items = [];
  let offset = 0, paged = false;
  for (let page = 0; page < maxPages; page++) {
    const r = await api(`${path}${sep}offset=${offset}&limit=${pageSize}`);
    const rows = await r.json();
    if (!Array.isArray(rows)) throw new TypeError(`fetchAll: ${path} did not answer with a list`);
    items.push(...rows);
    const next = nextOf(r);
    if (next != null) {
      paged = true;
      const n = Number(next);
      offset = Number.isInteger(n) && n > offset ? n : offset + rows.length;
      continue;
    }
    // a server that pages with I3cm-Next ends the list by leaving it out
    if (paged || rows.length < pageSize) return { items, truncated: false };
    offset += rows.length;
  }
  return { items, truncated: true };
}

/**
 * The objects with the given ids (object UUIDs), read with `POST /v1/objects/batch` (`{ ids }`) in
 * batches of `size` (1 to 200, the server's limit): the `objects` of each answer, concatenated in
 * the order of the ids. Ids are compared in lower case: an id given twice is read once (its first
 * place counts). Ids the
 * caller cannot read or that do not exist (the answer's `missing`) are left out. `signal` (an
 * AbortSignal) is passed on to every request: an abort rejects as the request does.
 */
export async function loadBatches(api, ids, { size = 200, signal = null } = {}) {
  if (typeof api !== "function") throw new TypeError("loadBatches(api, ids): api is the frame's api function");
  if (!Array.isArray(ids)) throw new TypeError("loadBatches(api, ids): ids is a list");
  if (!(Number.isInteger(size) && size >= 1 && size <= MAX_BATCH)) throw new TypeError(`loadBatches: size is an integer from 1 to ${MAX_BATCH}`);
  ids = [...new Set(ids.map((id) => (typeof id === "string" ? id.toLowerCase() : id)))];
  const out = [];
  for (let i = 0; i < ids.length; i += size) {
    const r = await api("/v1/objects/batch", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ids: ids.slice(i, i + size) }),
      ...(signal ? { signal } : {}),
    });
    const body = await r.json();
    out.push(...(body?.objects ?? []));
  }
  return out;
}

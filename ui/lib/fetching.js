// Reading long lists and many objects through the frame's `api` (the authenticated fetch that
// resolves with the Response and rejects with ApiError): page by page, batch by batch.
//   const { items, truncated } = await fetchAll(this.api, "/v1/types/ns%3AType/objects?attr=due");
//   const objects = await loadBatches(this.api, items.map((s) => s.id));

/** The next page from the header `I3cm-Next`, or null when the server sends none (or an empty one). */
const nextOf = (r) => {
  const n = r?.headers?.get?.("I3cm-Next");
  return n == null || n === "" ? null : n;
};

/**
 * Every row of a list route, page by page with `offset` and `limit` (appended to a query the path
 * may already have). Stops at a page shorter than `pageSize` or after `maxPages` pages. Where the
 * server sends `I3cm-Next` (the offset of the next page), that is followed instead, also after a
 * short page, and its absence ends the list. `truncated` says that rows were left unread: the
 * last page read was full, or the server named a next page.
 */
export async function fetchAll(api, path, { pageSize = 1000, maxPages = 5 } = {}) {
  if (typeof api !== "function") throw new TypeError("fetchAll(api, path): api is the frame's api function");
  if (typeof path !== "string") throw new TypeError("fetchAll(api, path): path is a string");
  if (!(Number.isInteger(pageSize) && pageSize > 0) || !(Number.isInteger(maxPages) && maxPages > 0))
    throw new TypeError("fetchAll: pageSize and maxPages are positive integers");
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
 * The objects with the given ids, read with `POST /v1/objects/batch` (`{ ids }`) in batches of
 * `size` (the server takes at most 200): the `objects` of each answer, concatenated in the order
 * of the batches. Ids the caller cannot read (the answer's `missing`) are left out.
 */
export async function loadBatches(api, ids, { size = 200 } = {}) {
  if (typeof api !== "function") throw new TypeError("loadBatches(api, ids): api is the frame's api function");
  if (!Array.isArray(ids)) throw new TypeError("loadBatches(api, ids): ids is a list");
  if (!(Number.isInteger(size) && size > 0)) throw new TypeError("loadBatches: size is a positive integer");
  const out = [];
  for (let i = 0; i < ids.length; i += size) {
    const r = await api("/v1/objects/batch", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ids: ids.slice(i, i + size) }),
    });
    const body = await r.json();
    out.push(...(body?.objects ?? []));
  }
  return out;
}

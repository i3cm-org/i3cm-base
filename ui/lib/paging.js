// Paging by key, as the children of a node page (`GET /v1/aspects/{aspect}/children`): `after` names
// where the next page goes on. The server names it in the header `I3cm-Next` and leaves the header
// out at the end of the listing. It leaves out objects the caller cannot read after paging, so a
// short or even empty page is not the end. The value is opaque (for the files of an object it is
// `<node>#<k>`) and goes back unchanged as `after`.
//
// A cursor is `{ after, keyed: true }` (the server's key) or `{ offset }` (the position in the
// listing, for a server that does not name the next page), null for the first page.

/**
 * The cursor of the next page, or null at the end. `pos` is the number of rows of the listing
 * read before this page; `keyed` says that an earlier page of this listing carried `I3cm-Next`.
 * * With the header `I3cm-Next`: `{ after: <its value>, keyed: true }` unchanged, also after a
 *   short or empty page; the rows are never used to make the cursor.
 * * Without it, in a listing paged by key (`keyed`): the end.
 * * Without it otherwise (a server that does not send it): null after a short page, after a full
 *   page `{ offset: pos + rows }`. Never a key made from the rows: such a server may not take
 *   `after` in every listing, and the files of an object all carry the node of the object.
 */
export function nextCursor(headers, rows, pageSize, pos = 0, keyed = false) {
  const h = headers?.get?.("I3cm-Next");
  if (h != null && h !== "") return { after: String(h), keyed: true };
  if (keyed || !Array.isArray(rows) || !(pageSize > 0) || rows.length < pageSize) return null;
  return { offset: pos + rows.length };
}

const keyOf = (c) => (c == null ? "" : c.after != null ? `a:${c.after}` : `o:${c.offset}`);

/**
 * Read pages one after the other, starting at `cursor` (null: from the start); `pos` is the number
 * of rows of the listing read before it. `page(cursor)` resolves to `{ rows, headers }` of one page
 * of `pageSize`. Reading stops at the end of the list, when `until(rows)` holds for the rows read
 * so far, after `maxPages` pages, or when the server names a cursor that was used before (it would
 * loop; that is taken as the end). Resolves to `{ rows, next }`: `next` is the cursor to go on
 * with, null at the end.
 */
export async function readPages(page, { cursor = null, pos = 0, pageSize, maxPages = 20, until = () => false } = {}) {
  if (typeof page !== "function") throw new TypeError("readPages(page): page is a function");
  if (!(Number.isInteger(maxPages) && maxPages > 0)) throw new TypeError("readPages: maxPages is a positive integer");
  const rows = [];
  const seen = new Set([keyOf(cursor)]);
  let next = cursor;
  for (let n = 0; n < maxPages; n++) {
    const r = await page(next);
    const got = Array.isArray(r?.rows) ? r.rows : [];
    next = nextCursor(r?.headers, got, pageSize, pos + rows.length, !!next?.keyed);
    rows.push(...got);
    if (next == null) break;
    if (seen.has(keyOf(next))) { next = null; break; }
    seen.add(keyOf(next));
    if (until(rows)) break;
  }
  return { rows, next };
}

/**
 * The paging of a list shown page by page (the frame's `<base-list-view>`); `pageSize` is a number
 * or a function read at each page. `source(offset, limit, next)` answers a list (paged by offset: more while a page is full) or `{ items, next }` (paged by
 * key: `next` comes back as the third argument, more while it is not null). `more()` resolves to
 * `{ items, more }`, or to null when `reset()` was called while it waited (that answer is dropped:
 * it neither adds rows nor changes `next`; an error that comes then is dropped too).
 */
export function listPager(source, pageSize) {
  let gen = 0, count = 0, next = null;
  return {
    get count() { return count; },
    reset() { gen++; count = 0; next = null; },
    async more() {
      const g = gen;
      let r;
      const size = typeof pageSize === "function" ? pageSize() : pageSize;
      try { r = await source(count, size, next); }
      catch (e) { if (g !== gen) return null; throw e; }
      if (g !== gen) return null;
      let items, more;
      if (Array.isArray(r)) { items = r; more = r.length === size; }
      else { items = Array.isArray(r?.items) ? r.items : []; next = r?.next ?? null; more = next != null; }
      count += items.length;
      return { items, more };
    },
  };
}

/**
 * The key of a row of a listing of children, to match it with what a tree shows: objects by id,
 * other nodes by node (else name). The files of an object all carry its id and node: they are told
 * apart by their name and, for files of the same name, by `n`, how many of that name came before
 * in the listing, counted from 1.
 */
export const entryKey = (e, n = 1) => (e.file ? `f:${e.node}/${e.name ?? e.displayName}#${n}`
  : e.id ? `id:${String(e.id).toLowerCase()}` : `n:${e.node ?? e.name ?? e.displayName}`);

/**
 * The keys of rows in the order read. `occ` (a Map) counts the files of each node and name read
 * before; pass the same map for the pages of one listing, a new one when it is read from the start.
 */
export function rowKeys(rows, occ) {
  return rows.map((e) => {
    if (!e.file) return entryKey(e);
    const b = `${e.node}/${e.name ?? e.displayName}`, n = (occ.get(b) ?? 0) + 1;
    occ.set(b, n);
    return entryKey(e, n);
  });
}

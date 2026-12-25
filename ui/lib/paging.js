// Paging by key, as the children of a node page (`GET /v1/aspects/{aspect}/children`): `after` names
// where the next page goes on. The server names it in the header `I3cm-Next` and leaves the header
// out at the end of the listing. It leaves out objects the caller cannot read after paging, so a
// short or even empty page is not the end. The value is opaque (for the files of an object it is
// `<node>#<k>`) and goes back unchanged as `after`.

/**
 * The `after` of the next page, or null at the end: the header `I3cm-Next` unchanged when the
 * server sends it (also after a short or empty page); without it (a server that does not send
 * it) the node of the last row when the page is full, else null. With the header, the rows are
 * never used to make a cursor.
 */
export function nextAfter(headers, rows, pageSize) {
  const h = headers?.get?.("I3cm-Next");
  if (h != null && h !== "") return String(h);
  if (!Array.isArray(rows) || !(pageSize > 0) || rows.length < pageSize) return null;
  const node = rows[rows.length - 1]?.node;
  return node == null || node === "" ? null : String(node);
}

/**
 * Read pages one after the other, starting after `after` (null: from the start).
 * `page(after)` resolves to `{ rows, headers }` of one page of `pageSize`. Reading stops at the end
 * of the list, when `until(rows)` holds for the rows read so far, after `maxPages` pages, or when
 * the server names a cursor that was used before (it would loop; that is taken as the end).
 * Resolves to `{ rows, next }`: `next` is the `after` to go on with, null at the end.
 */
export async function readPages(page, { after = null, pageSize, maxPages = 20, until = () => false } = {}) {
  if (typeof page !== "function") throw new TypeError("readPages(page): page is a function");
  if (!(Number.isInteger(maxPages) && maxPages > 0)) throw new TypeError("readPages: maxPages is a positive integer");
  const rows = [];
  const seen = new Set(after == null ? [] : [after]);
  let next = after;
  for (let n = 0; n < maxPages; n++) {
    const r = await page(next);
    const got = Array.isArray(r?.rows) ? r.rows : [];
    rows.push(...got);
    next = nextAfter(r?.headers, got, pageSize);
    if (next == null) break;
    if (seen.has(next)) { next = null; break; }
    seen.add(next);
    if (until(rows)) break;
  }
  return { rows, next };
}

// The features a server names in `GET /v1/version` (`features: [...]`), read once per api.
// A building block that needs a feature asks here; without it the block shows a note and asks
// the server nothing more. Nothing here runs unless a block asks.

const known = new WeakMap();

/**
 * The features of the server behind `api` (the frame's `api(path, init)`): a Promise of a Set of
 * names. Read once per api and kept; a failed read (no answer, an error answer, a body that is not
 * JSON) is an empty set this time and is read again next time.
 */
export function serverFeatures(api) {
  if (typeof api !== "function") return Promise.resolve(new Set());
  let p = known.get(api);
  if (!p) {
    p = Promise.resolve()
      .then(() => api("/v1/version", { retry: false }))
      .then((r) => r.json())
      .then((v) => new Set(Array.isArray(v?.features) ? v.features.filter((f) => typeof f === "string") : []))
      .catch(() => { known.delete(api); return new Set(); });
    known.set(api, p);
  }
  return p;
}

/** Whether the server behind `api` names `feature` (a Promise of a boolean). */
export function hasFeature(api, feature) {
  return serverFeatures(api).then((s) => s.has(feature));
}

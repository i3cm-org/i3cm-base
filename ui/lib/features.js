// The features a server names in `GET /v1/version` (`features: [...]`), read once per api and
// shared by everything that asks (the search slot of lists, <base-folder>). A building block that
// needs a feature asks here; without it the block shows a note and asks the server nothing more.
// Nothing here runs unless a block asks.

const known = new WeakMap();

/**
 * The features of the server behind `api` (the frame's `api(path, init)`): a Promise of a Set of
 * names. Only an answer that was read is kept (one request per api); a failed read (no answer, an
 * error answer, a body that is not JSON) rejects with its error and is read again next time, so a
 * caller can tell "the server lacks the feature" from "the server could not be asked".
 */
export function serverFeatures(api) {
  if (typeof api !== "function") return Promise.resolve(new Set());
  let p = known.get(api);
  if (!p) {
    p = Promise.resolve()
      .then(() => api("/v1/version", { retry: false }))
      .then((r) => r.json())
      .then((v) => new Set(Array.isArray(v?.features) ? v.features.filter((f) => typeof f === "string") : []))
      .catch((e) => { if (known.get(api) === p) known.delete(api); throw e; });
    known.set(api, p);
  }
  return p;
}

/** Whether the server behind `api` names `feature` (a Promise of a boolean; a failed read is false). */
export function hasFeature(api, feature) {
  return serverFeatures(api).then((s) => s.has(feature), () => false);
}

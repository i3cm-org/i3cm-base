// The features a server names in GET /v1/version, read once per api function. A failed read is
// not kept: the next caller asks again.
import { featuresOf } from "./modules.js";

const known = new WeakMap();

/** The server's features (an array of names); rejects when the version cannot be read. */
export function serverFeatures(api) {
  let p = known.get(api);
  if (!p) {
    p = Promise.resolve().then(() => api("/v1/version", { retry: false })).then((r) => r.json()).then(featuresOf);
    known.set(api, p);
    p.catch(() => { if (known.get(api) === p) known.delete(api); });
  }
  return p;
}

// The features a server names in `GET /v1/version` (`features: [...]`): the one reader of the
// browser frame. Every caller asks here (the search slot of lists, <base-folder>, the seats of rooms,
// My settings, the module console, the operator page), so a session reads the version once per api.
// Nothing here runs unless a caller asks.
import { ApiError } from "./api-error.js";

/** How long one read of the version may take before it counts as failed (milliseconds). */
export const FEATURES_TIMEOUT = 10000;

const known = new WeakMap();

/** The features a version answer names (strings only; an empty list when it names none). */
export function featuresOf(version) {
  return Array.isArray(version?.features) ? version.features.filter((f) => typeof f === "string") : [];
}

/**
 * The features of the server behind `api`: a Promise of a Set of names. `api(path, init)` is the
 * frame's api (throws an ApiError on an error answer) or a fetch-like function (resolves to a
 * Response; one that is not ok counts as an error answer). The read is sent once, without retry,
 * and is cut off after FEATURES_TIMEOUT; a caller that joins a read already running waits only for
 * the time it has left. A successful answer is kept per api until `forgetFeatures(api)`; a
 * failed read (no answer, a timeout, an error answer, a body that is not JSON) rejects with its
 * error and is not kept, so the next caller asks again. A caller can thus tell "the server lacks
 * the feature" (resolves without it) from "the server could not be asked" (rejects) and decide
 * what that means for it; `hasFeature` treats it as "without".
 */
export function serverFeatures(api) {
  if (typeof api !== "function") return Promise.resolve(new Set());
  let p = known.get(api);
  if (!p) {
    const init = { retry: false };
    if (globalThis.AbortSignal?.timeout) init.signal = AbortSignal.timeout(FEATURES_TIMEOUT);
    p = Promise.resolve()
      .then(() => api("/v1/version", init))
      .then(async (r) => {
        if (r?.ok === false) throw await ApiError.from(r);
        return new Set(featuresOf(await r.json()));
      })
      .catch((e) => { if (known.get(api) === p) known.delete(api); throw e; });
    known.set(api, p);
  }
  return p;
}

/**
 * Forget the answer kept for `api` (the frame at the end of a session: a new sign-in, perhaps after
 * an update of the server, reads the features anew). A read still running is not kept either.
 */
export function forgetFeatures(api) {
  known.delete(api);
}

/** Whether the server behind `api` names `feature` (a Promise of a boolean; a failed read is false). */
export function hasFeature(api, feature) {
  return serverFeatures(api).then((s) => s.has(feature), () => false);
}

// Failures of requests as the frame tells them apart: an error answer with or without an error body,
// a request that never got an answer, and an answer of the wrong shape. No silent fallback: each
// is shown with what it is.
import { ApiError } from "./api-error.js";

/** A request that got no answer (offline, DNS, refused connection, CORS). */
export class NetworkError extends TypeError {
  constructor(cause) { super("network failure"); this.name = "NetworkError"; this.cause = cause; }
}

/** An answer that is not of the shape the frame needs (`what`: the text naming the expected shape). */
export class ShapeError extends Error {
  constructor(what) { super(what); this.name = "ShapeError"; this.what = what; }
}

const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));

/**
 * The text of a failure, in the frame's language (`t`: English is the key): the server's
 * `error_id` and `description` (and `hint`) when the body carries them; "HTTP <status>, no error
 * body" when it does not; "network failure"; the expected shape for an answer of the wrong shape.
 */
export function describeFailure(e, t = (s) => s) {
  if (e instanceof ShapeError) return t(e.what);
  if (e instanceof NetworkError) return t("network failure");
  if (e instanceof ApiError) {
    if (!e.error_id && !e.description) return fill(t("HTTP {status}, no error body"), { status: e.status });
    const text = [e.error_id, e.description].filter(Boolean).join(": ");
    return e.hint ? `${text} — ${e.hint}` : text;
  }
  if (e instanceof SyntaxError) return t("the answer is not JSON");
  return e?.message ?? String(e);
}

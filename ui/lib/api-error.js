// The error of the frame's api(): status and the fields of the error body (error_id, description,
// hint, params). Re-exported by "@i3cm/ui".
/** An error answer of the API: status and the fields of the error body. */
export class ApiError extends Error {
  constructor(status, body = {}) {
    super(`${body.description || body.error_id || "request failed"} (${status})`);
    this.name = "ApiError";
    this.status = status;
    this.error_id = body.error_id ?? null;
    this.description = body.description ?? null;
    this.hint = body.hint ?? null;
    this.params = body.params ?? {};
  }
  /** The ApiError of a fetch Response that is not ok (the body may be missing or not JSON). */
  static async from(response) {
    let body = {};
    try { body = await response.json(); } catch {}
    return new ApiError(response.status, body && typeof body === "object" ? body : {});
  }
}

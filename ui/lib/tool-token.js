// A person's token for a tool of their own (`purpose` `personal-tool`, feature `personal-tool-tokens`):
// what the frame reads from the address `#tokens/new?purpose=…&label=…` (the UI image redirects
// `/_/tokens/new?<query>` there) and how it shows the end of an issued token. The page itself is in
// frame.js; nothing here sends a request.

/** The only purpose this page issues. */
export const TOOL_PURPOSE = "personal-tool";
/** The longest label the page takes (the server takes 200; the page keeps it to 100). */
export const TOOL_LABEL_MAX = 100;
/** The longest life of such a token in days, and the default. */
export const TOOL_TTL_MAX = 90;

/**
 * The request in a location hash: `{purpose, label}` for `#tokens/new`, `#tokens/new?<query>` and
 * the other form `#token=new&<query>`, else null. The query is decoded as a query string (`%20` and `+`
 * are blanks); `purpose` is returned as given (empty when missing), so the page can refuse what it
 * does not issue. The label is cut to TOOL_LABEL_MAX characters (code points, so no character is split).
 */
export function toolTokenRequest(hash) {
  const m = /^#?(?:token=new(?:&(.*))?|tokens\/new(?:\?(.*))?)$/s.exec(String(hash ?? ""));
  if (!m) return null;
  const q = new URLSearchParams(m[1] ?? m[2] ?? "");
  return { purpose: q.get("purpose") ?? "", label: [...(q.get("label") ?? "")].slice(0, TOOL_LABEL_MAX).join("") };
}

/** Whole days from 1 to TOOL_TTL_MAX as typed, or null for anything else. */
export function toolTtl(value) {
  const s = String(value ?? "").trim();
  if (!/^\d{1,3}$/.test(s)) return null;
  const n = Number(s);
  return n >= 1 && n <= TOOL_TTL_MAX ? n : null;
}

/**
 * Whether the end the server gave is clearly earlier than the days asked (more than an hour), as
 * when a token issued from a browser session ends with the browser's sign-in. False when the
 * answer names no end that can be read.
 */
export function endsEarly(expiresAt, days, issuedAt = Date.now()) {
  const end = Date.parse(expiresAt ?? "");
  if (!Number.isFinite(end)) return false;
  return end < issuedAt + days * 86400000 - 3600000;
}

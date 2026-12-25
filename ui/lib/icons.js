// Icons of modules as the server names them (search hits, pages): the check of an address and
// the CSS value that shows it as a mask (pure, no DOM).
//   iconPath(p)          whether `p` is the address of a module's icon
//   iconCss(base, p)     `url("<base><p>")` for a custom property, or null when `p` fails the check

const ICON_PATH = /^\/v1\/ui\/modules\/[A-Za-z0-9._~\/%-]+$/;
/**
 * An icon of a module: under /v1/ui/modules/, without an empty segment, a dot segment (`.` or `..`,
 * also as `%2e`) or an encoded slash or backslash (a proxy may decode them and resolve the dots).
 */
export const iconPath = (p) => typeof p === "string" && ICON_PATH.test(p) && !/%(?:2f|5c)/i.test(p)
  && p.slice("/v1/ui/modules/".length).split("/").every((seg) => seg !== "" && !/^(?:\.|%2e){1,2}$/i.test(seg));

/** Characters that could end a quoted CSS `url("…")` or escape from it, percent-encoded in the base. */
const cssSafe = (s) => String(s ?? "").replace(/["'()\\\s]/g, (c) => `%${c.charCodeAt(0).toString(16).padStart(2, "0").toUpperCase()}`);

/**
 * The CSS value of an icon (`url("<base><p>")`, for a mask set through a custom property), or null
 * when `p` is no icon of a module. `base` is the frame's API prefix; the checked path holds no
 * quote, parenthesis, backslash or space, and those of the base are percent-encoded.
 */
export function iconCss(base, p) {
  return iconPath(p) ? `url("${cssSafe(base)}${p}")` : null;
}

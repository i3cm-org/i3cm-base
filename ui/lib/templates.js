// Texts the frame puts into module templates and tool pages, and which nodes have details.

/**
 * The values of an aspect attribute as shown: the server's display texts of enum values
 * (`display`, parallel to `values`, in the caller's language) where it sends them, else the values.
 */
export function shownValues(attribute) {
  if (!attribute) return undefined;
  const { values, display } = attribute;
  return Array.isArray(display) && Array.isArray(values) && values.length && display.length === values.length ? display : values;
}

/**
 * A text of the module named by a key: `t(key)` when the module's texts have it, else null.
 * (A translator answers the key itself for a key it does not know.)
 */
export function moduleText(key, t) {
  if (!key || typeof t !== "function") return null;
  const s = t(key);
  return typeof s === "string" && s && s !== key ? s : null;
}

/**
 * The question of a `<base-action>` before it runs: `data-confirm-label` (a key of the module's
 * texts) in the user's language, else `confirm`, else the key itself (a confirmation the module
 * asked for is never skipped); null when the action asks nothing.
 */
export function confirmText(key, fallback, t) {
  return moduleText(key, t) ?? (fallback || key || null);
}

/**
 * Whether the server has details (attributes, tabs, files) for a node: objects, groups and the
 * root do; a folder of an object (`f:<id>:<key>`) only lists its entries.
 */
export function hasDetails(node) {
  return !String(node ?? "").startsWith("f:");
}

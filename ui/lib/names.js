// The name rules the frame checks before it uses a name in an address, a selector or an attribute.

/** Module names as the kernel documents them: a letter, then letters, digits, `_`, `-`, at most 64
 *  characters (the rule of `i3cm scaffold`); so `_`, the frame's own pages, is never a module. */
export const MODULE_NAME = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/;
/** Page names: lower case, a letter, then lower-case letters, digits, `-`. */
export const PAGE_NAME = /^[a-z][a-z0-9-]*$/;

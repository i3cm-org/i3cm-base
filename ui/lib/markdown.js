// Markdown of indexes and Markdown files, rendered for the detail pane without letting the content
// act: raw HTML is shown as text, and every link and image is classified before it gets an address.
//   renderHtml(md, opts)      the HTML string marked makes (pure, no DOM)
//   renderMarkdown(md, opts)  a sanitized DocumentFragment for the page (browser)
//   renderDescription(md, opts)  the same in the mode "description" (default views): no links, no
//                             images (their alternative text), no tables, node targets as text
//   classifyLink(href, opts)  what a link may become: wiki, external, mailto, api, inert
// opts: { origin, base } of the page (default: location); description: true for the mode
// "description" (renderDescription); images: "text" shows every image as its alternative text, so
// the browser never requests it; wiki: true where the frame follows node
// targets (`[[target|label]]`, `#link:` and relative paths; without it they are shown as text);
// t: translator for the note on links that are not opened.
import { Marked } from "../vendor/marked-18.2.0/marked.esm.js";
import DOMPurify from "../vendor/dompurify-3.4.17/purify.es.mjs";

/** Addresses DOMPurify keeps: https:, mailto:, fragments and relative paths (not `//host`). */
export const ALLOWED_URI_REGEXP = /^(?:https:|mailto:|#|\/(?![/\\])|[^:/?#\\]+(?:[/?#]|$))/i;

/** The fixed DOMPurify configuration (no defaults): HTML only, no styles, no embedded or form content. */
export const PURIFY_CONFIG = Object.freeze({
  USE_PROFILES: { html: true },
  FORBID_TAGS: ["style", "svg", "math", "iframe", "object", "embed", "form", "input", "button", "textarea", "select"],
  FORBID_ATTR: ["style", "srcset", "download", "ping", "formaction"],
  ALLOW_DATA_ATTR: false,
  ALLOWED_URI_REGEXP,
  RETURN_DOM_FRAGMENT: true,
});

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const NAMED = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", colon: ":", tab: "\t", newline: "\n", sol: "/", num: "#", lpar: "(", rpar: ")" };
/** Character references decoded as the browser would decode them in an attribute. */
const decodeEntities = (s) => s.replace(/&(?:#x([0-9a-f]+)|#(\d+)|([a-z]+));?/gi, (m, hex, dec, name) => {
  if (hex || dec) { const n = parseInt(hex ?? dec, hex ? 16 : 10); return n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : ""; }
  return NAMED[name.toLowerCase()] ?? m;
});
/**
 * Whether a path of this origin is the API, compared normalised so that spellings the server may
 * accept are caught too: percent-escapes decoded (repeatedly), case folded, `\` and `;` taken as
 * `/`, dot segments resolved, repeated slashes collapsed. A path that cannot be decoded counts as API.
 */
export function isApiPath(path) {
  let p = String(path ?? "");
  for (let i = 0; i < 3 && /%[0-9a-f]{2}/i.test(p); i++) { try { p = decodeURIComponent(p); } catch { return true; } }
  p = p.toLowerCase().replace(/[\\;]/g, "/").replace(/\/{2,}/g, "/");
  try { p = new URL(p.startsWith("/") ? p : `/${p}`, "https://path.invalid").pathname; } catch { return true; }
  p = p.replace(/\/{2,}/g, "/");
  return p === "/v1" || p.startsWith("/v1/");
}
const page = () => globalThis.location ?? { origin: "null", href: "about:blank" };

/**
 * What a link may become. `wiki`: a target for the frame (`#link:<target>` and relative paths);
 * `external`: an https link to another origin (new tab, no opener, no referrer); `mailto`;
 * `api`: an address of the API on this origin (never opened); `inert`: anything else
 * (other schemes, `//host`, absolute links to this origin), shown as text.
 */
export function classifyLink(href, { origin = page().origin, base = page().href } = {}) {
  const raw = decodeEntities(String(href ?? "")).trim();
  if (/^#link:/i.test(raw)) {
    try { return { kind: "wiki", target: decodeURIComponent(raw.slice(6)) }; } catch { return { kind: "inert" }; }
  }
  if (!raw) return { kind: "inert" };
  let u;
  try { u = new URL(raw, base); } catch { return { kind: "inert" }; }
  const scheme = /^[a-z][a-z0-9+.-]*:/i.test(raw.replace(/[\t\n\r]/g, ""));
  if (u.origin === origin && isApiPath(u.pathname)) return { kind: "api" };
  if (u.protocol === "mailto:") return { kind: "mailto", href: u.href };
  if (u.protocol === "https:" && scheme && u.origin !== origin) return { kind: "external", href: u.href };
  // a relative path names a node like a `[[target]]` (protocol-relative `//host` lands on another origin)
  // (backslashes count as slashes in URLs: a leading one is treated like `//host` and stays text)
  if (!scheme && u.origin === origin && !/^[#?\\]|^\/\\/.test(raw)) {
    const path = raw.replace(/[?#].*$/, "");
    try { return { kind: "wiki", target: decodeURIComponent(path) }; } catch { return { kind: "inert" }; }
  }
  return { kind: "inert" };
}

/**
 * The address an image may load from: a relative path on this origin, not the API, without
 * percent-escapes in the path, never one that would read as `//host`; else null.
 */
export function imageSource(src, opts = {}) {
  const c = classifyLink(src, opts);
  if (c.kind !== "wiki" || /^#link:/i.test(String(src).trim())) return null;
  const u = new URL(decodeEntities(String(src)).trim(), opts.base ?? page().href);
  if (/%[0-9a-f]{2}/i.test(u.pathname) || /^\/[/\\]/.test(u.pathname) || isApiPath(u.pathname)) return null;
  return u.pathname + u.search;
}

const blocked = (label, t) => `<span class="md-blocked" title="${esc(t("This link is not opened here."))}">${label}</span>`;
function linkHtml(c, label, title, t, wiki) {
  const tt = title ? ` title="${esc(title)}"` : "";
  if (c.kind === "wiki" && wiki) return `<a class="link" href="#link:${encodeURIComponent(c.target)}"${tt}>${label}</a>`;
  if (c.kind === "external") return `<a href="${esc(c.href)}" target="_blank" rel="noopener noreferrer"${tt}>${label}</a>`;
  if (c.kind === "mailto") return `<a href="${esc(c.href)}"${tt}>${label}</a>`;
  return blocked(label, t);
}

/** `[[target]]` and `[[target|label]]` as inline tokens: code spans and code blocks keep them literal. */
const wikiLink = (t) => ({
  name: "wikilink", level: "inline",
  start: (src) => { const i = src.indexOf("[["); return i < 0 ? undefined : i; },
  tokenizer(src) {
    const m = /^\[\[([^\]|\n]+)(?:\|([^\]\n]+))?\]\]/.exec(src);
    if (m) return { type: "wikilink", raw: m[0], target: m[1].trim(), label: (m[2] ?? m[1]).trim() };
  },
  renderer: (tok) => linkHtml({ kind: "wiki", target: tok.target }, esc(tok.label), null, t, true),
});

function parser(opts) {
  const t = opts.t ?? ((s) => s);
  const m = new Marked({ gfm: true });
  m.use({
    renderer: {
      // raw HTML of the Markdown is shown as text
      html: ({ text }) => esc(text),
      checkbox: ({ checked }) => (checked ? "[x] " : "[ ] "),
      link({ href, title, text, tokens, autolink }) {
        const label = autolink || !tokens ? esc(text) : this.parser.parseInline(tokens);
        // a description has no links: its label is text
        if (opts.description) return label;
        return linkHtml(classifyLink(href, opts), label, title, t, !!opts.wiki);
      },
      // a description has no tables: the source as text
      ...(opts.description ? { table: ({ raw }) => `<p>${esc(raw)}</p>` } : {}),
      image({ href, title, text }) {
        if (opts.description || opts.images === "text") return esc(text);
        const src = imageSource(href, opts);
        if (src == null) return esc(text);
        return `<img src="${esc(src)}" alt="${esc(text)}"${title ? ` title="${esc(title)}"` : ""}>`;
      },
    },
    ...(opts.wiki && !opts.description ? { extensions: [wikiLink(t)] } : {}),
  });
  return m;
}

/** The option `images` takes only "text": any other value fails rather than showing images. */
function checkImages(opts) {
  if (opts.images !== undefined && opts.images !== "text") throw new TypeError('images: only "text" is supported');
}

/** The HTML marked makes from the Markdown, links and images already classified (no DOM). */
export function renderHtml(md, opts = {}) {
  checkImages(opts);
  return parser(opts).parse(String(md ?? ""));
}

/**
 * Links and images of a sanitized fragment checked once more (whatever got through stays inert):
 * external links open in a new tab without opener and referrer, the rest becomes text.
 */
export function harden(root, opts = {}) {
  checkImages(opts);
  const t = opts.t ?? ((s) => s);
  const doc = root.ownerDocument ?? globalThis.document;
  // only the attributes these elements need are kept
  const keep = (e, names) => { for (const n of e.getAttributeNames()) if (!names.includes(n.toLowerCase())) e.removeAttribute(n); };
  if (opts.description) {
    for (const a of [...root.querySelectorAll("a")]) a.replaceWith(a.textContent);
    for (const img of [...root.querySelectorAll("img")]) img.replaceWith(img.getAttribute("alt") ?? "");
    return root;
  }
  for (const a of [...root.querySelectorAll("a")]) {
    keep(a, ["href", "target", "rel", "title", "class"]);
    const c = classifyLink(a.getAttribute("href"), opts);
    if (c.kind === "wiki" && opts.wiki) { a.setAttribute("href", `#link:${encodeURIComponent(c.target)}`); a.removeAttribute("target"); a.removeAttribute("rel"); continue; }
    if (c.kind === "external") { a.setAttribute("href", c.href); a.setAttribute("target", "_blank"); a.setAttribute("rel", "noopener noreferrer"); continue; }
    if (c.kind === "mailto") { a.setAttribute("href", c.href); a.removeAttribute("target"); a.removeAttribute("rel"); continue; }
    const s = doc.createElement("span");
    s.setAttribute("class", "md-blocked");
    s.setAttribute("title", t("This link is not opened here."));
    s.textContent = a.textContent;
    a.replaceWith(s);
  }
  for (const img of [...root.querySelectorAll("img")]) {
    if (opts.images === "text") { img.replaceWith(img.getAttribute("alt") ?? ""); continue; }
    keep(img, ["src", "alt", "title"]);
    const src = imageSource(img.getAttribute("src") ?? "", opts);
    if (src == null) img.replaceWith(img.getAttribute("alt") ?? "");
    else img.setAttribute("src", src);
  }
  return root;
}

/** The Markdown as a sanitized DocumentFragment (browser): marked, DOMPurify, then harden. */
export function renderMarkdown(md, opts = {}) {
  return harden(DOMPurify.sanitize(renderHtml(md, opts), PURIFY_CONFIG), opts);
}

/**
 * The description of a default view as a sanitized DocumentFragment (browser): paragraphs, lists,
 * emphasis and code; links show their label, images their alternative text, tables their source,
 * node targets (`[[target]]`) stay text. The kernel has masked the values in it already.
 */
export function renderDescription(md, opts = {}) {
  return renderMarkdown(md, { ...opts, wiki: false, description: true });
}

/** Front matter (`---` block at the start) and the rest of the Markdown. */
export function splitFrontMatter(md) {
  let front = "";
  const body = String(md ?? "").replace(/^---\n([\s\S]*?)\n---\n/, (_, f) => ((front = f), ""));
  return { front, body };
}

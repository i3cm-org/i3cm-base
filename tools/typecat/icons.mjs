// Icons of a module (i3cm/ui/icons/*.svg): read, checked against an allowlist and carried in the
// catalog, so the kernel serves exactly what typecat checked (and checks once more). An icon must
// not run code or load anything. Its colours follow the frame: currentColor, or the named colours
// of icon-colors.json, which the icon declares with defaults in a <style> block
// (`:root { --i3cm-scheme-03: #3498db; }`) and uses as `var(--i3cm-scheme-03)`; a frame that shows
// colours replaces the values with those of the chosen scheme. Checks:
// - icon.not_svg     a file in ui/icons/ that is no .svg file (or a directory or a link)
// - icon.too_large   more than 32 KiB
// - icon.element     an element outside the allowlist (script, foreignObject, image, a,
//                    animations, text outside title/desc/style), a DOCTYPE or CDATA section, or a
//                    file that is no well-formed SVG with <svg> as its root
// - icon.attribute   an attribute outside the allowlist (event handlers, the style attribute)
// - icon.external    a reference out of the file (href other than #id, url() other than url(#id),
//                    a backslash, a function other than url/var/colours/transforms, entities
//                    decoded first; xmlns other than the SVG and XLink namespaces)
// - icon.style       a <style> other than `:root { --i3cm-<name>: <colour>; … }` rules (no other
//                    selector, no url(), @, backslash, comment, entity or child element)
// - icon.color       (warning) var() of a name not in icon-colors.json, a declared --i3cm- name
//                    not in it, or a value outside the accepted forms; (info) a free colour (#hex,
//                    rgb(), hsl(), a word of letters), also as the fallback of var()
import fs from "node:fs";
import path from "node:path";

/** The named icon colours (`--i3cm-<name>`), provisional until the list is final. */
const ICON_COLORS = JSON.parse(fs.readFileSync(new URL("./icon-colors.json", import.meta.url), "utf8"));
export const ICON_COLOR_NAMES = new Set(ICON_COLORS.names.map((n) => ICON_COLORS.prefix + n));

export const MAX_ICON_BYTES = 32 * 1024;

export const ICON_ELEMENTS = new Set([
  "svg", "g", "path", "circle", "ellipse", "line", "polyline", "polygon", "rect", "title", "desc",
  "defs", "symbol", "use", "clipPath", "mask", "linearGradient", "radialGradient", "stop", "style",
]);

export const ICON_ATTRIBUTES = new Set([
  "xmlns", "xmlns:xlink", "version", "viewBox", "preserveAspectRatio", "width", "height",
  "x", "y", "x1", "y1", "x2", "y2", "cx", "cy", "r", "rx", "ry", "fx", "fy", "d", "points", "pathLength",
  "transform", "id", "class", "fill", "fill-rule", "fill-opacity", "stroke", "stroke-width",
  "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stroke-dasharray", "stroke-dashoffset",
  "stroke-opacity", "opacity", "color", "clip-path", "clip-rule", "clipPathUnits", "mask", "maskUnits",
  "maskContentUnits", "offset", "stop-color", "stop-opacity", "gradientUnits", "gradientTransform",
  "spreadMethod", "href", "xlink:href", "vector-effect", "shape-rendering", "aria-hidden", "aria-label",
  "role", "focusable", "display", "visibility",
]);

const NAMESPACES = { "xmlns": "http://www.w3.org/2000/svg", "xmlns:xlink": "http://www.w3.org/1999/xlink" };

/** An attribute value as the browser reads it: character references and the five predefined
 *  entities decoded; `null` for any other entity (not well-formed without a DOCTYPE). */
function decodeEntities(v) {
  const named = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };
  let bad = false;
  const out = v.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[A-Za-z][A-Za-z0-9]*);|&/g, (m, ref) => {
    if (!ref) { bad = true; return m; }
    if (ref[0] === "#") {
      const n = ref[1] === "x" ? parseInt(ref.slice(2), 16) : parseInt(ref.slice(1), 10);
      if (!(n > 0 && n <= 0x10ffff)) { bad = true; return m; }
      return String.fromCodePoint(n);
    }
    if (!(ref in named)) { bad = true; return m; }
    return named[ref];
  });
  return bad ? null : out;
}

const COLOR_ATTRIBUTES = new Set(["fill", "stroke", "stop-color", "color"]);
const COLOR_OK = /^(currentcolor|none|inherit|transparent|url\(\s*#[^)]*\))$/i;

// The grammar of a <style> block, the same as the server's (crates/i3cm-api/src/icons.rs): only
// `:root { --i3cm-<name>: <colour>; … }` rules, whitespace space, tab, CR and LF.
const isWs = (c) => c === " " || c === "\t" || c === "\r" || c === "\n";
const trimStart = (s) => { let i = 0; while (i < s.length && isWs(s[i])) i++; return s.slice(i); };
const trimEnd = (s) => { let i = s.length; while (i > 0 && isWs(s[i - 1])) i--; return s.slice(0, i); };
const trimWs = (s) => trimEnd(trimStart(s));
const NUMBER = /^[+-]?(\d+(\.\d*)?|\.\d+)(%|deg)?$/;

/** A colour of the style grammar: #hex (3, 4, 6, 8 digits), rgb()/rgba()/hsl()/hsla() of
 *  numbers (with %, deg; separated by whitespace, comma or slash), or a keyword of letters. */
export function isCssColor(v) {
  if (v.startsWith("#")) return [3, 4, 6, 8].includes(v.length - 1) && /^[0-9a-fA-F]+$/.test(v.slice(1));
  const open = v.indexOf("(");
  if (open >= 0) {
    if (!["rgb", "rgba", "hsl", "hsla"].includes(v.slice(0, open)) || !v.endsWith(")")) return false;
    const args = v.slice(open + 1, -1).split(/[ \t\r\n,/]+/).filter((t) => t);
    return args.length > 0 && args.every((t) => NUMBER.test(t));
  }
  return /^[A-Za-z]+$/.test(v);
}

/** The declarations of a <style> text (`[{ name, value }]`), or `null` if it leaves the grammar. */
export function parseIconStyle(css) {
  const decls = [];
  let s = trimStart(css);
  while (s) {
    if (!s.startsWith(":root")) return null;
    s = trimStart(s.slice(5));
    if (!s.startsWith("{")) return null;
    const end = s.indexOf("}");
    if (end < 0) return null;
    for (const part of s.slice(1, end).split(";")) {
      const d = trimWs(part);
      if (!d) continue;
      const colon = d.indexOf(":");
      if (colon < 0) return null;
      const name = trimEnd(d.slice(0, colon)), value = trimStart(d.slice(colon + 1));
      if (!/^--i3cm-[a-z0-9-]+$/.test(name) || !isCssColor(value)) return null;
      decls.push({ name, value });
    }
    s = trimStart(s.slice(end + 1));
  }
  return decls;
}

/** The issue of a colour attribute's value: `null`, or `[severity, description]`. */
function colorIssue(value) {
  const v = value.trim();
  if (COLOR_OK.test(v)) return null;
  const named = /^var\(\s*(--[A-Za-z0-9_-]+)\s*(?:,([^]*))?\)$/.exec(v);
  if (named) {
    if (!ICON_COLOR_NAMES.has(named[1]))
      return ["warning", `${named[1]} is no named icon colour (tools/typecat/icon-colors.json)`];
    return named[2] === undefined || !named[2].trim() ? null : colorIssue(named[2]);
  }
  if (isCssColor(v)) return ["info", "a free colour stays the same in every scheme: use currentColor or a named colour (var(--i3cm-…))"];
  return ["warning", "an icon takes its colour from the frame: use currentColor, none or a named colour (var(--i3cm-…))"];
}

// The functions an attribute value may call: references into the file, colours and transforms
// (image-set(), src() and the like could load a URL). The same list as the server's.
const FUNCTIONS = new Set(["url", "var", "rgb", "rgba", "hsl", "hsla", "matrix", "translate", "scale", "rotate", "skewx", "skewy"]);
const callsOnly = (v) => v.toLowerCase().split("(").slice(0, -1).every((f) => FUNCTIONS.has(/[a-z0-9-]*$/.exec(f)[0]));

/** The issues of one SVG text: `{ error_id, severity, description, params, line }`. */
export function checkSvg(text) {
  const issues = [];
  const lineAt = (i) => text.slice(0, i).split("\n").length;
  const add = (error_id, description, i, params = {}, severity = "error") =>
    issues.push({ error_id, severity, description, params, line: lineAt(i) });
  if (Buffer.byteLength(text, "utf8") > MAX_ICON_BYTES) {
    add("icon.too_large", `an icon has at most ${MAX_ICON_BYTES / 1024} KiB`, 0, { bytes: Buffer.byteLength(text, "utf8") });
    return issues;
  }
  const malformed = (i, what) => add("icon.element", `not a well-formed SVG: ${what}`, i, { element: "?" });
  const stack = [];
  let root = false, i = text.charCodeAt(0) === 0xfeff ? 1 : 0;
  while (i < text.length) {
    const lt = text.indexOf("<", i);
    const chunk = text.slice(i, lt < 0 ? text.length : lt);
    // text only in title and desc (inside an element refused already, it is not reported twice);
    // a style holds nothing but its text, checked when it closes
    const top = stack.at(-1);
    if (top === "style") {
      if (lt < 0) break;
      if (!text.startsWith("</style", lt) || chunk.includes("&")) {
        add("icon.style", "a style holds only :root rules of named colours, no entity, comment or element", lt, { element: "style" });
        return issues;
      }
      const decls = parseIconStyle(chunk);
      if (!decls) {
        add("icon.style", "a style holds only :root { --i3cm-<name>: <colour>; } rules: no other selector, url(), @, backslash or comment", i, { element: "style" });
        return issues;
      }
      for (const d of decls)
        if (!ICON_COLOR_NAMES.has(d.name))
          add("icon.color", `${d.name} is no named icon colour (tools/typecat/icon-colors.json)`, i, { element: "style", property: d.name, value: d.value }, "warning");
    } else if (chunk.trim() && !(top && (["title", "desc"].includes(top) || !ICON_ELEMENTS.has(top)))) {
      add("icon.element", "text belongs only into title and desc", i, { element: "#text" });
      return issues;
    }
    if (lt < 0) break;
    if (text.startsWith("<!--", lt)) {
      const end = text.indexOf("-->", lt + 4);
      if (end < 0) { malformed(lt, "unclosed comment"); return issues; }
      i = end + 3;
      continue;
    }
    if (text.startsWith("<?", lt)) {
      const end = text.indexOf("?>", lt + 2);
      if (end < 0 || root || !/^<\?xml\s/.test(text.slice(lt, end))) { malformed(lt, "processing instruction"); return issues; }
      // only UTF-8: another encoding would be read differently by the browser than checked here
      if (!/^<\?xml\s+version\s*=\s*("[^"]*"|'[^']*')(\s+encoding\s*=\s*("utf-8"|'utf-8'))?(\s+standalone\s*=\s*("yes"|"no"|'yes'|'no'))?\s*$/i.test(text.slice(lt, end))) {
        malformed(lt, "an XML declaration other than version, encoding UTF-8 and standalone"); return issues;
      }
      i = end + 2;
      continue;
    }
    if (text.startsWith("<!", lt)) {
      const what = text.startsWith("<![CDATA[", lt) ? "CDATA" : "!DOCTYPE";
      add("icon.element", `${what} is not allowed in an icon`, lt, { element: what });
      return issues;
    }
    if (text.startsWith("</", lt)) {
      const m = /^<\/([A-Za-z_][\w.:-]*)\s*>/.exec(text.slice(lt));
      if (!m || stack.pop() !== m[1]) { malformed(lt, "end tag does not match"); return issues; }
      i = lt + m[0].length;
      continue;
    }
    const m = /^<([A-Za-z_][\w.:-]*)/.exec(text.slice(lt));
    if (!m) { malformed(lt, "unexpected <"); return issues; }
    const name = m[1];
    if (!root && name !== "svg") { add("icon.element", "the root element of an icon is svg", lt, { element: name }); return issues; }
    if (root && !stack.length) { malformed(lt, "a second root element"); return issues; }
    root = true;
    if (!ICON_ELEMENTS.has(name)) add("icon.element", `element ${name} is not allowed in an icon`, lt, { element: name });
    let j = lt + m[0].length;
    const attr = /^\s+([A-Za-z_:][\w.:-]*)\s*=\s*(?:"([^"<]*)"|'([^'<]*)')/;
    for (;;) {
      const a = attr.exec(text.slice(j));
      if (!a) break;
      const an = a[1];
      const value = decodeEntities(a[2] ?? a[3]);
      const low = an.toLowerCase();
      if (value === null) {
        malformed(j, `an entity in attribute ${an}`);
        return issues;
      }
      if (low.startsWith("on") || low === "style" || !ICON_ATTRIBUTES.has(an))
        add("icon.attribute", `attribute ${an} is not allowed in an icon`, j, { element: name, attribute: an });
      // a refused attribute is reported once
      else if (an in NAMESPACES && value !== NAMESPACES[an])
        add("icon.external", `${an} names only ${NAMESPACES[an]}`, j, { element: name, attribute: an });
      else if ((low === "href" || low === "xlink:href") && !value.replace(/^[ \t\r\n\f]+/, "").startsWith("#"))
        add("icon.external", "an icon refers only to its own elements (#id)", j, { element: name, attribute: an });
      else if (/url\(\s*(?![\s#])/i.test(value) || /javascript:|data:/i.test(value) || value.includes("\\") || !callsOnly(value))
        add("icon.external", "an icon refers only to its own elements (url(#id))", j, { element: name, attribute: an });
      else if (COLOR_ATTRIBUTES.has(low)) {
        const c = colorIssue(value);
        if (c) add("icon.color", c[1], j, { element: name, attribute: an, value }, c[0]);
      }
      j += a[0].length;
    }
    const close = /^\s*(\/?)>/.exec(text.slice(j));
    if (!close) { malformed(j, `attributes of ${name}`); return issues; }
    if (!close[1]) stack.push(name);
    i = j + close[0].length;
  }
  if (!root) malformed(0, "no svg element");
  else if (stack.length) malformed(text.length, `${stack.at(-1)} is not closed`);
  return issues;
}

/** The icons of a module's UI directory: `{ icons: { file: svgText }, issues }`, issues with
 *  `file` (absolute) and `line`. Files with errors are left out of `icons`. */
export function readIcons(uiDir) {
  const dir = uiDir ? path.join(uiDir, "icons") : null;
  const icons = {}, issues = [];
  if (!dir || !fs.existsSync(dir)) return { icons, issues };
  for (const e of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))) {
    const file = path.join(dir, e.name);
    if (!e.isFile() || !/^[A-Za-z0-9][A-Za-z0-9_.-]*\.svg$/.test(e.name)) {
      issues.push({ severity: "error", source: "typecat", error_id: "icon.not_svg", description: "ui/icons/ holds only .svg files (names of letters, digits, -, _ and .)", params: { icon: e.name }, file, line: 1 });
      continue;
    }
    const text = fs.readFileSync(file, "utf8");
    const found = checkSvg(text).map((x) => ({ severity: x.severity, source: "typecat", error_id: x.error_id, description: x.description, params: { icon: e.name, ...x.params }, file, line: x.line }));
    issues.push(...found);
    if (!found.some((x) => x.severity === "error")) icons[e.name] = text;
  }
  return { icons, issues };
}

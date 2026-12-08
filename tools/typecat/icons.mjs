// Icons of a module (i3cm/ui/icons/*.svg): read, checked against an allowlist and carried in the
// catalog, so the kernel serves exactly what typecat checked (and checks once more). An icon shows
// next to data in the frame, as a mask in the colour of the text; it must not run code, load
// anything or carry its own colours (the frame decides the colour). Checks:
// - icon.not_svg     a file in ui/icons/ that is no .svg file (or a directory or a link)
// - icon.too_large   more than 32 KiB
// - icon.element     an element outside the allowlist (script, style, foreignObject, image, a,
//                    animations, text outside title/desc), a DOCTYPE or CDATA section, or a file
//                    that is no well-formed SVG with <svg> as its root
// - icon.attribute   an attribute outside the allowlist (event handlers, style)
// - icon.external    a reference out of the file (href other than #id, url() other than url(#id),
//                    entities decoded first; xmlns other than the SVG and XLink namespaces)
// - icon.color       (warning) a colour other than currentColor, none, inherit, transparent or
//                    url(#id)
import fs from "node:fs";
import path from "node:path";

export const MAX_ICON_BYTES = 32 * 1024;

export const ICON_ELEMENTS = new Set([
  "svg", "g", "path", "circle", "ellipse", "line", "polyline", "polygon", "rect", "title", "desc",
  "defs", "symbol", "use", "clipPath", "mask", "linearGradient", "radialGradient", "stop",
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
    // text only in title and desc (inside an element refused already, it is not reported twice)
    const top = stack.at(-1);
    if (chunk.trim() && !(top && (["title", "desc"].includes(top) || !ICON_ELEMENTS.has(top)))) {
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
      if (an in NAMESPACES && value !== NAMESPACES[an])
        add("icon.external", `${an} names only ${NAMESPACES[an]}`, j, { element: name, attribute: an });
      else if ((low === "href" || low === "xlink:href") && !value.trim().startsWith("#"))
        add("icon.external", "an icon refers only to its own elements (#id)", j, { element: name, attribute: an });
      else if (/url\(\s*(?!#)/i.test(value) || /javascript:|data:/i.test(value))
        add("icon.external", "an icon refers only to its own elements (url(#id))", j, { element: name, attribute: an });
      else if (COLOR_ATTRIBUTES.has(low) && !COLOR_OK.test(value.trim()))
        add("icon.color", "an icon takes its colour from the frame: use currentColor (or none)", j, { element: name, attribute: an, value }, "warning");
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

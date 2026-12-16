//! The server's own check of an icon before it serves it: the allowlist `typecat` applies
//! (tools/typecat/icons.mjs), so the promise that an icon runs nothing and loads nothing does not
//! depend on how the module was packed. An icon that fails is not served.
//!
//! A `<style>` element is allowed in one strict form only, so that it can declare the named
//! colours the frame replaces: `:root { --i3cm-<name>: <colour>; … }` rules and nothing else (no
//! other selector, at-rule, `url(`, function but `rgb`/`rgba`/`hsl`/`hsla` of numbers, backslash,
//! comment, entity or child element). Whether a name is on the list is typecat's concern (a
//! warning there); here only its characters are checked.

use quick_xml::events::Event;

/// Largest icon served (as typecat: 32 KiB).
pub const MAX_ICON_BYTES: usize = 32 * 1024;

const ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "path",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "rect",
    "title",
    "desc",
    "defs",
    "symbol",
    "use",
    "clipPath",
    "mask",
    "linearGradient",
    "radialGradient",
    "stop",
    "style",
];

const ATTRIBUTES: &[&str] = &[
    "xmlns",
    "xmlns:xlink",
    "version",
    "viewBox",
    "preserveAspectRatio",
    "width",
    "height",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "fx",
    "fy",
    "d",
    "points",
    "pathLength",
    "transform",
    "id",
    "class",
    "fill",
    "fill-rule",
    "fill-opacity",
    "stroke",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-opacity",
    "opacity",
    "color",
    "clip-path",
    "clip-rule",
    "clipPathUnits",
    "mask",
    "maskUnits",
    "maskContentUnits",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "href",
    "xlink:href",
    "vector-effect",
    "shape-rendering",
    "aria-hidden",
    "aria-label",
    "role",
    "focusable",
    "display",
    "visibility",
];

/// The functions an attribute value may call (lower case): references into the file, colours and
/// transforms.
const FUNCTIONS: &[&str] = &["url", "var", "rgb", "rgba", "hsl", "hsla", "matrix", "translate", "scale", "rotate", "skewx", "skewy"];

/// Whether the SVG text keeps to the allowlist: one `svg` root, allowed elements and attributes
/// only, no DOCTYPE, CDATA or processing instruction (but the XML declaration), text only in
/// `title` and `desc`, references only into the file (`#id`, `url(#id)`; entities decoded first),
/// a `style` only with text in the grammar of [`style_is_safe`].
pub fn icon_is_safe(text: &str) -> bool {
    if text.len() > MAX_ICON_BYTES {
        return false;
    }
    let mut r = quick_xml::Reader::from_str(text.strip_prefix('\u{feff}').unwrap_or(text));
    let mut stack: Vec<String> = vec![];
    let mut root = false;
    let mut css = String::new();
    loop {
        let Ok(ev) = r.read_event() else { return false };
        let in_style = stack.last().is_some_and(|n| n == "style");
        match ev {
            // a style holds nothing but its text
            Event::Start(_) | Event::Empty(_) | Event::Comment(_) | Event::GeneralRef(_) if in_style => return false,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if (!root && name != "svg") || (root && stack.is_empty()) || !ELEMENTS.contains(&name.as_str()) {
                    return false;
                }
                root = true;
                for a in e.attributes() {
                    let Ok(a) = a else { return false };
                    let key = String::from_utf8_lossy(a.key.as_ref()).to_string();
                    if !ATTRIBUTES.contains(&key.as_str()) {
                        return false;
                    }
                    let Ok(v) = a.unescape_value() else { return false };
                    if !value_is_local(&key, &v) {
                        return false;
                    }
                }
                if matches!(ev, Event::Start(_)) {
                    stack.push(name);
                }
            }
            Event::End(_) => {
                if stack.pop().is_some_and(|n| n == "style") && !style_is_safe(&std::mem::take(&mut css)) {
                    return false;
                }
            }
            Event::Text(t) if in_style => {
                let Ok(t) = std::str::from_utf8(&t) else { return false };
                css.push_str(t);
            }
            Event::Text(t) => {
                let inside = stack.last().map(String::as_str);
                if !matches!(inside, Some("title") | Some("desc")) && !t.iter().all(u8::is_ascii_whitespace) {
                    return false;
                }
            }
            Event::GeneralRef(_) => {
                if !matches!(stack.last().map(String::as_str), Some("title") | Some("desc")) {
                    return false;
                }
            }
            Event::Comment(_) => {}
            // the XML declaration only for UTF-8: another encoding would be read differently by
            // the browser than checked here
            Event::Decl(ref d) if !root => match d.encoding() {
                None => {}
                Some(Ok(e)) if e.eq_ignore_ascii_case(b"utf-8") => {}
                _ => return false,
            },
            Event::Eof => return root && stack.is_empty(),
            _ => return false,
        }
    }
}

/// A value refers only to elements of the same file.
fn value_is_local(key: &str, v: &str) -> bool {
    let low = v.to_ascii_lowercase();
    if key == "xmlns" {
        return v == "http://www.w3.org/2000/svg";
    }
    if key == "xmlns:xlink" {
        return v == "http://www.w3.org/1999/xlink";
    }
    if key == "href" || key == "xlink:href" {
        return v.trim_start_matches(|c: char| c.is_ascii_whitespace()).starts_with('#');
    }
    // a CSS escape (`\75rl(`) would hide a url( from the check below; no attribute needs one
    if v.contains('\\') || low.contains("javascript:") || low.contains("data:") {
        return false;
    }
    // a function only of those icons need (image-set(), src() and the like could load a URL)
    let mut fns = low.split('(');
    fns.next_back();
    for f in fns {
        let name = f.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next().unwrap_or("");
        if !FUNCTIONS.contains(&name) {
            return false;
        }
    }
    // every url( must be url(#…)
    let mut rest = low.as_str();
    while let Some(i) = rest.find("url(") {
        rest = &rest[i + 4..];
        if !rest.trim_start().starts_with('#') {
            return false;
        }
    }
    true
}

/// Whitespace of the style grammar.
fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// The text of a `style` element consists only of `:root { --i3cm-<name>: <colour>; … }` rules
/// (`<name>` of `a`-`z`, `0`-`9` and `-`; the colour as in [`color_is_safe`]), separated by
/// whitespace. Anything else (another selector, `@`, `url(`, `\`, `/*`, `!important`, a `{`
/// inside a rule) leaves the grammar. typecat applies the same grammar (`parseIconStyle`).
pub fn style_is_safe(css: &str) -> bool {
    let mut s = css.trim_start_matches(is_ws);
    while !s.is_empty() {
        let Some(rest) = s.strip_prefix(":root") else { return false };
        let Some(rest) = rest.trim_start_matches(is_ws).strip_prefix('{') else { return false };
        let Some(end) = rest.find('}') else { return false };
        for decl in rest[..end].split(';').map(|d| d.trim_matches(is_ws)).filter(|d| !d.is_empty()) {
            let Some((name, value)) = decl.split_once(':') else { return false };
            let Some(name) = name.trim_end_matches(is_ws).strip_prefix("--i3cm-") else { return false };
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                || !color_is_safe(value.trim_start_matches(is_ws))
            {
                return false;
            }
        }
        s = rest[end + 1..].trim_start_matches(is_ws);
    }
    true
}

/// A colour of the style grammar: `#` and 3, 4, 6 or 8 hex digits; `rgb`, `rgba`, `hsl` or `hsla`
/// of numbers (optionally with `%` or `deg`) separated by whitespace, `,` or `/`; or a keyword of
/// ASCII letters (`red`, `transparent`, `currentColor`).
fn color_is_safe(v: &str) -> bool {
    if let Some(hex) = v.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some((f, args)) = v.split_once('(') {
        let Some(args) = args.strip_suffix(')') else { return false };
        let mut n = 0;
        for t in args.split(|c| is_ws(c) || c == ',' || c == '/').filter(|t| !t.is_empty()) {
            if !number_is_safe(t) {
                return false;
            }
            n += 1;
        }
        return matches!(f, "rgb" | "rgba" | "hsl" | "hsla") && n > 0;
    }
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphabetic())
}

/// A number of a colour function: optional sign, digits with at most one `.`, optional `%`/`deg`.
fn number_is_safe(t: &str) -> bool {
    let t = t.strip_suffix('%').or_else(|| t.strip_suffix("deg")).unwrap_or(t);
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    let (int, frac) = t.split_once('.').unwrap_or((t, ""));
    !(int.is_empty() && frac.is_empty()) && int.bytes().all(|b| b.is_ascii_digit()) && frac.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{icon_is_safe, style_is_safe};

    #[test]
    fn allowlist() {
        let ok = r##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><title>A &amp; B</title><defs><linearGradient id="g"/></defs><path d="M1 1h2" fill="url(#g)" stroke="currentColor"/></svg>"##;
        assert!(icon_is_safe(ok));
        assert!(icon_is_safe(r##"<?xml version="1.0" encoding="UTF-8"?><svg/>"##));
        assert!(icon_is_safe(
            r##"<svg><g transform="translate(1 2) rotate(45) scale(2) skewX(3) matrix(1 0 0 1 0 0)"><rect width="1" height="1" fill="url( #g)" stroke="rgb(1,2,3)" mask="url(#m)"/></g></svg>"##
        ));
        for bad in [
            r##"<svg><script>alert(1)</script></svg>"##,
            r##"<svg onload="alert(1)"/>"##,
            r##"<svg style="fill:red"/>"##,
            r##"<svg><image href="https://x.example/a.png"/></svg>"##,
            r##"<svg><use href="https://x.example/a.svg#b"/></svg>"##,
            r##"<svg><path fill="url(https://x.example/a.svg#b)"/></svg>"##,
            r##"<svg><path fill="u&#114;l(https://x.example/a.svg#b)"/></svg>"##,
            r##"<svg><path mask="&#x75;rl(//x.example/a#b)"/></svg>"##,
            r##"<svg xmlns="http://www.w3.org/1999/xhtml"/>"##,
            r##"<!DOCTYPE svg [<!ENTITY a "b">]><svg/>"##,
            r##"<svg><![CDATA[x]]></svg>"##,
            r##"<svg>text</svg>"##,
            r##"<g/>"##,
            r##"<svg/><svg/>"##,
            r##"<svg><g></svg>"##,
            r##"<svg><a href="#x"/></svg>"##,
            r##"<svg><path d="M0 0" fill="\75rl(https://x.example/a.svg#p)"/></svg>"##,
            r##"<svg><path d="M0 0" clip-path="u\72l(//x.example/a#c)"/></svg>"##,
            r##"<svg><path d="M0 0" fill="var(--i3cm-a, \75rl(https://x.example/a))"/></svg>"##,
            r##"<svg><path d="M0 0" fill="&#92;75rl(https://x.example/a)"/></svg>"##,
            r##"<?xml version="1.0" encoding="ibm037"?><svg/>"##,
            r##"<?xml version="1.0" encoding="UTF-16"?><svg/>"##,
            r##"<?xml version="1.0" encoding=ibm037?><svg/>"##,
            r##"<svg><rect width="1" height="1" mask="image-set('https://x.example/a.png' 1x)"/></svg>"##,
            r##"<svg><rect width="1" height="1" mask="-webkit-image-set(&quot;https://x.example/a.png&quot;)"/></svg>"##,
            r##"<svg><rect width="1" height="1" clip-path="src('https://x.example/a')"/></svg>"##,
            r##"<svg><use href="&#xa0;#x"/></svg>"##,
        ] {
            assert!(!icon_is_safe(bad), "{bad}");
        }
    }

    fn svg(style: &str) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><style>{style}</style><path d="M1 1h2" fill="var(--i3cm-scheme-03)" stroke="var(--i3cm-scheme-04, #2ecc71)"/></svg>"##
        )
    }

    #[test]
    fn named_colours_in_style() {
        for ok in [
            ":root{--i3cm-scheme-03:#3498db}",
            ":root { --i3cm-scheme-03: #3498db; --i3cm-scheme-04: #2ecc71; }",
            "\n  :root {\n    --i3cm-scheme-00: rgb(52, 152, 219);\n    --i3cm-scheme-01: rgba(52 152 219 / 50%);\n  }\n",
            ":root{--i3cm-a:hsl(200deg 50% 50%);--i3cm-b:hsla(200,50%,50%,.5);--i3cm-c:red;--i3cm-d:#fff;--i3cm-e:#ffff;--i3cm-f:#3498db80}",
            ":root{--i3cm-not-on-the-list:currentColor} :root{}",
            "",
            "  ",
        ] {
            assert!(style_is_safe(ok), "{ok}");
            assert!(icon_is_safe(&svg(ok)), "{ok}");
        }
        assert!(icon_is_safe(r##"<svg><style/><path d="M0 0"/></svg>"##));
        for bad in [
            ":root{--i3cm-a:url(https://x.example/a)}",
            ":root{--i3cm-a:red}@import url(https://x.example/a.css);",
            "@import 'https://x.example/a.css';",
            "@font-face{src:url(//x.example/f)}",
            "path{fill:red}",
            "*{--i3cm-a:red}",
            ":root,path{--i3cm-a:red}",
            ":root path{--i3cm-a:red}",
            ":root{fill:red}",
            ":root{--other:red}",
            ":root{--i3cm-:red}",
            ":root{--i3cm-A:red}",
            ":root{--i3cm-a:r\\65 d}",
            ":root{--i3cm-a:red}\\3a root{}",
            ":root{--i3cm-a:red}/* x */",
            ":root{--i3cm-a:/**/red}",
            ":root{--i3cm-a:expression(alert(1))}",
            ":root{--i3cm-a:image-set(\"https://x.example/a\" 1x)}",
            ":root{--i3cm-a:rgb(1,2,url(x))}",
            ":root{--i3cm-a:rgb()}",
            ":root{--i3cm-a:rgb(1e3,2,3)}",
            ":root{--i3cm-a:var(--x)}",
            ":root{--i3cm-a:red !important}",
            ":root{--i3cm-a:#12}",
            ":root{--i3cm-a:#ggg}",
            ":root{--i3cm-a:red;{}}",
            ":root{--i3cm-a:red",
            ":root{--i3cm-a}",
            ":root{--i3cm-a:}",
            ":root{--i3cm-a:\u{a0}red}",
        ] {
            assert!(!style_is_safe(bad), "{bad}");
            assert!(!icon_is_safe(&svg(bad)), "{bad}");
        }
        // entities, comments, CDATA and elements inside a style
        for bad in [
            r##"<svg><style>:root{--i3cm-a:&#114;ed}</style></svg>"##,
            r##"<svg><style>&#64;import url(//x.example/a.css);</style></svg>"##,
            r##"<svg><style>:root{--i3cm-a:red}<!-- x --></style></svg>"##,
            r##"<svg><style><![CDATA[:root{--i3cm-a:red}]]></style></svg>"##,
            r##"<svg><style><g/></style></svg>"##,
            r##"<svg><style media="print">:root{--i3cm-a:red}</style></svg>"##,
            r##"<svg><style>:root{--i3cm-a:red}</svg>"##,
        ] {
            assert!(!icon_is_safe(bad), "{bad}");
        }
        // case, prefixes, whitespace in the end tag, several styles, a style in defs
        assert!(icon_is_safe(r##"<svg><defs><style>:root{--i3cm-a:red}</style ></defs><style>:root{--i3cm-b:blue}</style></svg>"##));
        assert!(!icon_is_safe(r##"<svg><STYLE>:root{--i3cm-a:red}</STYLE></svg>"##));
        assert!(!icon_is_safe(r##"<svg xmlns:svg="http://www.w3.org/2000/svg"><svg:style>:root{--i3cm-a:red}</svg:style></svg>"##));
        // var() in colour attributes is fine; style attributes stay refused
        assert!(icon_is_safe(r##"<svg><path d="M0 0" fill="var(--i3cm-scheme-00, red)"/></svg>"##));
        assert!(!icon_is_safe(r##"<svg><path d="M0 0" style="fill:var(--i3cm-scheme-00)"/></svg>"##));
    }
}

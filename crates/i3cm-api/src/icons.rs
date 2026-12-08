//! The server's own check of an icon before it serves it: the allowlist `typecat` applies
//! (tools/typecat/icons.mjs), so the promise that an icon runs nothing and loads nothing does not
//! depend on how the module was packed. An icon that fails is not served.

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

/// Whether the SVG text keeps to the allowlist: one `svg` root, allowed elements and attributes
/// only, no DOCTYPE, CDATA or processing instruction (but the XML declaration), text only in
/// `title` and `desc`, references only into the file (`#id`, `url(#id)`; entities decoded first).
pub fn icon_is_safe(text: &str) -> bool {
    if text.len() > MAX_ICON_BYTES {
        return false;
    }
    let mut r = quick_xml::Reader::from_str(text.strip_prefix('\u{feff}').unwrap_or(text));
    let mut stack: Vec<String> = vec![];
    let mut root = false;
    loop {
        let Ok(ev) = r.read_event() else { return false };
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if (!root && name != "svg")
                    || (root && stack.is_empty())
                    || !ELEMENTS.contains(&name.as_str())
                {
                    return false;
                }
                root = true;
                for a in e.attributes() {
                    let Ok(a) = a else { return false };
                    let key = String::from_utf8_lossy(a.key.as_ref()).to_string();
                    if !ATTRIBUTES.contains(&key.as_str()) {
                        return false;
                    }
                    let Ok(v) = a.unescape_value() else {
                        return false;
                    };
                    if !value_is_local(&key, &v) {
                        return false;
                    }
                }
                if matches!(ev, Event::Start(_)) {
                    stack.push(name);
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Text(t) => {
                let inside = stack.last().map(String::as_str);
                if !matches!(inside, Some("title") | Some("desc"))
                    && !t.iter().all(u8::is_ascii_whitespace)
                {
                    return false;
                }
            }
            Event::GeneralRef(_) => {
                if !matches!(
                    stack.last().map(String::as_str),
                    Some("title") | Some("desc")
                ) {
                    return false;
                }
            }
            Event::Comment(_) => {}
            Event::Decl(_) if !root => {}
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
        return v.trim().starts_with('#');
    }
    if low.contains("javascript:") || low.contains("data:") {
        return false;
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

#[cfg(test)]
mod tests {
    use super::icon_is_safe;

    #[test]
    fn allowlist() {
        let ok = r##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><title>A &amp; B</title><defs><linearGradient id="g"/></defs><path d="M1 1h2" fill="url(#g)" stroke="currentColor"/></svg>"##;
        assert!(icon_is_safe(ok));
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
        ] {
            assert!(!icon_is_safe(bad), "{bad}");
        }
    }
}

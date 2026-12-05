//! The render pipeline: body and letterhead to an HTML part, a text part and inline images.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use lol_html::html_content::ContentType;
use lol_html::{
    ElementContentHandlers, LocalHandlerTypes, RewriteStrSettings,
    Selector, doc_comments, doctype, element, rewrite_str, text,
};
use minijinja::Value;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::fill::{fill, has_content_slot, normalize_newlines};
use super::{Assets, Data, Error, html_to_text, is_remote};
use crate::markdown::{link_allowed, markdown_to_html, markdown_to_text};
use crate::template::{Target, escape_html};

type Result<T> = std::result::Result<T, Error>;

macro_rules! bail {
    ($($t:tt)*) => { return Err(Error(format!($($t)*))) };
}

/// The format of a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "lowercase"))]
pub enum Format {
    Md,
    Html,
    Txt,
}

impl Format {
    /// From a file name or a name of its own (`md`, `markdown`, `html`, `htm`, `txt`, `text`).
    pub fn detect(name: &str) -> Result<Format> {
        let s = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match s.as_str() {
            "md" | "markdown" => Ok(Format::Md),
            "html" | "htm" => Ok(Format::Html),
            "txt" | "text" => Ok(Format::Txt),
            other => bail!("cannot tell the body format from `{other}`; use md, html or txt"),
        }
    }
}

/// What happens to images.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "lowercase"))]
pub enum Images {
    /// Images and stylesheets are assets; images are embedded as `cid:` parts (default).
    #[default]
    Embed,
    /// Images stay links to absolute URLs; nothing is embedded.
    Link,
}

/// The frame a mail is put into (Briefpapier): `layout.html` and optionally `layout.txt`, both
/// templates with `{{ content }}`; they may also use values of the data (`{{ sender.name }}`).
/// Stylesheets, images and fonts they name are [`Assets`](super::Assets).
#[derive(Clone, Debug)]
pub struct Letterhead {
    pub html: String,
    pub txt: Option<String>,
}

impl Letterhead {
    pub fn new(html: &str, txt: Option<&str>) -> Result<Self> {
        let html = normalize_newlines(html);
        let txt = txt.map(normalize_newlines);
        if !has_content_slot(&html) {
            bail!("letterhead layout.html lacks {{{{ content }}}}");
        }
        if txt.as_deref().is_some_and(|t| !has_content_slot(t)) {
            bail!("letterhead layout.txt lacks {{{{ content }}}}");
        }
        Ok(Self { html, txt })
    }
}

/// The content of a mail: a body in a format, optionally framed by a letterhead.
#[derive(Clone, Debug)]
pub struct Body {
    pub format: Format,
    pub source: String,
    /// An own plain-text version instead of the derived one.
    pub text: Option<String>,
    /// Whether `source` and `text` are templates filled from the data (mail merge); `false`
    /// (default) takes them literally. A letterhead and a preheader are always templates. A
    /// value the data lacks is an error.
    pub placeholders: bool,
    /// Hidden preview text at the top of the HTML part (a template).
    pub preheader: Option<String>,
    pub letterhead: Option<Letterhead>,
    pub images: Images,
    /// Only a plain-text part, no HTML.
    pub text_only: bool,
    /// Line width of a text part derived from HTML.
    pub text_width: usize,
}

impl Body {
    pub fn new(format: Format, source: &str) -> Self {
        Self {
            format,
            source: normalize_newlines(source),
            text: None,
            placeholders: false,
            preheader: None,
            letterhead: None,
            images: Images::Embed,
            text_only: false,
            text_width: 78,
        }
    }

    /// The names the body takes from the data at the top level, sorted; `content` (the slot of
    /// the letterhead) is not among them.
    pub fn fields(&self) -> Result<Vec<String>> {
        let mut v = Vec::new();
        let mut add = |s: &str, what: &str| -> Result<()> {
            v.extend(super::variables(s).map_err(|e| Error(format!("{what}: {e}")))?);
            Ok(())
        };
        if self.placeholders {
            add(&self.source, "body")?;
            if let Some(t) = &self.text {
                add(t, "text")?;
            }
        }
        if let Some(p) = &self.preheader {
            add(p, "preheader")?;
        }
        if let Some(l) = &self.letterhead {
            add(&l.html, "layout.html")?;
            if let Some(t) = &l.txt {
                add(t, "layout.txt")?;
            }
        }
        v.retain(|f| f != "content");
        v.sort();
        v.dedup();
        Ok(v)
    }
}

/// An image embedded in the HTML part, referenced as `cid:<cid>`.
#[derive(Clone, Debug)]
pub struct InlineImage {
    pub cid: String,
    pub filename: String,
    pub bytes: Vec<u8>,
    pub media_type: String,
}

/// The parts of one mail, ready for [`build`](super::build).
#[derive(Clone, Debug)]
pub struct Parts {
    /// The HTML part; `None` for a plain-text mail.
    pub html: Option<String>,
    pub text: String,
    /// Images in the order of first use; each once.
    pub images: Vec<InlineImage>,
    /// Things worth telling the author (removed scripts, missing alt texts, a large HTML part).
    pub warnings: Vec<String>,
}

/// Plain text as HTML: escaped, blank line = paragraph, line break = `<br>`, URLs and mail
/// addresses as links.
pub fn text_to_html(text: &str) -> String {
    let mut out = String::new();
    for para in text.split("\n\n") {
        let para = para.trim_matches('\n');
        if para.trim().is_empty() {
            continue;
        }
        out.push_str("<p>");
        for (i, line) in para.lines().enumerate() {
            if i > 0 {
                out.push_str("<br>\n");
            }
            out.push_str(&linkify(line));
        }
        out.push_str("</p>\n");
    }
    out
}

/// A plain address `local@domain.tld`, as far as a link is concerned.
fn looks_like_address(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else { return false };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && s.chars().all(|c| c.is_alphanumeric() || "@.-_+".contains(c))
}

fn linkify(line: &str) -> String {
    let mut out = String::new();
    for (i, word) in line.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let core = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '“', '"']);
        let tail = &word[core.len()..];
        let lower = core.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let _ = write!(out, "<a href=\"{0}\">{0}</a>{1}", escape_html(core), escape_html(tail));
        } else if looks_like_address(core) {
            let _ = write!(out, "<a href=\"mailto:{0}\">{0}</a>{1}", escape_html(core), escape_html(tail));
        } else {
            out.push_str(&escape_html(word));
        }
    }
    out
}

/// html2text marks headings with `#`; underline them instead.
pub(crate) fn underline_headings(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let hashes = line.chars().take_while(|&c| c == '#').count();
        match line.get(hashes..) {
            Some(rest) if hashes > 0 && rest.starts_with(' ') => {
                let title = rest.trim();
                out.push_str(title);
                out.push('\n');
                let ch = if hashes == 1 { "=" } else { "-" };
                out.push_str(&ch.repeat(title.chars().count()));
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

type Handler<'h, 's> = (Cow<'s, Selector>, ElementContentHandlers<'h, LocalHandlerTypes>);

fn settings<'h, 's>(handlers: Vec<Handler<'h, 's>>) -> RewriteStrSettings<'h, 's> {
    handlers
        .into_iter()
        .fold(RewriteStrSettings::new(), |s, h| s.append_element_content_handler(h))
}

fn rewrite_err(e: lol_html::errors::RewritingError) -> Error {
    Error(format!("HTML: {e}"))
}

/// The content of an HTML document's body, and its head's `<style>` blocks and stylesheet links
/// as markup to put into the letterhead's head.
fn split_document(html: &str) -> Result<(String, String)> {
    let styles = RefCell::new(Vec::<String>::new());
    let links = RefCell::new(Vec::<String>::new());
    // pass 1: collect the head extras
    rewrite_str(
        html,
        settings(vec![
            element!("head style", |_| {
                styles.borrow_mut().push(String::new());
                Ok(())
            }),
            text!("head style", |t| {
                if let Some(last) = styles.borrow_mut().last_mut() {
                    last.push_str(t.as_str());
                }
                Ok(())
            }),
            element!("head link[rel~=stylesheet][href]", |el| {
                links.borrow_mut().push(el.get_attribute("href").unwrap_or_default());
                Ok(())
            }),
        ]),
    )
    .map_err(rewrite_err)?;
    let mut head = String::new();
    for s in styles.into_inner() {
        let _ = writeln!(head, "<style>{s}</style>");
    }
    for l in links.into_inner() {
        let _ = writeln!(head, "<link rel=\"stylesheet\" href=\"{}\">", escape_html(&l));
    }
    // pass 2: only what is inside body
    let body = rewrite_str(
        html,
        settings(vec![
            element!("head", |el| {
                el.remove();
                Ok(())
            }),
            element!("html", |el| {
                el.remove_and_keep_content();
                Ok(())
            }),
            element!("body", |el| {
                el.remove_and_keep_content();
                Ok(())
            }),
        ])
        .append_document_content_handler(doctype!(|d| {
            d.remove();
            Ok(())
        }))
        .append_document_content_handler(doc_comments!(|c| {
            c.remove();
            Ok(())
        })),
    )
    .map_err(rewrite_err)?;
    Ok((body.trim().to_string(), head.trim_end().to_string()))
}

fn inject_head(doc: &str, extra: &str) -> String {
    if extra.is_empty() {
        return doc.to_string();
    }
    match doc.to_ascii_lowercase().find("</head>") {
        Some(i) => format!("{}{}\n{}", &doc[..i], extra, &doc[i..]),
        None => format!("{extra}\n{doc}"),
    }
}

/// Remove `@import` rules and `@font-face` blocks (web fonts are not embedded).
fn strip_font_rules(css: &str) -> (String, bool) {
    // ASCII lowercasing keeps byte offsets, so one lowercase copy serves the whole scan; the next
    // position of each token is searched again only once the scan has passed it (linear)
    let lower = css.to_ascii_lowercase();
    let find = |token: &str, from: usize| lower[from..].find(token).map(|i| from + i);
    let mut out = String::new();
    let mut removed = false;
    let mut pos = 0;
    let (mut face, mut import) = (find("@font-face", 0), find("@import", 0));
    loop {
        if face.is_some_and(|f| f < pos) {
            face = find("@font-face", pos);
        }
        if import.is_some_and(|i| i < pos) {
            import = find("@import", pos);
        }
        let Some(i) = [face, import].into_iter().flatten().min() else {
            out.push_str(&css[pos..]);
            break;
        };
        out.push_str(&css[pos..i]);
        removed = true;
        let end = if Some(i) == import {
            css[i..].find(';').map(|e| i + e + 1)
        } else {
            css[i..].find('{').and_then(|o| css[i + o..].find('}').map(|e| i + o + e + 1))
        };
        pos = end.unwrap_or(css.len()).max(i + 1);
    }
    (out, removed)
}

fn is_svg(bytes: &[u8], media_type: Option<&str>, name: &str) -> bool {
    let path = name.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    media_type.is_some_and(|c| c.contains("svg"))
        || path.ends_with(".svg")
        || String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase().contains("<svg")
}

/// Pixels an SVG may be rasterized to (twice its display size), one and all of a mail.
const MAX_SVG_PIXELS: u64 = 40_000_000;
const MAX_SVG_PIXELS_TOTAL: u64 = 80_000_000;
/// Different images (source and size) of one mail.
const MAX_IMAGES: usize = 100;
/// Elements an HTML document may nest; deeper documents are refused before the steps that walk
/// the tree.
pub(crate) const MAX_HTML_DEPTH: usize = 200;

/// Elements removed with their content: active content, forms, and the foreign and
/// raw-text containers (`svg`, `math`, `noscript`, `template`) whose parsing differs between the
/// parser here and a mail client's (the ground of mutation XSS). Inline SVG does not show in
/// most mail clients anyway; an SVG image belongs in an asset.
const ACTIVE: &str = "script, iframe, frame, frameset, object, embed, applet, form, input, button, select, textarea, base, meta[http-equiv], svg, math, noscript, template, xmp, plaintext, noembed, noframes";

/// Attributes holding a URL a client may follow or load; one with a dangerous target is removed.
const URL_ATTRS: &[&str] = &[
    "href", "src", "action", "formaction", "poster", "background", "cite", "data", "codebase", "longdesc", "lowsrc", "dynsrc", "usemap", "profile", "manifest", "icon", "srcset", "ping",
];

/// URL attributes a client loads without a click (outside `<img>`, which is handled itself).
const LOADED_ATTRS: &[&str] = &["src", "poster", "background", "data", "srcset", "dynsrc", "lowsrc", "icon"];

/// The character references of an attribute value decoded: numeric ones and the named ones that
/// stand for ASCII punctuation or blanks (no named reference stands for an ASCII letter).
pub(crate) fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.char_indices().find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '#')).map(|(j, _)| j).unwrap_or(rest.len());
        let name = &rest[..end];
        let decoded = if let Some(num) = name.strip_prefix('#') {
            let v = match num.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => num.parse::<u32>().ok(),
            };
            v.map(|v| char::from_u32(v).unwrap_or('\u{fffd}'))
        } else {
            match name.to_ascii_lowercase().as_str() {
                "colon" => Some(':'),
                "tab" => Some('\t'),
                "newline" => Some('\n'),
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "sol" => Some('/'),
                "period" => Some('.'),
                "lpar" => Some('('),
                "rpar" => Some(')'),
                "comma" => Some(','),
                "semi" => Some(';'),
                "excl" => Some('!'),
                "num" => Some('#'),
                "percnt" => Some('%'),
                "equals" => Some('='),
                "quest" => Some('?'),
                "commat" => Some('@'),
                "bsol" => Some('\\'),
                _ => None,
            }
        };
        match decoded {
            Some(c) if !name.is_empty() => {
                out.push(c);
                rest = &rest[end..];
                rest = rest.strip_prefix(';').unwrap_or(rest);
            }
            _ => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

/// The first remote target of `url(…)` or `@import` in CSS (escapes `\` read as the character).
fn remote_in_css(css: &str) -> Option<String> {
    let css: String = {
        // CSS escapes: `\68 ttp` and `\h` are `h`
        let mut out = String::new();
        let mut it = css.chars().peekable();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            let mut hex = String::new();
            while hex.len() < 6 && it.peek().is_some_and(char::is_ascii_hexdigit) {
                hex.push(it.next().unwrap_or('0'));
            }
            if hex.is_empty() {
                if let Some(n) = it.next() {
                    out.push(n);
                }
            } else {
                out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
                if it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
            }
        }
        out
    };
    let lower = css.to_ascii_lowercase();
    let mut targets = Vec::new();
    for (i, _) in lower.match_indices("url(") {
        let rest = &css[i + 4..];
        let end = rest.find(')').unwrap_or(rest.len());
        targets.push(rest[..end].trim().trim_matches(['"', '\'']).trim().to_string());
    }
    // every quoted string too: `@import "…"`, `image-set("…")`, `src("…")`
    let mut rest = css.as_str();
    while let Some(i) = rest.find(['"', '\'']) {
        let q = &rest[i..i + 1];
        let inner = &rest[i + 1..];
        let end = inner.find(q).unwrap_or(inner.len());
        targets.push(inner[..end].trim().to_string());
        rest = inner.get(end + 1..).unwrap_or("");
    }
    targets.into_iter().find(|t| is_remote(t))
}

/// SVG to PNG at twice the display size; returns PNG and display size.
fn rasterize_svg(
    bytes: &[u8],
    width: Option<u32>,
    height: Option<u32>,
    fonts: &Arc<resvg::usvg::fontdb::Database>,
    pixels: &mut u64,
) -> Result<(Vec<u8>, u32, u32)> {
    // images inside the SVG only as data: URLs; a path would be read from the file system
    let image_href_resolver = resvg::usvg::ImageHrefResolver {
        resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(),
        resolve_string: Box::new(|_, _| None),
    };
    let opt = resvg::usvg::Options { fontdb: fonts.clone(), resources_dir: None, image_href_resolver, ..Default::default() };
    let tree = resvg::usvg::Tree::from_data(bytes, &opt).map_err(|e| Error(format!("invalid SVG: {e}")))?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    let (dw, dh) = match (width, height) {
        (Some(w), Some(h)) => (w as f32, h as f32),
        (Some(w), None) => (w as f32, w as f32 * sh / sw),
        (None, Some(h)) => (h as f32 * sw / sh, h as f32),
        (None, None) => (sw, sh),
    };
    let pw = (dw * 2.0).round().max(1.0) as u32;
    let ph = (dh * 2.0).round().max(1.0) as u32;
    if u64::from(pw) * u64::from(ph) > MAX_SVG_PIXELS {
        bail!("SVG too large to rasterize ({pw}×{ph} pixels)");
    }
    *pixels += u64::from(pw) * u64::from(ph);
    if *pixels > MAX_SVG_PIXELS_TOTAL {
        bail!("the SVG images of the mail need more than {MAX_SVG_PIXELS_TOTAL} pixels together");
    }
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or_else(|| Error("SVG too large".into()))?;
    let t = resvg::tiny_skia::Transform::from_scale(pw as f32 / sw, ph as f32 / sh);
    resvg::render(&tree, t, &mut pixmap.as_mut());
    let png = pixmap.encode_png().map_err(|e| Error(format!("PNG encoding: {e}")))?;
    Ok((png, dw.round() as u32, dh.round() as u32))
}

fn data_uri(src: &str) -> Option<(Vec<u8>, String)> {
    let rest = src.get(..5).filter(|p| p.eq_ignore_ascii_case("data:")).map(|_| &src[5..])?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").to_ascii_lowercase();
    if meta.to_ascii_lowercase().ends_with(";base64") {
        Some((base64_decode(data)?, mime))
    } else {
        Some((data.as_bytes().to_vec(), mime))
    }
}

/// Minimal base64 decoder for `data:` URIs.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn load_image(
    src: &str,
    w: Option<u32>,
    h: Option<u32>,
    n: usize,
    assets: &Assets,
    fonts: &Arc<resvg::usvg::fontdb::Database>,
    pixels: &mut u64,
) -> Result<(InlineImage, u32, u32)> {
    let (bytes, ct) = match data_uri(src) {
        Some((b, m)) => (b, Some(m)),
        None => {
            if is_remote(src) {
                bail!("is a remote reference; add the image as an asset or use images as links");
            }
            let a = assets.get(src).ok_or_else(|| Error("is not among the assets".into()))?;
            (a.bytes.clone(), a.media_type.clone())
        }
    };
    if is_svg(&bytes, ct.as_deref(), src) {
        let (png, dw, dh) = rasterize_svg(&bytes, w, h, fonts, pixels)?;
        let img = InlineImage {
            cid: format!("img{n}"),
            filename: format!("image{n}.png"),
            bytes: png,
            media_type: "image/png".into(),
        };
        return Ok((img, dw, dh));
    }
    let size = imagesize::blob_size(&bytes).map_err(|_| Error("not an image".into()))?;
    let mime = match imagesize::image_type(&bytes) {
        Ok(imagesize::ImageType::Png) => "image/png",
        Ok(imagesize::ImageType::Jpeg) => "image/jpeg",
        Ok(imagesize::ImageType::Gif) => "image/gif",
        Ok(imagesize::ImageType::Webp) => "image/webp",
        _ => bail!("unsupported image type (PNG, JPEG, GIF, WebP or SVG)"),
    };
    let ext = if mime == "image/jpeg" { "jpg" } else { &mime[6..] };
    let (iw, ih) = (size.width as u32, size.height as u32);
    let scale = |a: u32, num: u32, den: u32| u32::try_from(u64::from(a) * u64::from(num) / u64::from(den.max(1))).unwrap_or(u32::MAX);
    let (dw, dh) = match (w, h) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, scale(a, ih, iw)),
        (None, Some(b)) => (scale(b, iw, ih), b),
        (None, None) => (iw, ih),
    };
    let img = InlineImage { cid: format!("img{n}"), filename: format!("image{n}.{ext}"), bytes, media_type: mime.into() };
    Ok((img, dw, dh))
}

fn px(v: Option<String>) -> Option<u32> {
    v.and_then(|v| v.trim().trim_end_matches("px").parse::<u32>().ok())
}

fn font_db(assets: &Assets) -> Arc<resvg::usvg::fontdb::Database> {
    let mut db = resvg::usvg::fontdb::Database::new();
    for f in assets.fonts() {
        db.load_font_data(f.bytes.clone());
    }
    Arc::new(db)
}

/// Render the parts of a mail. `data` fills the placeholders (of the body with
/// [`Body::placeholders`], of the letterhead always); `Null` when there are none.
pub fn render(t: &Body, values: &Data, assets: &Assets) -> Result<Parts> {
    let mut warnings = Vec::new();
    let body = if t.placeholders {
        let esc = match t.format {
            Format::Md => Target::Markdown,
            Format::Html => Target::Html,
            Format::Txt => Target::Text,
        };
        fill(&t.source, "body", values, esc, None)?
    } else {
        t.source.clone()
    };

    // 1. content HTML and head extras of an HTML body
    let (content_html, head_extra) = match t.format {
        Format::Md => (markdown_to_html(&body), String::new()),
        Format::Txt => (text_to_html(&body), String::new()),
        Format::Html if t.letterhead.is_some() => split_document(&body)?,
        Format::Html => (body.clone(), String::new()),
    };

    if t.format == Format::Html {
        html_depth("body", &content_html)?;
    }

    // 2. text part
    let text_content = if let Some(own) = &t.text {
        let own = normalize_newlines(own);
        if t.placeholders { fill(&own, "text", values, Target::Text, None)? } else { own }
    } else {
        match t.format {
            Format::Txt => body.trim_end().to_string(),
            Format::Md => markdown_to_text(&body).trim_end().to_string(),
            Format::Html => html_to_text(&content_html, t.text_width)?,
        }
    };
    let text = match t.letterhead.as_ref().and_then(|l| l.txt.as_deref()) {
        Some(frame) => fill(frame, "layout.txt", values, Target::Text, Some(("content", Value::from(text_content))))?,
        None => text_content,
    };

    // 3. HTML document
    let plain_only = t.text_only || (t.format == Format::Txt && t.letterhead.is_none());
    let doc = if plain_only {
        None
    } else {
        Some(match &t.letterhead {
            Some(lh) => {
                let framed = fill(
                    &lh.html,
                    "layout.html",
                    values,
                    Target::Html,
                    Some(("content", Value::from_safe_string(content_html))),
                )?;
                inject_head(&framed, &head_extra)
            }
            None if t.format == Format::Html => content_html,
            None => format!(
                "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
                 <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
                 </head>\n<body>\n{content_html}</body>\n</html>\n"
            ),
        })
    };

    let (html, images) = match doc {
        None => (None, Vec::new()),
        Some(doc) => {
            html_depth(if t.letterhead.is_some() { "layout.html" } else { "body" }, &doc)?;
            let (h, imgs) = postprocess(t, &doc, values, assets, &mut warnings)?;
            (Some(h), imgs)
        }
    };
    if let Some(h) = &html
        && h.len() > 102_000
    {
        warnings.push(format!("HTML part is {} KB; Gmail clips messages above about 102 KB", h.len() / 1024));
    }
    Ok(Parts { html, text, images, warnings })
}

/// Refuses HTML nested deeper than [`MAX_HTML_DEPTH`] (or too large to read): the steps that
/// walk the tree recurse.
pub(crate) fn html_depth(what: &str, html: &str) -> Result<()> {
    match crate::htmltext::parse(html) {
        Ok((_, d)) if d <= MAX_HTML_DEPTH => Ok(()),
        Ok((_, d)) => bail!("{what}: HTML nested {d} levels deep; at most {MAX_HTML_DEPTH}"),
        Err(crate::htmltext::Refused::TooDeep) => bail!("{what}: HTML nested more than {} levels deep; at most {MAX_HTML_DEPTH}", crate::htmltext::MAX_DEPTH),
        Err(r) => bail!("{what}: HTML too large to read ({r:?})"),
    }
}

fn postprocess(
    t: &Body,
    doc: &str,
    values: &Data,
    assets: &Assets,
    warnings: &mut Vec<String>,
) -> Result<(String, Vec<InlineImage>)> {
    let embed = t.images == Images::Embed;
    let removed = RefCell::new(Vec::<String>::new());
    let stylesheets = RefCell::new(Vec::<String>::new());

    // pass 1: remove active content, collect stylesheets
    let pass1 = rewrite_str(
        doc,
        settings(vec![
            element!(ACTIVE, |el| {
                removed.borrow_mut().push(format!("<{}>", el.tag_name()));
                el.remove();
                Ok(())
            }),
            element!("*", |el| {
                let on: Vec<String> = el
                    .attributes()
                    .iter()
                    .map(|a| a.name())
                    .filter(|n| n.starts_with("on"))
                    .collect();
                for n in on {
                    removed.borrow_mut().push(format!("{n}= attribute"));
                    el.remove_attribute(&n);
                }
                Ok(())
            }),
            element!("link[rel~=stylesheet][href]", |el| {
                if embed {
                    stylesheets.borrow_mut().push(el.get_attribute("href").unwrap_or_default());
                    el.remove();
                }
                Ok(())
            }),
            element!("img", |el| {
                if embed {
                    el.remove_attribute("srcset");
                    el.remove_attribute("sizes");
                }
                Ok(())
            }),
            element!("picture > source", |el| {
                if embed {
                    el.remove();
                }
                Ok(())
            }),
            element!("table", |el| {
                for (a, v) in [("border", "0"), ("cellpadding", "0"), ("cellspacing", "0")] {
                    if !el.has_attribute(a) {
                        el.set_attribute(a, v)?;
                    }
                }
                Ok(())
            }),
        ]),
    )
    .map_err(rewrite_err)?;
    let mut removed = removed.into_inner();
    removed.sort();
    removed.dedup();
    if !removed.is_empty() {
        warnings.push(format!("removed from HTML: {}", removed.join(", ")));
    }

    // linked stylesheets: assets, web-font rules dropped
    let mut extra_css = String::new();
    for href in stylesheets.into_inner() {
        if is_remote(&href) {
            bail!("stylesheet {href} is a remote reference; add it as an asset");
        }
        let a = assets.get(&href).ok_or_else(|| Error(format!("stylesheet {href} is not among the assets")))?;
        let raw = String::from_utf8_lossy(&a.bytes);
        let (css, stripped) = strip_font_rules(&raw);
        if stripped {
            warnings.push(format!("web-font rules removed from {href}"));
        }
        extra_css.push_str(&css);
        extra_css.push('\n');
    }

    // pass 2: inline CSS, keep <style> blocks for @media and dark mode
    let inliner = css_inline::CSSInliner::options()
        .keep_style_tags(true)
        .load_remote_stylesheets(false)
        // with images as links, linked stylesheets stay links (with embedding they were read
        // from the assets above)
        .keep_link_tags(!embed)
        .extra_css((!extra_css.is_empty()).then(|| extra_css.into()))
        .build();
    let inlined = inliner.inline(&pass1).map_err(|e| Error(format!("CSS inlining failed: {e}")))?;

    // pass 3: images and preheader
    let preheader = match &t.preheader {
        Some(p) => Some(escape_html(&fill(p, "preheader", values, Target::Text, None)?)),
        None => None,
    };
    let fonts = font_db(assets);
    let used: RefCell<Vec<InlineImage>> = RefCell::new(Vec::new());
    let missing_alt = RefCell::new(0usize);
    let svg_seen = RefCell::new(false);
    let failure: RefCell<Option<Error>> = RefCell::new(None);
    let cache: RefCell<HashMap<String, (usize, u32, u32)>> = RefCell::new(HashMap::new());
    let pixels = RefCell::new(0u64);
    let removed = RefCell::new(Vec::<String>::new());
    let style_text = RefCell::new(String::new());
    let fail = |e: Error| {
        let mut f = failure.borrow_mut();
        if f.is_none() {
            *f = Some(e);
        }
    };
    // after inlining: the HTML parser has decoded every attribute once and written it again, so
    // what is checked here is what a mail client reads (`&#106;avascript:` was decoded there)
    let html = rewrite_str(
        &inlined,
        settings(vec![
            element!(ACTIVE, |el| {
                removed.borrow_mut().push(format!("<{}>", el.tag_name()));
                el.remove();
                Ok(())
            }),
            element!("*", |el| {
                let names: Vec<String> = el.attributes().iter().map(|a| a.name()).collect();
                for n in names {
                    let l = n.to_ascii_lowercase();
                    if l.starts_with("on") {
                        removed.borrow_mut().push(format!("{l}= attribute"));
                        el.remove_attribute(&n);
                        continue;
                    }
                    let value = decode_entities(&el.get_attribute(&n).unwrap_or_default());
                    if URL_ATTRS.contains(&l.as_str()) || l.ends_with(":href") {
                        if !link_allowed(&value) {
                            removed.borrow_mut().push(format!("dangerous {l}="));
                            el.remove_attribute(&n);
                        } else if embed && LOADED_ATTRS.contains(&l.as_str()) && el.tag_name() != "img" && is_remote(&value) {
                            fail(Error(format!("{l} {value} is a remote reference; add it as an asset or use images as links")));
                        }
                    } else if l == "style"
                        && embed
                        && let Some(u) = remote_in_css(&value)
                    {
                        fail(Error(format!("CSS url({u}) is a remote reference; add it as an asset or use images as links")));
                    }
                }
                Ok(())
            }),
            text!("style", |t| {
                style_text.borrow_mut().push_str(t.as_str());
                if t.last_in_text_node() {
                    let css = std::mem::take(&mut *style_text.borrow_mut());
                    if embed && let Some(u) = remote_in_css(&decode_entities(&css)) {
                        fail(Error(format!("CSS url({u}) is a remote reference; add it as an asset or use images as links")));
                    }
                }
                Ok(())
            }),
            element!("img", |el| {
                if !el.has_attribute("alt") {
                    *missing_alt.borrow_mut() += 1;
                }
                let src = el.get_attribute("src").unwrap_or_default();
                if src.is_empty() || src.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("cid:")) || failure.borrow().is_some() {
                    return Ok(());
                }
                if !embed {
                    if !is_remote(&src) && !src.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
                        *failure.borrow_mut() =
                            Some(Error(format!("image {src}: as a link, an image needs an absolute URL")));
                    }
                    return Ok(());
                }
                let (w, h) = (px(el.get_attribute("width")), px(el.get_attribute("height")));
                let key = format!("{src}|{w:?}|{h:?}");
                let mut c = cache.borrow_mut();
                if !c.contains_key(&key) {
                    let n = c.len() + 1;
                    if n > MAX_IMAGES {
                        *failure.borrow_mut() = Some(Error(format!("more than {MAX_IMAGES} different images")));
                        return Ok(());
                    }
                    match load_image(&src, w, h, n, assets, &fonts, &mut pixels.borrow_mut()) {
                        Ok((img, dw, dh)) => {
                            if img.filename.ends_with(".png") && is_svg(&[], None, &src) {
                                *svg_seen.borrow_mut() = true;
                            }
                            let mut u = used.borrow_mut();
                            u.push(img);
                            c.insert(key.clone(), (u.len() - 1, dw, dh));
                        }
                        Err(e) => {
                            *failure.borrow_mut() = Some(Error(format!("image {src}: {e}")));
                            return Ok(());
                        }
                    }
                }
                let (i, dw, dh) = c[&key];
                let cid = used.borrow()[i].cid.clone();
                el.set_attribute("width", &dw.to_string())?;
                el.set_attribute("height", &dh.to_string())?;
                el.set_attribute("src", &format!("cid:{cid}"))?;
                Ok(())
            }),
            element!("body", |el| {
                if let Some(p) = &preheader {
                    el.prepend(
                        &format!(
                            "<div style=\"display:none;font-size:1px;line-height:1px;\
                             max-height:0;max-width:0;opacity:0;overflow:hidden;mso-hide:all\">{p}</div>"
                        ),
                        ContentType::Html,
                    );
                }
                Ok(())
            }),
        ]),
    )
    .map_err(rewrite_err)?;
    if let Some(e) = failure.into_inner() {
        return Err(e);
    }
    let mut removed = removed.into_inner();
    removed.sort();
    removed.dedup();
    if !removed.is_empty() {
        warnings.push(format!("removed from HTML: {}", removed.join(", ")));
    }
    if svg_seen.into_inner() && fonts.is_empty() {
        warnings.push("SVG images were rasterized without fonts: text in them is left out; add the font files as assets".into());
    }
    let n = missing_alt.into_inner();
    if n > 0 {
        warnings.push(format!("{n} image(s) without alt text"));
    }
    Ok((html, used.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, &str)]) -> Data {
        Data::Object(pairs.iter().map(|(k, v)| (k.to_string(), Data::String(v.to_string()))).collect())
    }

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0,
        0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0,
        1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn md(source: &str) -> Body {
        let mut b = Body::new(Format::Md, source);
        b.placeholders = true;
        b
    }

    #[test]
    fn markdown_into_letterhead_with_css_and_image() {
        let mut t = md("# Hello {{ Name }}\n\nText [x](https://e.example).");
        t.letterhead = Some(
            Letterhead::new(
                "<html><head><link rel=\"stylesheet\" href=\"style.css\"></head>\
                 <body><img src=\"./logo.png\" alt=\"Logo\" width=\"40\">{{ content }}</body></html>",
                Some("LETTER\n{{ content }}\n-- \nClub"),
            )
            .unwrap(),
        );
        t.preheader = Some("News for {{ Name }}".into());
        let mut a = Assets::default();
        a.insert("style.css", b"h1 { color: red; } @font-face { font-family: x; }".to_vec(), None);
        a.insert("logo.png", PNG_1X1.to_vec(), Some("image/png".into()));
        let r = render(&t, &row(&[("Name", "Ann <x>")]), &a).unwrap();
        let h = r.html.unwrap();
        assert!(h.contains("color: red") || h.contains("color:red"), "{h}");
        assert!(h.contains("src=\"cid:img1\""), "{h}");
        assert!(h.contains("width=\"40\" height=\"40\""), "{h}");
        assert!(h.contains("News for Ann &lt;x&gt;"), "{h}");
        assert!(!h.contains("<link"), "{h}");
        assert_eq!(r.text, "LETTER\nHello Ann <x>\n\nText x <https://e.example>.\n-- \nClub");
        assert_eq!(r.images.len(), 1);
        assert!(r.warnings.iter().any(|w| w.contains("web-font")));
        assert_eq!(t.fields().unwrap(), vec!["Name"]);
    }

    #[test]
    fn markdown_follows_the_rules_of_imap_service() {
        let t = Body::new(Format::Md, "Hallo <b>x</b>\nGrüße\n\n[a](javascript:alert(1)) ![p](data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==)");
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(h.contains("Hallo &lt;b&gt;x&lt;/b&gt;<br>"), "{h}");
        assert!(h.contains("[a](javascript:alert(1))") && !h.contains("href"), "{h}");
        // a data: raster image becomes an embedded part
        assert!(h.contains("src=\"cid:img1\""), "{h}");
        assert_eq!(r.images.len(), 1);
        assert!(r.text.starts_with("Hallo <b>x</b>\nGrüße\n\n[a](javascript:alert(1))"), "{}", r.text);
    }

    #[test]
    fn a_body_without_placeholders_is_taken_literally() {
        let t = Body::new(Format::Md, "{{ x }} and {% y %}");
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        assert_eq!(r.text, "{{ x }} and {% y %}");
    }

    #[test]
    fn letterhead_values_and_missing_ones() {
        let mut t = Body::new(Format::Txt, "Hi");
        t.letterhead = Some(Letterhead::new("<div>{{ content }}<p>{{ sender.name }}</p></div>", None).unwrap());
        let r = render(&t, &serde_json::json!({ "sender": { "name": "A&B" } }), &Assets::default()).unwrap();
        assert!(r.html.unwrap().contains("<p>A&amp;B</p>"));
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.0.starts_with("layout.html: "), "{e}");
    }

    #[test]
    fn html_body_into_letterhead_keeps_its_styles() {
        let mut t = Body::new(
            Format::Html,
            "<!DOCTYPE html><html><head><style>p { margin: 0 }</style><title>x</title></head>\
             <body><p>Hi {{ Name }}</p><!-- c --></body></html>",
        );
        t.placeholders = true;
        t.letterhead = Some(Letterhead::new("<html><head></head><body><div>{{ content }}</div></body></html>", None).unwrap());
        let r = render(&t, &row(&[("Name", "A&B")]), &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(h.contains("Hi A&amp;B</p></div>"), "{h}");
        assert!(h.contains("<style>p { margin: 0 }</style>"), "{h}");
        assert!(!h.contains("<title>"), "{h}");
        assert_eq!(r.text, "Hi A&B");
    }

    #[test]
    fn scripts_handlers_and_dangerous_links_are_removed() {
        let t = Body::new(
            Format::Html,
            "<p onclick=\"x()\">a</p><script>alert(1)</script><a href=\"javascript:x\">l</a><a href=\" VBScript:x\">m</a>\
             <a href=\"https://e.example/\">n</a>",
        );
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(!h.contains("script") && !h.contains("onclick") && !h.contains("javascript") && !h.to_lowercase().contains("vbscript"), "{h}");
        assert!(h.contains("href=\"https://e.example/\""), "{h}");
        assert!(r.warnings[0].starts_with("removed from HTML"));
        assert!(r.text.contains("https://e.example/"), "{}", r.text);
    }

    #[test]
    fn dangerous_targets_behind_entities_and_in_other_attributes_go() {
        let body = "<a href=\"&#106;avascript:alert(1)\">a</a><a href=\"javascript&colon;x\">b</a><a href=\"java&Tab;script:x\">c</a>\
                    <a href=\"&#x6A;avascript:x\">d</a><svg><a xlink:href=\"javascript:x\">e</a></svg><button formaction=\"javascript:x\">f</button>\
                    <meta http-equiv=\"refresh\" content=\"0;url=javascript:x\"><frameset onload=\"x()\"></frameset><a href=\"https://e.example/?a=1&amp;b=2\">ok</a>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(!h.to_ascii_lowercase().contains("script:"), "{h}");
        assert!(!h.contains("<meta http-equiv") && !h.contains("<button") && !h.contains("<frameset"), "{h}");
        assert!(h.contains("href=\"https://e.example/?a=1&amp;b=2\""), "{h}");
    }

    #[test]
    fn mutation_xss_and_raw_text_containers_go() {
        for body in [
            "<math><mtext><table><mglyph><style><!--</style><img title=\"--&gt;&lt;/mglyph&gt;&lt;img src=1 onerror=alert(1)&gt;\">",
            "<noscript><p onclick=\"x()\">a</p><script>alert(1)</script></noscript>",
            "<svg><style><img src=x onerror=alert(1)></style></svg>",
            "<template><img src=x onerror=alert(1)></template>",
        ] {
            let mut t = Body::new(Format::Html, body);
            t.images = Images::Link;
            let h = render(&t, &Data::Null, &Assets::default()).unwrap().html.unwrap();
            let l = h.to_ascii_lowercase();
            assert!(!l.contains("onerror") && !l.contains("onclick") && !l.contains("<script"), "{body}: {h}");
        }
    }

    #[test]
    fn remote_css_is_an_error_when_embedding() {
        for body in [
            "<style>@import url(http://evil.example/x.css);</style><p>x</p>",
            "<style>p { background: url('https://evil.example/t.gif') }</style><p>x</p>",
            "<p style=\"background:url(//evil.example/t.gif)\">x</p>",
            "<p style=\"background:url(\\68 ttps://evil.example/t.gif)\">x</p>",
            "<table background=\"https://evil.example/t.gif\"><tr><td>x</td></tr></table>",
            "<style>p { background: image-set('https://evil.example/t.gif' 1x) }</style><p>x</p>",
            "<video poster=\"https://evil.example/t.gif\"></video>",
        ] {
            let e = render(&Body::new(Format::Html, body), &Data::Null, &Assets::default()).unwrap_err();
            assert!(e.0.contains("remote reference"), "{body}: {e}");
            let mut t = Body::new(Format::Html, body);
            t.images = Images::Link;
            render(&t, &Data::Null, &Assets::default()).unwrap();
        }
    }

    #[test]
    fn deep_html_is_refused_and_deep_markdown_flattened() {
        let deep = format!("{}x{}", "<div>".repeat(3000), "</div>".repeat(3000));
        let e = render(&Body::new(Format::Html, &deep), &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.0.contains("nested"), "{e}");
        assert!(super::super::html_to_text(&deep, 78).is_err());
        let r = render(&Body::new(Format::Md, &format!("{}x\n", ">".repeat(3000))), &Data::Null, &Assets::default()).unwrap();
        assert!(r.html.unwrap().contains("x"));
    }

    #[test]
    fn huge_image_sizes_do_not_overflow() {
        let t = Body::new(Format::Html, "<img src=\"a.png\" alt=\"\" width=\"4000000000\">");
        let mut a = Assets::default();
        a.insert("a.png", PNG_1X1.to_vec(), None);
        let r = render(&t, &Data::Null, &a).unwrap();
        assert!(r.html.unwrap().contains("width=\"4000000000\""));
    }

    #[test]
    fn font_rules_are_stripped_in_linear_time() {
        let css = "@import 'a.css';".repeat(100_000) + "@font-face { src: x } p { color: red }";
        let t = std::time::Instant::now();
        let (out, removed) = strip_font_rules(&css);
        assert!(removed && out.trim() == "p { color: red }", "{out}");
        assert!(t.elapsed().as_secs() < 2, "{:?}", t.elapsed());
    }

    #[test]
    fn entities_are_decoded_for_the_check() {
        assert_eq!(decode_entities("&#106;ava&Tab;script&colon;x&amp;y&bogus;"), "java\tscript:x&y&bogus;");
        assert_eq!(decode_entities("&#x6A&#X41;"), "jA");
    }

    #[test]
    fn remote_and_missing_images_are_errors() {
        let t = Body::new(Format::Html, "<img src=\"https://x/a.png\" alt=\"\">");
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.0.contains("remote reference"), "{e}");
        let t = Body::new(Format::Html, "<img src=\"b.png\" alt=\"\">");
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert_eq!(e.0, "image b.png: is not among the assets");
        let mut t = Body::new(Format::Txt, "x");
        t.letterhead = Some(Letterhead::new("<html><head><link rel=\"stylesheet\" href=\"a.css\"></head><body>{{ content }}</body></html>", None).unwrap());
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert_eq!(e.0, "stylesheet a.css is not among the assets");
    }

    #[test]
    fn link_mode_keeps_urls() {
        let mut t = Body::new(Format::Html, "<img src=\"https://x/a.png\" alt=\"\">");
        t.images = Images::Link;
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        assert!(r.html.unwrap().contains("https://x/a.png"));
        assert!(r.images.is_empty());
    }

    #[test]
    fn svg_is_rasterized() {
        let t = Body::new(Format::Html, "<img src=\"a.svg\" alt=\"a\" width=\"10\"><img src=\"a.svg\" alt=\"b\" width=\"10\">");
        let mut a = Assets::default();
        a.insert(
            "a.svg",
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="red"/></svg>"#.to_vec(),
            Some("image/svg+xml".into()),
        );
        let r = render(&t, &Data::Null, &a).unwrap();
        assert_eq!(r.images.len(), 1);
        assert_eq!(r.images[0].media_type, "image/png");
        assert!(r.html.unwrap().contains("width=\"10\" height=\"5\""));
        assert!(r.warnings.iter().any(|w| w.contains("without fonts")));
    }

    #[test]
    fn plain_text_body_without_letterhead_has_no_html() {
        let mut t = Body::new(Format::Txt, "Hello {{ Name }}\nsee https://x.org.");
        t.placeholders = true;
        let r = render(&t, &row(&[("Name", "<b>")]), &Assets::default()).unwrap();
        assert!(r.html.is_none());
        assert_eq!(r.text, "Hello <b>\nsee https://x.org.");
    }

    #[test]
    fn text_as_html_links() {
        assert_eq!(
            text_to_html("Mail a@b.org, see https://x.org.\n\n<x>"),
            "<p>Mail <a href=\"mailto:a@b.org\">a@b.org</a>, see <a href=\"https://x.org\">https://x.org</a>.</p>\n<p>&lt;x&gt;</p>\n"
        );
    }
}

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
use pulldown_cmark::{Options, Parser, html::push_html};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::template::{fill, has_content_slot, normalize_newlines};
use crate::template::{Target, escape_html};
use super::{Assets, Data, Error, is_remote};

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

/// The frame every mail is put into: `layout.html` and optionally `layout.txt`, both with
/// `{{ content }}`. Placeholders of the row work in both.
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

/// What is the same for all mails of a mailing.
#[derive(Clone, Debug)]
pub struct Template {
    pub format: Format,
    pub body: String,
    /// An own plain-text version instead of the derived one.
    pub text_override: Option<String>,
    /// `false` takes the body (and the own text) literally.
    pub placeholders: bool,
    pub subject: String,
    /// Hidden preview text at the top of the HTML part.
    pub preheader: Option<String>,
    pub letterhead: Option<Letterhead>,
    pub images: Images,
    /// Only a plain-text part, no HTML.
    pub text_only: bool,
    /// Line width of the derived text part.
    pub text_width: usize,
}

impl Template {
    pub fn new(format: Format, body: &str, subject: &str) -> Self {
        Self {
            format,
            body: normalize_newlines(body),
            text_override: None,
            placeholders: true,
            subject: subject.to_string(),
            preheader: None,
            letterhead: None,
            images: Images::Embed,
            text_only: false,
            text_width: 78,
        }
    }

    /// The fields the template uses at the top level, sorted; a row must have each of them.
    /// `content` (the slot of the letterhead) is not among them.
    pub fn fields(&self) -> Result<Vec<String>> {
        let mut v = Vec::new();
        let mut add = |s: &str, what: &str| -> Result<()> {
            v.extend(super::variables(s).map_err(|e| Error(format!("{what}: {e}")))?);
            Ok(())
        };
        add(&self.subject, "subject")?;
        if self.placeholders {
            add(&self.body, "body")?;
            if let Some(t) = &self.text_override {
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

/// The parts of one mail.
#[derive(Clone, Debug)]
pub struct Rendered {
    pub subject: String,
    /// The HTML part; `None` for a plain-text mail.
    pub html: Option<String>,
    pub text: String,
    /// Images in the order of first use; each once.
    pub images: Vec<InlineImage>,
    /// Things worth telling the author (removed scripts, missing alt texts, a large HTML part).
    pub warnings: Vec<String>,
}

fn md_to_html(md: &str) -> String {
    let mut out = String::new();
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    push_html(&mut out, Parser::new_ext(md, opts));
    out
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
fn underline_headings(text: &str) -> String {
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
    let mut out = String::new();
    let mut removed = false;
    let mut rest = css;
    loop {
        let lower = rest.to_ascii_lowercase();
        let next = [lower.find("@font-face"), lower.find("@import")].into_iter().flatten().min();
        let Some(i) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..i]);
        removed = true;
        let end = if lower[i..].starts_with("@import") {
            rest[i..].find(';').map(|e| i + e + 1)
        } else {
            rest[i..].find('{').and_then(|o| rest[i + o..].find('}').map(|e| i + o + e + 1))
        };
        rest = &rest[end.unwrap_or(rest.len())..];
    }
    (out, removed)
}

fn is_svg(bytes: &[u8], media_type: Option<&str>, name: &str) -> bool {
    let path = name.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    media_type.is_some_and(|c| c.contains("svg"))
        || path.ends_with(".svg")
        || String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase().contains("<svg")
}

/// Pixels an SVG may be rasterized to (twice its display size).
const MAX_SVG_PIXELS: u64 = 40_000_000;

/// SVG to PNG at twice the display size; returns PNG and display size.
fn rasterize_svg(
    bytes: &[u8],
    width: Option<u32>,
    height: Option<u32>,
    fonts: &Arc<resvg::usvg::fontdb::Database>,
) -> Result<(Vec<u8>, u32, u32)> {
    let opt = resvg::usvg::Options { fontdb: fonts.clone(), ..Default::default() };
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
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or_else(|| Error("SVG too large".into()))?;
    let t = resvg::tiny_skia::Transform::from_scale(pw as f32 / sw, ph as f32 / sh);
    resvg::render(&tree, t, &mut pixmap.as_mut());
    let png = pixmap.encode_png().map_err(|e| Error(format!("PNG encoding: {e}")))?;
    Ok((png, dw.round() as u32, dh.round() as u32))
}

fn data_uri(src: &str) -> Option<(Vec<u8>, String)> {
    let rest = src.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").to_string();
    if meta.ends_with(";base64") {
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
        let (png, dw, dh) = rasterize_svg(&bytes, w, h, fonts)?;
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
    let (dw, dh) = match (w, h) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, a * ih / iw.max(1)),
        (None, Some(b)) => (b * iw / ih.max(1), b),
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

/// Render the mail of one data set (an object of name → value, such as the columns of a row).
pub fn render(t: &Template, values: &Data, assets: &Assets) -> Result<Rendered> {
    let mut warnings = Vec::new();
    let subject = fill(&t.subject, "subject", values, Target::Text, None)?;
    if subject.chars().any(char::is_control) {
        bail!("subject contains control characters");
    }
    let body = if t.placeholders {
        let esc = match t.format {
            Format::Md => Target::Markdown,
            Format::Html => Target::Html,
            Format::Txt => Target::Text,
        };
        fill(&t.body, "body", values, esc, None)?
    } else {
        t.body.clone()
    };

    // 1. content HTML and head extras of an HTML body
    let (content_html, head_extra) = match t.format {
        Format::Md => (md_to_html(&body), String::new()),
        Format::Txt => (text_to_html(&body), String::new()),
        Format::Html if t.letterhead.is_some() => split_document(&body)?,
        Format::Html => (body.clone(), String::new()),
    };

    // 2. text part
    let text_content = if let Some(own) = &t.text_override {
        let own = normalize_newlines(own);
        if t.placeholders { fill(&own, "text", values, Target::Text, None)? } else { own }
    } else if t.format == Format::Txt {
        body.trim_end().to_string()
    } else {
        html2text::config::plain_no_decorate()
            .string_from_read(content_html.as_bytes(), t.text_width.clamp(20, 998))
            .map(|s| underline_headings(&s))
            .map_err(|e| Error(format!("text part: {e}")))?
            .trim_end()
            .to_string()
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
            let (h, imgs) = postprocess(t, &doc, values, assets, &mut warnings)?;
            (Some(h), imgs)
        }
    };
    if let Some(h) = &html
        && h.len() > 102_000
    {
        warnings.push(format!("HTML part is {} KB; Gmail clips messages above about 102 KB", h.len() / 1024));
    }
    Ok(Rendered { subject, html, text, images, warnings })
}

fn postprocess(
    t: &Template,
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
            element!("script, iframe, object, embed, form, base", |el| {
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
            element!("a[href]", |el| {
                let href = el.get_attribute("href").unwrap_or_default();
                if href.trim().to_ascii_lowercase().starts_with("javascript:") {
                    removed.borrow_mut().push("javascript: link".into());
                    el.remove_attribute("href");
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
    let html = rewrite_str(
        &inlined,
        settings(vec![
            element!("img", |el| {
                if !el.has_attribute("alt") {
                    *missing_alt.borrow_mut() += 1;
                }
                let src = el.get_attribute("src").unwrap_or_default();
                if src.is_empty() || src.starts_with("cid:") || failure.borrow().is_some() {
                    return Ok(());
                }
                if !embed {
                    if !is_remote(&src) && !src.starts_with("data:") {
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
                    match load_image(&src, w, h, n, assets, &fonts) {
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

    #[test]
    fn markdown_into_letterhead_with_css_and_image() {
        let mut t = Template::new(Format::Md, "# Hello {{ Name }}\n\nText.", "Hi {{ Name }}");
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
        assert_eq!(r.subject, "Hi Ann <x>");
        let h = r.html.unwrap();
        assert!(h.contains("color: red") || h.contains("color:red"), "{h}");
        assert!(h.contains("src=\"cid:img1\""), "{h}");
        assert!(h.contains("width=\"40\" height=\"40\""), "{h}");
        assert!(h.contains("News for Ann &lt;x&gt;"), "{h}");
        assert!(!h.contains("<link"), "{h}");
        assert!(r.text.starts_with("LETTER\nHello Ann <x>\n="), "{}", r.text);
        assert_eq!(r.images.len(), 1);
        assert!(r.warnings.iter().any(|w| w.contains("web-font")));
        assert_eq!(t.fields().unwrap(), vec!["Name"]);
    }

    #[test]
    fn html_body_into_letterhead_keeps_its_styles() {
        let mut t = Template::new(
            Format::Html,
            "<!DOCTYPE html><html><head><style>p { margin: 0 }</style><title>x</title></head>\
             <body><p>Hi {{ Name }}</p><!-- c --></body></html>",
            "s",
        );
        t.letterhead = Some(Letterhead::new("<html><head></head><body><div>{{ content }}</div></body></html>", None).unwrap());
        let r = render(&t, &row(&[("Name", "A&B")]), &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(h.contains("<div><p style=\"margin: 0\">Hi A&amp;B</p></div>") || h.contains("Hi A&amp;B</p></div>"), "{h}");
        assert!(h.contains("<style>p { margin: 0 }</style>"), "{h}");
        assert!(!h.contains("<title>"), "{h}");
    }

    #[test]
    fn scripts_and_handlers_are_removed() {
        let t = Template::new(
            Format::Html,
            "<p onclick=\"x()\">a</p><script>alert(1)</script><a href=\"javascript:x\">l</a>",
            "s",
        );
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        let h = r.html.unwrap();
        assert!(!h.contains("script") && !h.contains("onclick") && !h.contains("javascript"));
        assert!(r.warnings[0].starts_with("removed from HTML"));
    }

    #[test]
    fn remote_and_missing_images_are_errors() {
        let t = Template::new(Format::Html, "<img src=\"https://x/a.png\" alt=\"\">", "s");
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.0.contains("remote reference"), "{e}");
        let t = Template::new(Format::Html, "<img src=\"b.png\" alt=\"\">", "s");
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.0.contains("not among the assets"), "{e}");
    }

    #[test]
    fn link_mode_keeps_urls() {
        let mut t = Template::new(Format::Html, "<img src=\"https://x/a.png\" alt=\"\">", "s");
        t.images = Images::Link;
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        assert!(r.html.unwrap().contains("https://x/a.png"));
        assert!(r.images.is_empty());
    }

    #[test]
    fn svg_is_rasterized() {
        let t = Template::new(Format::Html, "<img src=\"a.svg\" alt=\"a\" width=\"10\"><img src=\"a.svg\" alt=\"b\" width=\"10\">", "s");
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
        let t = Template::new(Format::Txt, "Hello {{ Name }}\nsee https://x.org.", "s");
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

    #[test]
    fn subject_with_control_characters_is_refused() {
        let t = Template::new(Format::Txt, "x", "{{ S }}");
        assert!(render(&t, &row(&[("S", "a\nBcc: x")]), &Assets::default()).is_err());
    }
}

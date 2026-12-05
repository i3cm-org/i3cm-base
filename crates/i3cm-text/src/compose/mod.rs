//! Building a mail (feature `compose`): Markdown, text or HTML, optionally framed by a
//! letterhead, becomes the HTML and text parts of a mail ([`render`]), and those become the
//! finished RFC 5322 message ([`build`]). Mail drafts and sent mails of the module `mail` and the
//! mail merge of [`crate::merge`] use this one function (DEC-198).
//!
//! ```text
//! md   → markdown_to_html (imap-service rules) ─┐
//! txt  → text as HTML ──────────────────────────┼→ letterhead → HTML post-processing → Parts
//! html → (as is; with a letterhead its body) ───┘
//! text part: markdown_to_text (md), the text itself (txt), html_to_text (html), or own text
//! Parts + Message (+ attachments) → build → message bytes
//! ```
//!
//! Markdown follows the rules of imap-service (see [`markdown_to_html`]): raw HTML escaped, a
//! single line break as `<br>`, dangerous link targets left as literal text. The HTML
//! post-processing removes scripts and other active content, inlines stylesheets (keeping
//! `<style>` blocks for media queries), embeds images as `cid:` parts (SVG rasterized to PNG,
//! text in SVG with the font assets), adds the table attributes Outlook needs and an optional
//! preheader.
//!
//! **No I/O, no clock, no chance.** Every image, stylesheet or font a body or letterhead names
//! is an [`Asset`], looked up by that name; a remote reference is an error unless images are
//! links ([`Images::Link`]). `Date` and `Message-ID` come from the caller; boundaries derive
//! from the `Message-ID`. The same input gives the same bytes. It runs in WASM.
//!
//! **Limits:** an SVG image is rasterized up to 40 million pixels, all of a mail up to 80 million;
//! at most 100 different images per mail; HTML (a body, a letterhead with its content, the input
//! of [`html_to_text`]) nests at most 200 elements deep and has at most 400 000 tags; Markdown
//! quotes and lists nest at most 32 deep (deeper ones keep their text, not their nesting); a
//! letterhead renders with the budget of [`crate::template`]. The size of the message is the
//! caller's to check.

mod fill;
mod html;
mod mime;

use std::collections::BTreeMap;

pub use fill::{has_content_slot, normalize_newlines, variables};
#[cfg(feature = "merge")]
pub(crate) use fill::fill;
pub use html::{Body, Format, Images, InlineImage, Letterhead, Parts, render, text_to_html};
pub use mime::{Address, Attachment, Message, build, media_type_for};

pub use crate::markdown::{link_allowed, markdown_to_html, markdown_to_text};

/// What kind of input an [`Error`] is about, for a caller deciding what to do with it (a mail
/// merge skips a data set that lacks a value and stops on a broken template).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A placeholder names a value the data lacks.
    Missing,
    /// A template (subject, body, own text, preheader, letterhead) does not parse or fails while
    /// rendering; the data is not an object of names, or has a value named as the letterhead's
    /// slot.
    Template,
    /// The body or letterhead: an unknown format, a letterhead without its slot, HTML or CSS the
    /// post-processing cannot handle.
    Content,
    /// An image, stylesheet or font: not among the assets, remote while embedding, relative
    /// while linking, not an image, of an unsupported type, an invalid SVG.
    Asset,
    /// A limit: HTML nested too deep or too large, too many images, an SVG too large.
    Limit,
    /// A field of the message: an address, a message id, the date, a header, a content id, a
    /// control character.
    Field,
}

/// Why a mail could not be built: its kind, and one line naming the part or field (`subject: …`,
/// `to[2]: not an address`, `image logo.png: …`) and what went wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error { kind, message: message.into() }
    }

    /// The same error, its message prefixed with the part it is about (`image a.png: …`).
    pub(crate) fn within(self, prefix: &str) -> Self {
        Error { kind: self.kind, message: format!("{prefix}: {}", self.message) }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// A template error as the error of a mail part: a missing value stays [`ErrorKind::Missing`],
/// everything else is [`ErrorKind::Template`].
pub(crate) fn template_error(part: &str, e: &crate::template::Error) -> Error {
    let kind = if e.kind == crate::template::ErrorKind::Missing { ErrorKind::Missing } else { ErrorKind::Template };
    Error::new(kind, format!("{part}: {e}"))
}

/// The values placeholders take: a JSON object of name → value (the columns of a row, or named
/// objects such as `member` and `club`); `Null` for none.
pub type Data = serde_json::Value;

/// One named input: an image, a stylesheet or a font.
#[derive(Clone, Debug)]
pub struct Asset {
    pub bytes: Vec<u8>,
    pub media_type: Option<String>,
}

/// Inputs by the name a body or letterhead uses for them (`logo.png`, `css/site.css`).
#[derive(Clone, Debug, Default)]
pub struct Assets(pub BTreeMap<String, Asset>);

impl Assets {
    pub fn insert(&mut self, name: impl Into<String>, bytes: Vec<u8>, media_type: Option<String>) {
        self.0.insert(normalize_name(&name.into()), Asset { bytes, media_type });
    }

    /// The asset a reference names: `./a.png`, `a.png` and `/a.png` are the same.
    pub fn get(&self, reference: &str) -> Option<&Asset> {
        self.0.get(&normalize_name(reference))
    }

    /// Font files among the assets (`.ttf`, `.otf`, `.ttc`), for text in SVG images.
    pub fn fonts(&self) -> impl Iterator<Item = &Asset> {
        self.0.iter().filter_map(|(n, a)| {
            let l = n.to_ascii_lowercase();
            (l.ends_with(".ttf") || l.ends_with(".otf") || l.ends_with(".ttc")).then_some(a)
        })
    }
}

/// `./x`, `/x` and `x` name the same asset; query and fragment are ignored, `..` goes up.
pub fn normalize_name(reference: &str) -> String {
    let r = reference.trim();
    let r = r.split(['?', '#']).next().unwrap_or("");
    let mut parts: Vec<&str> = Vec::new();
    for p in r.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// True for references that leave the mail: `http:`, `https:` and protocol-relative `//`.
pub fn is_remote(reference: &str) -> bool {
    let r = reference.trim().to_ascii_lowercase();
    r.starts_with("http://") || r.starts_with("https://") || r.starts_with("//")
}

/// HTML as plain text for a reader who cannot see markup: headings underlined, links followed
/// by their target as a numbered reference, images by their alt text; scripts, styles and
/// comments go. Lines are wrapped at `width` (20 to 998).
pub fn html_to_text(html: &str, width: usize) -> Result<String, Error> {
    html::html_depth("HTML", html)?;
    let s = html2text::config::plain_no_decorate()
        .link_footnotes(true)
        .string_from_read(html.as_bytes(), width.clamp(20, 998))
        .map_err(|e| Error::new(ErrorKind::Content, format!("text part: {e}")))?;
    Ok(html::underline_headings(&s).trim_end().to_string())
}

/// HTML as Markdown (`htmd`), without active or invisible content: for a reply quoting an HTML
/// mail, or to edit an HTML body as Markdown. HTML nested deeper than 128 levels comes back as
/// plain text; beyond 2 000 levels or 400 000 tags it is an error.
pub fn html_to_markdown(html: &str) -> Result<String, Error> {
    crate::html_to_md(html).map_err(|e| {
        let kind = if e.to_string().starts_with("HTML not read") { ErrorKind::Limit } else { ErrorKind::Content };
        Error::new(kind, format!("HTML: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalized() {
        assert_eq!(normalize_name("./img/a.png?x=1"), "img/a.png");
        assert_eq!(normalize_name("/img/../a.png"), "a.png");
        assert_eq!(normalize_name("a.png#f"), "a.png");
    }

    #[test]
    fn remote_references() {
        assert!(is_remote("https://x/a.png"));
        assert!(is_remote("//cdn/a.png"));
        assert!(!is_remote("a.png"));
        assert!(!is_remote("cid:img1"));
    }

    #[test]
    fn html_as_text_and_markdown() {
        let h = "<h1>Hallo</h1><p>Siehe <a href=\"https://e.example/x\">die Seite</a>.</p><script>x()</script>";
        let t = html_to_text(h, 78).unwrap();
        assert!(t.starts_with("Hallo\n====="), "{t}");
        assert!(t.contains("https://e.example/x"), "{t}");
        assert!(!t.contains("x()"), "{t}");
        let m = html_to_markdown(h).unwrap();
        assert!(m.contains("[die Seite](https://e.example/x)"), "{m}");
        assert!(!m.contains("x()"), "{m}");
    }
}

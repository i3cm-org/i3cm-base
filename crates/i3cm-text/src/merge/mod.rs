//! Mail merge (Serienbrief, feature `merge`): mails from a template, a letterhead and one data
//! set per mail (an object of name → value: the columns of a row of a list, or named objects).
//!
//! ```text
//! md   → placeholders (Markdown-escaped) → pulldown-cmark ─┐
//! html → placeholders (HTML-escaped) ──────────────────────┼→ letterhead → HTML post-processing
//! txt  → placeholders → text as HTML ──────────────────────┘
//! text part: own text, the text itself (txt) or derived from the HTML (html2text)
//! ```
//!
//! Placeholders are those of [`crate::template`] (MiniJinja: `{{ Name }}`, `{{ member.name }}`,
//! `{% if Name %}`); a value is escaped for the body format, so it cannot bring Markdown or HTML
//! of its own. In a Markdown body a line break of a value is a line break of the mail; in an HTML
//! body use `|br`, in a heading `|oneline`. The HTML post-processing removes
//! scripts and other active content, inlines stylesheets (keeping `<style>` blocks for media
//! queries), embeds images as `cid:` references (SVG rasterized to PNG, text in SVG with the font
//! assets), adds the table attributes Outlook needs and an optional preheader.
//!
//! Nothing is fetched: every image, stylesheet or font a template names is an [`Asset`], looked
//! up by that name. A remote reference is an error unless images are links ([`Images::Link`]).
//! Building the MIME message is the caller's part; [`Rendered`] holds what goes into it.

mod html;
mod template;

use std::collections::BTreeMap;

pub use html::{Format, Images, InlineImage, Letterhead, Rendered, Template, render, text_to_html};
pub use template::{has_content_slot, normalize_newlines, variables};

/// Why a mail could not be rendered: one line naming the part (`subject: placeholder: …`,
/// `image logo.png: …`) and what went wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Error(s.to_string())
    }
}

/// The values of one recipient: column name → value.
/// The data of one mail: a JSON object of name → value (the columns of a row of a list, or
/// named objects such as `member` and `club`).
pub type Data = serde_json::Value;

/// One named input: an image, a stylesheet or a font.
#[derive(Clone, Debug)]
pub struct Asset {
    pub bytes: Vec<u8>,
    pub media_type: Option<String>,
}

/// Inputs by the name a template uses for them (`logo.png`, `css/site.css`).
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
}

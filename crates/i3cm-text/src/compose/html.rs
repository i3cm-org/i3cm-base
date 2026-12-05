//! The render pipeline: body and letterhead to an HTML part, a text part and inline images.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
#[cfg(feature = "svg")]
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
use super::{Assets, Data, Error, ErrorKind, html_to_text, is_remote};
use crate::markdown::{link_allowed, markdown_to_html, markdown_to_text};
use crate::template::{Target, escape_html};

type Result<T> = std::result::Result<T, Error>;

macro_rules! bail {
    ($kind:ident, $($t:tt)*) => { return Err(Error::new(ErrorKind::$kind, format!($($t)*))) };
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
            other => bail!(Content, "cannot tell the body format from `{other}`; use md, html or txt"),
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
            bail!(Content, "letterhead layout.html lacks {{{{ content }}}}");
        }
        if txt.as_deref().is_some_and(|t| !has_content_slot(t)) {
            bail!(Content, "letterhead layout.txt lacks {{{{ content }}}}");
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
            v.extend(super::variables(s).map_err(|e| e.within(what))?);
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

pub(super) fn settings<'h, 's>(handlers: Vec<Handler<'h, 's>>) -> RewriteStrSettings<'h, 's> {
    handlers
        .into_iter()
        .fold(RewriteStrSettings::new(), |s, h| s.append_element_content_handler(h))
}

fn rewrite_err(e: lol_html::errors::RewritingError) -> Error {
    Error::new(ErrorKind::Content, format!("HTML: {e}"))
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

/// Remove `@import` rules and `@font-face` blocks (web fonts are not embedded), at any depth, as
/// the CSS tokenizer reads them. A blank stands where a rule was, so that the pieces around it do
/// not join (`</sty` + `le>`).
fn strip_font_rules(css: &str) -> Result<(String, bool)> {
    let mut rules = css_refs(css)?.rules;
    rules.sort_by_key(|r| r.start);
    let mut out = String::with_capacity(css.len());
    let mut pos = 0;
    for r in &rules {
        if r.start < pos {
            continue;
        }
        out.push_str(&css[pos..r.start]);
        out.push(' ');
        pos = r.end;
    }
    out.push_str(&css[pos..]);
    Ok((out, !rules.is_empty()))
}

fn is_svg(bytes: &[u8], media_type: Option<&str>, name: &str) -> bool {
    let path = name.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    media_type.is_some_and(|c| c.contains("svg"))
        || path.ends_with(".svg")
        || String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase().contains("<svg")
}

/// Pixels an SVG may be rasterized to (twice its display size), one and all of a mail.
#[cfg(feature = "svg")]
const MAX_SVG_PIXELS: u64 = 40_000_000;
#[cfg(feature = "svg")]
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

/// Whether raw text inside `<style>` holds an end tag for it (`</style` before a blank, `/`, `>`
/// or the end).
fn ends_style(text: &str) -> bool {
    let l = text.to_ascii_lowercase();
    l.match_indices("</style").any(|(i, m)| l[i + m.len()..].chars().next().is_none_or(|c| c.is_ascii_whitespace() || c == '/' || c == '>'))
}

/// A raw attribute value decoded as an HTML5 parser decodes it, or `None` where that cannot be
/// told without the full table of named references: a `&name;` outside `decode_entities`' short
/// list, or a legacy name written without `;` that a browser would still decode (`&quot ` but not
/// `&quot=` or `&quotx`). Numeric references are read with or without `;` (`&#39z` is `'z`).
fn decode_attr(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(num) = rest.strip_prefix('#') {
            let (hex, digits) = match num.strip_prefix(['x', 'X']) {
                Some(h) => (true, h),
                None => (false, num),
            };
            let n = digits.bytes().take_while(|b| if hex { b.is_ascii_hexdigit() } else { b.is_ascii_digit() }).count();
            if n == 0 {
                out.push('&');
                continue;
            }
            let v = u32::from_str_radix(&digits[..n], if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
            out.push(match v {
                0 => '\u{fffd}',
                // windows-1252 for C1 controls, as HTML5 has it; none is ASCII
                0x80..=0x9f => '\u{fffd}',
                v => char::from_u32(v).unwrap_or('\u{fffd}'),
            });
            rest = &digits[n..];
            rest = rest.strip_prefix(';').unwrap_or(rest);
            continue;
        }
        let n = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
        let name = &rest[..n];
        if n == 0 {
            out.push('&');
            continue;
        }
        if rest[n..].starts_with(';') {
            let r = format!("&{name};");
            let d = decode_entities(&r);
            if d == r || !KNOWN_CASE.contains(&name) {
                return None;
            }
            out.push_str(&d);
            rest = &rest[n + 1..];
            continue;
        }
        // without `;`: a browser decodes a legacy name only when nothing of a name or `=` follows
        if LEGACY_NAMES.contains(&name) && !rest[n..].starts_with('=') {
            return None;
        }
        out.push('&');
    }
    out.push_str(rest);
    Some(out)
}

/// The named references `decode_attr` reads, spelled as HTML has them.
const KNOWN_CASE: &[&str] = &[
    "colon", "Tab", "NewLine", "amp", "AMP", "lt", "LT", "gt", "GT", "quot", "QUOT", "apos", "nbsp", "sol", "period", "lpar", "rpar", "comma", "semi", "excl",
    "num", "percnt", "equals", "quest", "commat", "bsol",
];

/// The named references HTML5 also decodes without `;`.
const LEGACY_NAMES: &[&str] = &[
    "AElig", "AMP", "Aacute", "Acirc", "Agrave", "Aring", "Atilde", "Auml", "COPY", "Ccedil", "ETH", "Eacute", "Ecirc", "Egrave", "Euml", "GT", "Iacute",
    "Icirc", "Igrave", "Iuml", "LT", "Ntilde", "Oacute", "Ocirc", "Ograve", "Oslash", "Otilde", "Ouml", "QUOT", "REG", "THORN", "Uacute", "Ucirc", "Ugrave",
    "Uuml", "Yacute", "aacute", "acirc", "acute", "aelig", "agrave", "amp", "aring", "atilde", "auml", "brvbar", "ccedil", "cedil", "cent", "copy", "curren",
    "deg", "divide", "eacute", "ecirc", "egrave", "eth", "euml", "frac12", "frac14", "frac34", "gt", "iacute", "icirc", "iexcl", "igrave", "iquest", "iuml",
    "laquo", "lt", "macr", "micro", "middot", "nbsp", "not", "ntilde", "oacute", "ocirc", "ograve", "ordf", "ordm", "oslash", "otilde", "ouml", "para",
    "plusmn", "pound", "quot", "raquo", "reg", "sect", "shy", "sup1", "sup2", "sup3", "szlig", "thorn", "times", "uacute", "ucirc", "ugrave", "uml", "uuml",
    "yacute", "yen", "yuml",
];

/// Whether a URL leaves the mail when loaded: after what a URL parser drops (leading blanks and
/// controls, tabs and line breaks inside) and with `\` read as `/`, anything with a scheme other
/// than `cid:` and `data:`, or starting with `//`.
fn loads_from_outside(v: &str) -> bool {
    let t: String = v.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).map(|c| if c == '\\' { '/' } else { c }).collect();
    let l = t.to_ascii_lowercase();
    let scheme = l.find(':').filter(|&c| c > 0 && l[..c].bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) && l.as_bytes()[0].is_ascii_alphabetic());
    match scheme {
        Some(c) => !matches!(&l[..c], "cid" | "data"),
        None => l.starts_with("//"),
    }
}

/// The first property name in CSS (an identifier before `:`) whose text after escapes holds a
/// character no plain name has (`x\22 href`): css-inline writes merged property names that way
/// into a `style` attribute, where such a character would end the attribute. (Values it writes as
/// they were, escapes and all.)
fn css_odd_name(css: &str) -> Result<Option<String>> {
    fn odd(n: &str) -> bool {
        n.chars().any(|c| c.is_whitespace() || c.is_control() || "\"'<>&=\\`".contains(c))
    }
    fn walk(p: &mut cssparser::Parser<'_>, depth: usize, found: &mut Option<String>) -> Result<()> {
        use cssparser::Token;
        if depth > MAX_CSS_DEPTH {
            bail!(Limit, "CSS nested more than {MAX_CSS_DEPTH} levels deep");
        }
        // a name in declaration position: first in a block or after `;` or `}`, then `:` (a
        // selector such as `.a\:b:hover` has `.` before its name)
        let mut last: Option<String> = None;
        let mut start = true;
        while found.is_none() {
            let tok = match p.next_including_whitespace_and_comments() {
                Ok(t) => t.clone(),
                Err(_) => break,
            };
            match &tok {
                Token::WhiteSpace(_) | Token::Comment(_) => continue,
                Token::Colon => {
                    if let Some(n) = last.take().filter(|n| odd(n)) {
                        *found = Some(n);
                        break;
                    }
                }
                Token::Ident(n) if start => {
                    last = Some(n.to_string());
                    start = false;
                    continue;
                }
                _ => {}
            }
            last = None;
            start = matches!(tok, Token::Semicolon | Token::CloseCurlyBracket | Token::CurlyBracketBlock);
            if matches!(tok, Token::Function(_) | Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock) {
                let mut res = Err(Error::new(ErrorKind::Limit, format!("CSS nested more than {MAX_CSS_DEPTH} levels deep")));
                let _ = p.parse_nested_block::<_, _, ()>(|p| {
                    res = walk(p, depth + 1, found);
                    Ok(())
                });
                res?;
            }
        }
        Ok(())
    }
    let mut found = None;
    walk(&mut cssparser::Parser::new(css), 0, &mut found)?;
    Ok(found)
}

/// `css_odd_name` as an error.
fn check_css_names(css: &str, place: &str) -> Result<()> {
    match css_odd_name(css)? {
        Some(n) => Err(Error::new(ErrorKind::Content, format!("{place}: the CSS name {n:?} holds a character a plain name does not have; write the name plainly"))),
        None => Ok(()),
    }
}

/// CSS with every `/* … */` taken out, strings or not (as old Internet Explorer reads it).
fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        rest = rest[i + 2..].find("*/").map_or("", |j| &rest[i + 2 + j + 2..]);
    }
    out.push_str(rest);
    out
}

/// Whether the markup inside a conditional comment (which Outlook reads as HTML, and no other
/// check here sees) is harmless: parsed as HTML, no element the body may not hold (`ACTIVE`,
/// `link`, `style`), no `on…` attribute, every URL attribute readable and allowed and not a UNC
/// path, and CSS in `style` attributes with allowed targets, plain property names and no IE
/// script (`expression()`, `behavior`, `-moz-binding`).
fn conditional_ok(inner: &str) -> bool {
    use std::cell::Cell;
    let ok = Cell::new(true);
    let css_ok = |css: &str| -> bool {
        let Ok(refs) = css_refs(css) else { return false };
        let fine = |t: &str| {
            let t = css_reference(t);
            link_allowed(&t) && !t.starts_with('\\') && !t.starts_with("/\\")
        };
        refs.urls.iter().all(|(_, t, _)| fine(t))
            && refs.strings.iter().all(|(_, t)| fine(t))
            && refs.loaders.is_empty()
            && !refs.ie_script
            // old IE drops comments before reading (`expr/**/ession(`)
            && css_refs(&strip_css_comments(css)).is_ok_and(|r| !r.ie_script)
            && matches!(css_odd_name(css), Ok(None))
    };
    let r = rewrite_str(
        inner,
        settings(vec![
            element!("*", |el| {
                let tag = el.tag_name().to_ascii_lowercase();
                let banned = ["script", "iframe", "frame", "frameset", "object", "embed", "applet", "form", "input", "button", "select", "textarea", "base", "meta", "svg", "math", "link", "style", "template", "noscript", "xmp", "plaintext", "noembed", "noframes", "image"];
                if banned.contains(&tag.as_str()) {
                    ok.set(false);
                }
                for a in el.attributes() {
                    let n = a.name().to_ascii_lowercase();
                    let Some(v) = decode_attr(&a.value()) else {
                        ok.set(false);
                        continue;
                    };
                    if n.starts_with("on") {
                        ok.set(false);
                    } else if n == "style" {
                        if !css_ok(&v) {
                            ok.set(false);
                        }
                    } else if URL_ATTRS.contains(&n.as_str()) || n.ends_with(":href") || n.ends_with("src") {
                        let t: String = v.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect();
                        if !link_allowed(&t) || t.starts_with('\\') || t.starts_with("/\\") {
                            ok.set(false);
                        }
                    }
                }
                Ok(())
            }),
        ]),
    );
    r.is_ok() && ok.get()
}

/// Attributes that load from a list of candidates or report to a URL; with `Embed` they go.
const EMBED_DROPPED: &[&str] = &["srcset", "imagesrcset", "sizes", "ping", "attributionsrc"];

/// What CSS refers to, found with the CSS tokenizer (as a browser reads it: escapes resolved,
/// comments, strings, `<!--` and bad urls as the specification has them).
#[derive(Default)]
struct CssRefs {
    /// per `url(…)`: the byte range to replace (the whole token for `url(x)`, the string for
    /// `url("x")`), the target, and whether it was a string
    urls: Vec<(std::ops::Range<usize>, String, bool)>,
    /// strings given to a function that loads by string (`image-set("…")`) or to `@import`
    strings: Vec<(std::ops::Range<usize>, String)>,
    /// those functions and at-rules, by name
    loaders: Vec<String>,
    /// `@import` rules and `@font-face` blocks
    rules: Vec<std::ops::Range<usize>>,
    /// script for old Internet Explorer and Firefox: `expression()`, `behavior`, `-moz-binding`
    ie_script: bool,
}

/// Blocks and functions nested deeper are refused (the walk recurses).
const MAX_CSS_DEPTH: usize = 64;

fn css_refs(css: &str) -> Result<CssRefs> {
    let mut p = cssparser::Parser::new(css);
    let mut refs = CssRefs::default();
    css_walk(&mut p, &mut refs, 0, false)?;
    Ok(refs)
}

/// Functions that load what a string names.
fn loads_by_string(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let base = l.strip_prefix("-webkit-").or_else(|| l.strip_prefix("-moz-")).unwrap_or(&l);
    matches!(base, "image-set" | "image" | "cross-fade" | "src" | "element")
}

fn css_walk(p: &mut cssparser::Parser<'_>, r: &mut CssRefs, depth: usize, loader: bool) -> Result<()> {
    use cssparser::Token;
    if depth > MAX_CSS_DEPTH {
        bail!(Limit, "CSS nested more than {MAX_CSS_DEPTH} levels deep");
    }
    // an at-rule being read: where it began and whether it is `@import`
    let mut rule: Option<(usize, bool)> = None;
    loop {
        let start = p.position().byte_index();
        let tok = match p.next_including_whitespace_and_comments() {
            Ok(t) => t.clone(),
            Err(_) => break,
        };
        let end = p.position().byte_index();
        let nested = |p: &mut cssparser::Parser<'_>, r: &mut CssRefs, l: bool, url: bool| -> Result<()> {
            // not read at all (the parser's own nesting limit): refused, never skipped
            let mut res = Err(Error::new(ErrorKind::Limit, format!("CSS nested more than {MAX_CSS_DEPTH} levels deep")));
            let _ = p.parse_nested_block::<_, _, ()>(|p| {
                res = if url { css_url_args(p, r) } else { css_walk(p, r, depth + 1, l) };
                Ok(())
            });
            res
        };
        match tok {
            // a bad url (`url(javascript:alert(1))`, a `(` in it) is not loaded by a browser; it is
            // judged all the same, so that nothing dangerous stays in the mail
            Token::UnquotedUrl(v) | Token::BadUrl(v) => r.urls.push((start..end, v.to_string(), false)),
            Token::QuotedString(v) if loader || rule.is_some_and(|(_, import)| import) => r.strings.push((start..end, v.to_string())),
            Token::AtKeyword(n) if n.eq_ignore_ascii_case("import") => {
                r.loaders.push("@import".into());
                rule = Some((start, true));
            }
            Token::AtKeyword(n) if n.eq_ignore_ascii_case("font-face") => rule = Some((start, false)),
            Token::AtKeyword(_) => rule = None,
            Token::Semicolon => {
                if let Some((s, true)) = rule.take() {
                    r.rules.push(s..end);
                }
            }
            Token::Function(name) if name.eq_ignore_ascii_case("url") => nested(p, r, loader, true)?,
            Token::Function(name) if name.eq_ignore_ascii_case("expression") => {
                r.ie_script = true;
                nested(p, r, loader, false)?;
            }
            Token::Ident(name) if ["behavior", "-ms-behavior", "-moz-binding"].iter().any(|b| name.eq_ignore_ascii_case(b)) => r.ie_script = true,
            Token::Function(name) => {
                let l = loads_by_string(&name);
                if l {
                    r.loaders.push(format!("{}()", name.to_ascii_lowercase()));
                }
                nested(p, r, loader || l, false)?;
            }
            Token::ParenthesisBlock | Token::SquareBracketBlock => nested(p, r, loader, false)?,
            Token::CurlyBracketBlock => {
                nested(p, r, false, false)?;
                if let Some((s, false)) = rule.take() {
                    r.rules.push(s..p.position().byte_index());
                }
                rule = None;
            }
            _ => {}
        }
    }
    if let Some((s, true)) = rule {
        r.rules.push(s..p.position().byte_index());
    }
    Ok(())
}

/// The argument of `url(` written as a function (`url("x")`, `url( 'x' )`): its strings.
fn css_url_args(p: &mut cssparser::Parser<'_>, r: &mut CssRefs) -> Result<()> {
    loop {
        let start = p.position().byte_index();
        let tok = match p.next_including_whitespace_and_comments() {
            Ok(t) => t.clone(),
            Err(_) => return Ok(()),
        };
        if let cssparser::Token::QuotedString(v) = tok {
            r.urls.push((start..p.position().byte_index(), v.to_string(), true));
        }
    }
}

/// A target as a URL parser reads it: without tabs and line breaks.
fn css_reference(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r' | '\x0c')).collect::<String>().trim().to_string()
}

/// A string for CSS, in double quotes.
fn css_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            // as hex escapes: line ends, controls and `<` (no `</style` in a <style> block)
            c if c.is_control() || c == '<' => out.push_str(&format!("\\{:x} ", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// CSS with each `url(…)` target passed through `f` (`Some` replaces it, `None` keeps it) and
/// each string a loader takes (`image-set("…")`, `@import "…"`) emptied when `link_allowed`
/// refuses it. The second value counts what was emptied that way.
fn rewrite_css_urls(css: &str, f: &mut dyn FnMut(&str) -> Option<String>) -> Result<(String, usize)> {
    let refs = css_refs(css)?;
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (range, target, quoted) in refs.urls {
        if let Some(new) = f(&target) {
            // unquoted only where that reads back the same
            let bare = !new.chars().any(|c| c.is_whitespace() || c.is_control() || "()'\"\\".contains(c));
            edits.push((range, if quoted { css_string(&new) } else if bare { format!("url({new})") } else { format!("url({})", css_string(&new)) }));
        }
    }
    let mut emptied = 0;
    for (range, s) in refs.strings {
        if !link_allowed(&css_reference(&s)) {
            edits.push((range, "\"\"".into()));
            emptied += 1;
        }
    }
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(css.len());
    let mut pos = 0;
    for (r, new) in edits {
        if r.start < pos {
            continue;
        }
        out.push_str(&css[pos..r.start]);
        out.push_str(&new);
        pos = r.end;
    }
    out.push_str(&css[pos..]);
    Ok((out, emptied))
}

/// The fonts SVG text is drawn with (none without the `svg` feature).
#[cfg(feature = "svg")]
type Fonts = Arc<resvg::usvg::fontdb::Database>;
#[cfg(not(feature = "svg"))]
struct Fonts;

/// SVG to PNG at twice the display size; returns PNG and display size.
#[cfg(feature = "svg")]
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
    let tree = resvg::usvg::Tree::from_data(bytes, &opt).map_err(|e| Error::new(ErrorKind::Asset, format!("invalid SVG: {e}")))?;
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
        bail!(Limit, "SVG too large to rasterize ({pw}×{ph} pixels)");
    }
    *pixels += u64::from(pw) * u64::from(ph);
    if *pixels > MAX_SVG_PIXELS_TOTAL {
        bail!(Limit, "the SVG images of the mail need more than {MAX_SVG_PIXELS_TOTAL} pixels together");
    }
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or_else(|| Error::new(ErrorKind::Limit, "SVG too large"))?;
    let t = resvg::tiny_skia::Transform::from_scale(pw as f32 / sw, ph as f32 / sh);
    resvg::render(&tree, t, &mut pixmap.as_mut());
    let png = pixmap.encode_png().map_err(|e| Error::new(ErrorKind::Asset, format!("PNG encoding: {e}")))?;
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
    fonts: &Fonts,
    pixels: &mut u64,
) -> Result<(InlineImage, u32, u32)> {
    let (bytes, ct) = match data_uri(src) {
        Some((b, m)) => (b, Some(m)),
        None => {
            if is_remote(src) {
                bail!(Asset, "is a remote reference; add the image as an asset or use images as links");
            }
            let a = assets.get(src).ok_or_else(|| Error::new(ErrorKind::Asset, "is not among the assets"))?;
            (a.bytes.clone(), a.media_type.clone())
        }
    };
    #[cfg(not(feature = "svg"))]
    if is_svg(&bytes, ct.as_deref(), src) {
        let _ = (fonts, pixels);
        bail!(Asset, "is an SVG image; build i3cm-text with the feature `svg`, or use PNG");
    }
    #[cfg(feature = "svg")]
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
    let size = imagesize::blob_size(&bytes).map_err(|_| Error::new(ErrorKind::Asset, "not an image"))?;
    let mime = match imagesize::image_type(&bytes) {
        Ok(imagesize::ImageType::Png) => "image/png",
        Ok(imagesize::ImageType::Jpeg) => "image/jpeg",
        Ok(imagesize::ImageType::Gif) => "image/gif",
        Ok(imagesize::ImageType::Webp) => "image/webp",
        _ => bail!(Asset, "unsupported image type (PNG, JPEG, GIF, WebP or SVG)"),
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

#[cfg(not(feature = "svg"))]
fn font_db(_: &Assets) -> Fonts {
    Fonts
}

#[cfg(feature = "svg")]
fn font_db(assets: &Assets) -> Fonts {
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
        Ok((_, d)) => bail!(Limit, "{what}: HTML nested {d} levels deep; at most {MAX_HTML_DEPTH}"),
        Err(crate::htmltext::Refused::TooDeep) => bail!(Limit, "{what}: HTML nested more than {} levels deep; at most {MAX_HTML_DEPTH}", crate::htmltext::MAX_DEPTH),
        Err(r) => bail!(Limit, "{what}: HTML too large to read ({r:?})"),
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
    let first_error: RefCell<Option<Error>> = RefCell::new(None);
    let style_block = RefCell::new(String::new());
    // every <style> text in order, as css-inline joins them
    let all_styles = RefCell::new(String::new());

    // pass 1: remove active content, collect stylesheets, check CSS names before css-inline
    // writes them
    let pass1 = rewrite_str(
        doc,
        settings(vec![
            text!("style", |t| {
                style_block.borrow_mut().push_str(t.as_str());
                if t.last_in_text_node() {
                    let css = std::mem::take(&mut *style_block.borrow_mut());
                    if let Err(e) = check_css_names(&css, "<style>") {
                        first_error.borrow_mut().get_or_insert(e);
                    }
                    let mut all = all_styles.borrow_mut();
                    all.push_str(&css);
                    all.push('\n');
                }
                Ok(())
            }),
            element!("*[style]", |el| {
                let raw = el.get_attribute("style").unwrap_or_default();
                let r = match decode_attr(&raw) {
                    Some(css) => check_css_names(&css, "style attribute"),
                    None => Err(Error::new(ErrorKind::Content, "a style attribute holds a character reference that cannot be read safely; write the character itself")),
                };
                if let Err(e) = r {
                    first_error.borrow_mut().get_or_insert(e);
                }
                Ok(())
            }),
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
    if let Some(e) = first_error.into_inner() {
        return Err(e);
    }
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
            bail!(Asset, "stylesheet {href} is a remote reference; add it as an asset");
        }
        let a = assets.get(&href).ok_or_else(|| Error::new(ErrorKind::Asset, format!("stylesheet {href} is not among the assets")))?;
        let raw = String::from_utf8_lossy(&a.bytes);
        // relative targets of a stylesheet in a folder are relative to that folder
        let dir = super::normalize_name(&href).rsplit_once('/').map(|(d, _)| d.to_string());
        let raw = match &dir {
            Some(dir) => {
                rewrite_css_urls(&raw, &mut |t| {
                    let t = css_reference(t);
                    let scheme = t.find(':').is_some_and(|c| !t[..c].contains('/'));
                    (!(t.is_empty() || t.starts_with(['#', '/']) || scheme || is_remote(&t))).then(|| super::normalize_name(&format!("{dir}/{t}")))
                })
                .map_err(|e| e.within(&format!("stylesheet {href}")))?
                .0
            }
            None => raw.into_owned(),
        };
        check_css_names(&raw, &format!("stylesheet {href}"))?;
        let (css, stripped) = strip_font_rules(&raw).map_err(|e| e.within(&format!("stylesheet {href}")))?;
        if stripped {
            warnings.push(format!("web-font rules removed from {href}"));
        }
        extra_css.push_str(&css);
        extra_css.push('\n');
    }
    // the CSS css-inline reads as one text: a declaration split across two sources is checked too
    check_css_names(&format!("{}{extra_css}", all_styles.into_inner()), "CSS")?;

    // pass 2: inline CSS, keep <style> blocks for @media and dark mode
    let inliner = css_inline::CSSInliner::options()
        .keep_style_tags(true)
        .load_remote_stylesheets(false)
        // with images as links, linked stylesheets stay links (with embedding they were read
        // from the assets above)
        .keep_link_tags(!embed)
        .extra_css((!extra_css.is_empty()).then(|| extra_css.into()))
        .build();
    let inlined = inliner.inline(&pass1).map_err(|e| Error::new(ErrorKind::Content, format!("CSS inlining failed: {e}")))?;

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
    // an image as an inline part: its content id and display size (one part per source and size)
    let embed_image = |src: &str, w: Option<u32>, h: Option<u32>| -> Result<(String, u32, u32)> {
        // `./a.png` and `a.png` are one asset, so one part
        let name = if src.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) { src.to_string() } else { super::normalize_name(src) };
        let key = format!("{name}|{w:?}|{h:?}");
        let mut c = cache.borrow_mut();
        if !c.contains_key(&key) {
            let n = c.len() + 1;
            if n > MAX_IMAGES {
                bail!(Limit, "more than {MAX_IMAGES} different images");
            }
            let (img, dw, dh) = load_image(src, w, h, n, assets, &fonts, &mut pixels.borrow_mut())?;
            if img.filename.ends_with(".png") && is_svg(&[], None, src) {
                *svg_seen.borrow_mut() = true;
            }
            let mut u = used.borrow_mut();
            u.push(img);
            c.insert(key.clone(), (u.len() - 1, dw, dh));
        }
        let (i, dw, dh) = c[&key];
        Ok((used.borrow()[i].cid.clone(), dw, dh))
    };
    // the url() targets of CSS: dangerous ones emptied; when embedding, local images embedded and
    // remote ones an error (as links, both are left as they are)
    let css = |css: &str, block: bool| -> Result<String> {
        // web fonts and imports of a <style> block go when embedding, as in stylesheet assets
        let stripped;
        let css = if block && embed {
            let (c, any) = strip_font_rules(css)?;
            if any {
                removed.borrow_mut().push("web-font rules of <style>".into());
            }
            stripped = c;
            stripped.as_str()
        } else {
            css
        };
        let mut err = None;
        let (out, emptied) = rewrite_css_urls(css, &mut |raw| {
            let t = css_reference(raw);
            let t = t.as_str();
            let lower = t.to_ascii_lowercase();
            let scheme = t.find(':').filter(|&c| !t[..c].contains('/')).map(|c| &lower[..c]);
            if lower.starts_with("data:image/") {
                // an image as data, also SVG: CSS does not run it
                None
            } else if !link_allowed(t) {
                removed.borrow_mut().push("dangerous CSS url()".into());
                Some(String::new())
            } else if t.is_empty() || t.starts_with('#') || matches!(scheme, Some("cid" | "about" | "tel" | "mailto")) || !embed {
                // with images as links a local or remote target is left as it is
                None
            } else if is_remote(t) || scheme.is_some() {
                // any other scheme (`https:/x`, `ftp:`) leaves the mail
                err.get_or_insert(Error::new(ErrorKind::Asset, format!("CSS url({t}) is a remote reference; add it as an asset or use images as links")));
                None
            } else {
                match embed_image(t, None, None) {
                    Ok((cid, _, _)) => Some(format!("cid:{cid}")),
                    Err(e) => {
                        err.get_or_insert(e.within(&format!("CSS url({t})")));
                        None
                    }
                }
            }
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        if emptied > 0 {
            removed.borrow_mut().push("dangerous CSS string reference".into());
        }
        if embed {
            // references by string are not followed: only url() is embedded
            if let Some(f) = css_refs(&out)?.loaders.into_iter().next() {
                bail!(Content, "CSS {f} is not supported when embedding images; use url()");
            }
        }
        Ok(out)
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
            // `<image>` is `<img>` to a browser; the HTML parser has renamed every real one by now
            element!("image", |el| {
                removed.borrow_mut().push("<image>".into());
                el.remove();
                Ok(())
            }),
            // with `Embed` stylesheets are inlined by now; any other link (preload, icon) would load
            element!("link", |el| {
                if embed {
                    removed.borrow_mut().push("<link> elements".into());
                    el.remove();
                }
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
                    if embed && EMBED_DROPPED.contains(&l.as_str()) {
                        removed.borrow_mut().push(format!("{l}= attribute"));
                        el.remove_attribute(&n);
                        continue;
                    }
                    if URL_ATTRS.contains(&l.as_str()) || l.ends_with(":href") {
                        // as a client decodes it; where that cannot be told, the attribute goes
                        let Some(value) = decode_attr(&el.get_attribute(&n).unwrap_or_default()) else {
                            removed.borrow_mut().push(format!("unreadable {l}="));
                            el.remove_attribute(&n);
                            continue;
                        };
                        if !link_allowed(&value) {
                            removed.borrow_mut().push(format!("dangerous {l}="));
                            el.remove_attribute(&n);
                        } else if embed && LOADED_ATTRS.contains(&l.as_str()) && !(l == "src" && el.tag_name() == "img") {
                            let lower = value.trim().to_ascii_lowercase();
                            if loads_from_outside(&value) {
                                fail(Error::new(ErrorKind::Asset, format!("{l} {value} is a remote reference; add it as an asset or use images as links")));
                            } else if !(lower.is_empty() || lower.starts_with('#') || lower.starts_with("cid:") || lower.starts_with("data:")) {
                                // a local name (`<td background="bg.png">`) is embedded like an image
                                match embed_image(value.trim(), None, None) {
                                    Ok((cid, _, _)) => el.set_attribute(&n, &format!("cid:{cid}"))?,
                                    Err(e) => fail(e.within(&format!("{l} {value}"))),
                                }
                            }
                        }
                    } else if l == "style" {
                        // decoded as a client decodes it; where that cannot be told, refused
                        let Some(value) = decode_attr(&el.get_attribute(&n).unwrap_or_default()) else {
                            fail(Error::new(
                                ErrorKind::Content,
                                "CSS inlined into a style attribute holds `&` before a name a client may read as a character reference \
                                 (`&copy`, `&ouml;`); write the character itself, or `\\26 ` for `&` in CSS",
                            ));
                            continue;
                        };
                        match css(&value, false) {
                            // always written back, with `&` escaped (lol_html escapes only `"`), so
                            // that the client decodes exactly the text that was checked
                            Ok(new) => el.set_attribute(&n, &new.replace('&', "&amp;"))?,
                            Err(e) => fail(e),
                        }
                    }
                }
                Ok(())
            }),
            text!("style", |t| {
                // the text of a <style> comes in pieces: collected, then written as one
                style_text.borrow_mut().push_str(t.as_str());
                if t.last_in_text_node() {
                    let raw = std::mem::take(&mut *style_text.borrow_mut());
                    match css(&raw, true) {
                        // the text is written raw: it must not end the element itself
                        Ok(new) if ends_style(&new) => {
                            fail(Error::new(ErrorKind::Content, "a <style> block would end early after rewriting"));
                            t.remove();
                        }
                        Ok(new) => t.replace(&new, ContentType::Html),
                        Err(e) => fail(e),
                    }
                } else {
                    t.remove();
                }
                Ok(())
            }),
            element!("img", |el| {
                if !el.has_attribute("alt") {
                    *missing_alt.borrow_mut() += 1;
                }
                let Some(src) = decode_attr(&el.get_attribute("src").unwrap_or_default()) else {
                    fail(Error::new(ErrorKind::Content, "an image src holds a character reference that cannot be read safely; write the character itself"));
                    return Ok(());
                };
                if src.is_empty() || src.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("cid:")) || failure.borrow().is_some() {
                    return Ok(());
                }
                if !embed {
                    if !is_remote(&src) && !src.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
                        *failure.borrow_mut() =
                            Some(Error::new(ErrorKind::Asset, format!("image {src}: as a link, an image needs an absolute URL")));
                    }
                    return Ok(());
                }
                let (w, h) = (px(el.get_attribute("width")), px(el.get_attribute("height")));
                let (cid, dw, dh) = match embed_image(&src, w, h) {
                    Ok(r) => r,
                    Err(e) => {
                        fail(e.within(&format!("image {src}")));
                        return Ok(());
                    }
                };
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
        ])
        // a conditional comment (`<!--[if mso]>`) is HTML to Outlook that no check here saw: with
        // `Embed` it goes (it may load anything); with `Link` it stays unless it holds something
        // active. Other comments go.
        .append_document_content_handler(doc_comments!(|c| {
            let text = c.text().to_string();
            let t = text.trim();
            let lower = t.to_ascii_lowercase();
            if !lower.starts_with("[if") && lower != "<![endif]" && lower != "[endif]" {
                c.remove();
                return Ok(());
            }
            // kept with `Link`: the closer of `<!--[if !mso]><!-->` (`<!--<![endif]-->`), its
            // opener, and a whole `<!--[if …]>…<![endif]-->` whose markup is harmless
            let keep = !embed
                && (lower == "<![endif]"
                    || lower == "[endif]"
                    || lower.ends_with("><!")
                    || (lower.ends_with("<![endif]") && t.find("]>").is_some_and(|i| i + 2 <= t.len() - 9 && conditional_ok(&t[i + 2..t.len() - 9]))));
            if !keep {
                removed.borrow_mut().push("conditional comments".into());
                c.remove();
            }
            Ok(())
        })),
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
    #[cfg(feature = "svg")]
    let no_fonts = fonts.is_empty();
    #[cfg(not(feature = "svg"))]
    let no_fonts = false;
    if svg_seen.into_inner() && no_fonts {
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
        assert!(e.message.starts_with("layout.html: "), "{e}");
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
            "<style>p { background: url('https://evil.example/t.gif') }</style><p>x</p>",
            "<p style=\"background:url(//evil.example/t.gif)\">x</p>",
            "<table background=\"https://evil.example/t.gif\"><tr><td>x</td></tr></table>",
            "<style>p { background: image-set('https://evil.example/t.gif' 1x) }</style><p>x</p>",
            "<video poster=\"https://evil.example/t.gif\"></video>",
        ] {
            let e = render(&Body::new(Format::Html, body), &Data::Null, &Assets::default()).unwrap_err();
            assert!(e.message.contains("remote reference") || e.message.contains("not supported when embedding"), "{body}: {e}");
            let mut t = Body::new(Format::Html, body);
            t.images = Images::Link;
            render(&t, &Data::Null, &Assets::default()).unwrap();
        }
    }

    #[test]
    fn css_urls_are_checked_embedded_or_refused() {
        let mut a = Assets::default();
        a.insert("bg.png", PNG_1X1.to_vec(), None);
        // dangerous targets go, in style attributes and blocks, also behind entities
        let body = "<style>p { background: url( \"javascript:alert(1)\" ) } td { background: url(vbscript:x) }</style>\
                    <p style=\"background:url(&#106;avascript:x)\">a</p><td style=\"background-image:url('data:text/html,x')\">b</td>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        let h = r.html.unwrap().to_ascii_lowercase();
        assert!(!h.contains("javascript") && !h.contains("vbscript") && !h.contains("data:text"), "{h}");
        assert!(r.warnings.iter().any(|w| w.contains("dangerous CSS url()")), "{:?}", r.warnings);
        // a local image is embedded, once, in both places
        let body = "<style>@media (min-width: 600px) { .x { background: url(bg.png) } }</style><p class=\"y\" style=\"background:url('./bg.png')\">a</p>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        let h = r.html.unwrap();
        assert_eq!(r.images.len(), 1);
        assert_eq!(h.matches("cid:img1").count(), 2, "{h}");
        // missing, or local as links: errors with their kind
        let e = render(&Body::new(Format::Html, "<p style=\"background:url(nope.png)\">a</p>"), &Data::Null, &a).unwrap_err();
        assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Asset, "CSS url(nope.png): is not among the assets"));
        let mut t = Body::new(Format::Html, "<p style=\"background:url(bg.png)\">a</p>");
        t.images = Images::Link;
        assert!(render(&t, &Data::Null, &a).unwrap().html.unwrap().contains("url(bg.png)"));
        // fonts and imports of a <style> block go when embedding, comments and strings are no references
        a.insert("f.woff2", b"wOF2".to_vec(), None);
        let body = "<style>@import url(https://fonts.example/css);@font-face{font-family:F;src:url(f.woff2)}\
                    /* old: url(old.png) */ p{color:red;font-family:\"url(x.png)\"}</style><p>x</p>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        assert!(!r.html.as_ref().unwrap().contains("@font-face") && r.images.is_empty(), "{:?}", r.html);
        assert!(r.warnings.iter().any(|w| w.contains("web-font rules of <style>")), "{:?}", r.warnings);
        // SVG as data and schemes stay
        let body = "<p style=\"background:url('data:image/svg+xml,%3Csvg%3E%3C/svg%3E');cursor:url(about:blank)\">a</p>";
        let h = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap().html.unwrap();
        assert!(h.contains("data:image/svg+xml") && h.contains("about:blank"), "{h}");
        // fragments and data: images stay
        let body = "<p style=\"filter:url(#f);background:url(data:image/png;base64,iVBORw0KGgo=)\">a</p>";
        let h = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap().html.unwrap();
        assert!(h.contains("url(#f)") && h.contains("url(data:image/png"), "{h}");
        // escapes are read as a browser reads them: the target behind them is checked
        for images in [Images::Embed, Images::Link] {
            for body in ["<p style=\"background:url(\\68 ttps://evil.example/t.gif)\">x</p>", "<style>p{background:u\\72l(javascript:x)}</style><p>x</p>"] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                assert!(blocked(&render(&t, &Data::Null, &a), images), "{body}");
            }
        }
    }

    /// Nothing hostile survives: an error, or HTML (as a client decodes it) without `javascript:`
    /// and, when embedding, without the remote host.
    fn blocked(r: &Result<Parts>, images: Images) -> bool {
        match r {
            Err(_) => true,
            Ok(p) => {
                let h = decode_entities(p.html.as_deref().unwrap_or_default()).to_ascii_lowercase();
                !h.contains("javascript:") && (images == Images::Link || !h.contains("evil.example"))
            }
        }
    }

    #[test]
    fn css_references_cannot_hide_behind_comments_strings_or_entities() {
        let mut a = Assets::default();
        a.insert("logo.png", PNG_1X1.to_vec(), None);
        for body in [
            "<style>/* url(# */ a{background:url(https://evil.example/p.png)}</style><p>x</p>",
            "<style>/* url(cid: */ a{background:url(https://evil.example/p.png)}</style><p>x</p>",
            "<style>b{content:\"url(#\"} a{background:url(https://evil.example/p.png)}</style><p>x</p>",
            "<p style=\"/* url(# */ background:url(https://evil.example/p.png)\">x</p>",
            "<p style=\"font-family:'url(#'; background:url(https://evil.example/p.png)\">x</p>",
            "<style>a{background:url(\"#\n);} b{background:url(https://evil.example/p.png)} c{d:\"}</style><p>x</p>",
            "<p style=\"background:url(https:/evil.example/p.png)\">x</p>",
            "<style>/* don't */ @\\69mport \"https://evil.example/a.css\";</style><p>x</p>",
            "<p style=\"background:image-set('https:/evil.example/p.png' 1x)\">x</p>",
            "<p style=\"background:image-set('logo.png' 1x)\">x</p>",
        ] {
            let e = render(&Body::new(Format::Html, body), &Data::Null, &a);
            assert!(blocked(&e, Images::Embed), "{body}: {:?}", e.map(|p| p.html));
        }
        for body in [
            "<style>/* url(# */ a{background:url(javascript:alert(1))}</style><p>x</p>",
            "<p style=\"color:url(javascript:1);background:&amp;#117;rl(javascript:alert(1))\">x</p>",
            "<p style=\"list-style:url(logo.png);background:&amp;#117;rl(javascript:alert(1))\">x</p>",
        ] {
            for images in [Images::Embed, Images::Link] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                if let Ok(p) = render(&t, &Data::Null, &a) {
                    // as a mail client reads the attribute: entities decoded once
                    let h = decode_entities(&p.html.unwrap()).to_ascii_lowercase();
                    assert!(!h.contains("url(javascript"), "{body}: {h}");
                }
            }
        }
        for body in [
            "<style>a{}</sty@import x;le><img src=https://evil.example/p.png onerror=alert(1)><script>alert(2)</script> </style><p>x</p>",
            "<style>a{}</sty@font-face{}le><script>alert(2)</script> </style><p>x</p>",
        ] {
            if let Ok(p) = render(&Body::new(Format::Html, body), &Data::Null, &a) {
                // what follows stays text of the <style>: its end comes after it
                let h = p.html.unwrap().to_ascii_lowercase();
                assert!(h.find("<script") < h.find("</style>"), "{body}: {h}");
            }
        }
        for body in [
            "<style>a{content:\"x\x0c} b{background:url(https://evil.example/p.png)} c{d:\"}</style><p>x</p>",
            "<p style=\"content:'x&#12;;background:url(https://evil.example/p.png);d:'\">x</p>",
            "<p style=\"content:'x&#13;;background:url(https://evil.example/p.png);d:'\">x</p>",
            "<style>/* ' */ a{content:\"/*\";background-image:image-set(\"https://evil.example/p.png\" 1x);x:\"*/\"}</style><p>x</p>",
            "<style>a{content:\"/*\\\"\";background-image:image-set(\"https://evil.example/p.png\" 1x);x:\"*/\"}</style><p>x</p>",
            "<style>/* ' */ @x \"/*\"; @\\69mport \"https://evil.example/a.css\"; @y \"*/\";</style><p>x</p>",
        ] {
            let e = render(&Body::new(Format::Html, body), &Data::Null, &a);
            assert!(blocked(&e, Images::Embed), "{body}: {:?}", e.map(|p| p.html));
        }
        for images in [Images::Embed, Images::Link] {
            for body in [
                "<p style=\"x:\\22;background:u\\72l(https://evil.example/p.png)\">x</p>",
                "<style>a{x:\\22;background:u\\72l(https://evil.example/p.png)}</style><p>x</p>",
                "<p style=\"x:\\2f\\2a;background:u\\72l(https://evil.example/p.png)\">x</p>",
                "<p style=\"background:\u{e4}url(# url(https://evil.example/p.png))\">x</p>",
                "<p style=\"x:\\22;background:u\\72l(javascript:alert(1))\">x</p>",
                "<style>a{background:url(\u{a0}\"#)\"\n;} b{background:url(https://evil.example/p.png)}</style><p>x</p>",
                "<p style=\"background:url(\u{b}'#)'&#10;;background:url(https://evil.example/p.png)\">x</p>",
            ] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                let e = render(&t, &Data::Null, &a);
                assert!(blocked(&e, images), "{body}: {:?}", e.map(|p| p.html));
            }
        }
        for images in [Images::Embed, Images::Link] {
            for body in [
                "<p style=\"content:'a\\&#13;&#10;b'; background:url(https://evil.example/p.png) /*'*/\">x</p>",
                "<p style=\"content:'a\\&#13;&#10;b'; background:url(javascript:alert(1)) /*'*/\">x</p>",
            ] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                if let Ok(p) = render(&t, &Data::Null, &a) {
                    let h = decode_entities(&p.html.unwrap());
                    assert!(!h.contains("javascript") && (images == Images::Link || !h.contains("evil.example")), "{body}: {h}");
                }
            }
        }
        // what mail frameworks write passes
        for (body, images) in [
            ("<style>.w-1\\/2{width:50%} .\\32xl\\:block{display:block} p{color:red\\9}</style><p>x</p>", Images::Embed),
            ("<p style=\"background:url(&quot;data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg'></svg>&quot;)\">x</p>", Images::Embed),
            ("<p style=\"background:url('https://x.example/a(1).png')\">x</p>", Images::Link),
            ("<p style=\"background:url(&quot;https://x.example/it's.png&quot;)\">x</p>", Images::Link),
        ] {
            let mut t = Body::new(Format::Html, body);
            t.images = images;
            render(&t, &Data::Null, &a).unwrap_or_else(|e| panic!("{body}: {e}"));
        }
        // a name spelled with escapes is read as such when embedding
        let e = render(&Body::new(Format::Html, "<style>a{background:image\\-set('https://evil.example/p.png' 1x)}</style><p>x</p>"), &Data::Null, &a);
        assert!(e.is_err());
        // an escaped `-` or other letters in a selector pass
        render(&Body::new(Format::Html, "<style>.\\-neg{margin:-1px} .\\61 bc{x:y}</style><p>x</p>"), &Data::Null, &a).unwrap();
        // legitimate escapes pass; an @import string with `;` is stripped whole
        let r = render(&Body::new(Format::Html, "<style>.sm\\:block{display:block} p::before{content:\"\\201C\"}</style><p class=\"y\" style=\"background:url(logo.png)\">x</p>"), &Data::Null, &a).unwrap();
        assert_eq!(r.images.len(), 1);
        let r = render(&Body::new(Format::Html, "<style>@import url(\"a;b\");c{background:url(logo.png)}</style><p>x</p>"), &Data::Null, &a).unwrap();
        assert!(r.html.unwrap().contains("c{background:url(cid:img1)}"));
        // strings are no rules and no references
        let r = render(&Body::new(Format::Html, "<style>p::before{content:\"@import https://x.example\"} p{color:red}</style><p>x</p>"), &Data::Null, &a).unwrap();
        assert!(r.html.unwrap().contains("p{color:red}") && r.warnings.is_empty(), "{:?}", r.warnings);
        // character references a client reads otherwise than a simple decoder
        for images in [Images::Embed, Images::Link] {
            for body in [
                "<style>p{x:\"a&#39z ; background:url(https://evil.example/p.png) ; y: &#39z\"}</style><p>x</p>",
                "<style>p{x: &quot= ; background:url(javascript:alert(1)) ; y: &quot= }</style><p>x</p>",
                "<style>p{background:url(&#106avascript:alert(1))}</style><p>x</p>",
                "<style>p{color:red}</style><p style=\"x:'a&amp;#39z;background:url(https://evil.example/p.png);y:&amp;#39z'\">x</p>",
                "<!--[if mso]><style>p{background:url(https://evil.example/x.png)}</style><v:image src=\"https://evil.example/y.png\"/><![endif]--><p>x</p>",
            "<!--[if mso]><a href=\"jav&#x61;script:alert(1)\">x</a><![endif]--><p>x</p>",
            "<!--[if mso]><img src=x onerror=alert(1)><![endif]--><p>x</p>",
            ] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                let e = render(&t, &Data::Null, &a);
                assert!(blocked(&e, images), "{body}: {:?}", e.map(|p| p.html));
            }
        }
        // loads outside CSS: links, candidate lists, legacy attributes, remote forms a URL parser
        // reads as remote
        let mut e = a.clone();
        e.insert("logo.png", PNG_1X1.to_vec(), None);
        for body in [
            "<link rel=\"stylesheet&#32;\" href=\"https://evil.example/x.css\"><p>a</p>",
            "<link rel=\"preload\" as=\"image\" href=\"https://evil.example/x.png\"><p>a</p>",
            "<image srcset=\"https://evil.example/t.png 1x\">",
            "<image srcset=\"logo.png 1x, https://evil.example/t.png 2x\" src=\"logo.png\">",
            "<img src=\"logo.png\" alt=\"\" lowsrc=\"https://evil.example/b.png\">",
            "<picture><table><source srcset=\"logo.png 1x, https://evil.example/t.png 2x\"></table><img src=\"logo.png\" alt=\"\"></picture>",
            "<video poster=\"https:/evil.example/x.png\"></video>",
            "<video poster=\"https:\\\\evil.example/x.png\"></video>",
            "<video poster=\"ht&#10;tps://evil.example/x.png\"></video>",
            "<video src=\"&#1;https://evil.example/x.mp4\"></video>",
            "<table background=\"\\\\evil.example\\x.png\"></table>",
            "<video poster=\"ftp://evil.example/x.png\"></video>",
            "<a href=\"https://ok.example/\" ping=\"https://evil.example/p\" attributionsrc=\"https://evil.example/a\">a</a>",
        ] {
            let r = render(&Body::new(Format::Html, body), &Data::Null, &e);
            assert!(blocked(&r, Images::Embed), "{body}: {:?}", r.map(|p| p.html));
        }
        // names css-inline would write unescaped into a style attribute
        for images in [Images::Embed, Images::Link] {
            for body in [
                "<style>a{ x\\22 href\\3d \\26 \\23 106avascript\\3a alert\\28 1\\29 \\20 y: 1 }</style><a>click</a>",
                "<style>a{color:red}</style><a style=\"x\\22 href\\3d \\26 \\23 106avascript\\3a alert\\28 1\\29 \\20 y: 1\">c</a>",
                "<style>video{ x\\22 poster\\3d \\26 \\23 104ttps\\3a \\2f \\2f evil\\2e example\\2f p\\2e png\\20 y: 1 }</style><video></video>",
                "<style>p{color:red}</style><p style=\"x\\22 \\3e \\3c image\\20 src\\3d \\26 \\23 104ttps\\3a \\2f \\2f evil\\2e example\\2f i\\2e png\\3e \\3c p\\20 y:1\">x</p>",
                "<style>p{color:red}</style><p style=\"x&#92;22 href&#92;3d y:1\">x</p>",
            ] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                let r = render(&t, &Data::Null, &a);
                assert_eq!(r.as_ref().map_err(|e| e.kind).err(), Some(ErrorKind::Content), "{body}: {:?}", r.map(|p| p.html));
            }
        }
        // the same from merge data
        let mut t = Body::new(Format::Html, "<style>span{font-weight:bold}</style><span style=\"color:{{ c }}\">x</span>");
        t.placeholders = true;
        let c = "red;x\\22 \\3e \\3c a\\20 href\\3d \\26 \\23 106avascript\\3a alert\\28 1\\29 \\3e Click\\3c \\2f a\\3e \\3c p\\20 y:1";
        assert_eq!(render(&t, &serde_json::json!({ "c": c }), &a).unwrap_err().kind, ErrorKind::Content);
        // local names in loaded attributes are embedded; an image name with `&`
        let mut e2 = Assets::default();
        e2.insert("bg.png", PNG_1X1.to_vec(), None);
        e2.insert("R&D.png", PNG_1X1.to_vec(), None);
        let r = render(&Body::new(Format::Html, "<table background=\"bg.png\"><tr><td><img alt=\"\" src=\"R&amp;D.png\"></td></tr></table>"), &Data::Null, &e2).unwrap();
        assert_eq!(r.images.len(), 2, "{:?}", r.html);
        assert!(r.html.unwrap().contains("background=\"cid:img"));
        // a style attribute css-inline merged keeps a plain `&`
        for body in [
            "<style>p{background:url(https://e.example/i.png?a=1&b=2)}</style><p>x</p>",
            "<style>p{font-family:\"A&B\", serif}</style><p>x</p>",
            "<style>p{color:red}</style><p style=\"content:'R&amp;D'\">x</p>",
        ] {
            let mut t = Body::new(Format::Html, body);
            t.images = Images::Link;
            render(&t, &Data::Null, &a).unwrap_or_else(|e| panic!("{body}: {e}"));
        }
        let r = render(&Body::new(Format::Html, "<style>p{color:red}</style><p style=\"background:url(logo.png?v=1&amp;x=2)\">x</p>"), &Data::Null, &e);
        assert_eq!(r.unwrap().images.len(), 1);
        // a declaration split across two sources; conditional comments with active content
        for images in [Images::Embed, Images::Link] {
            for body in [
                "<style>p{x\\22 title\\3d pwned\\20 data-y</style><style>:1}</style><p>hi</p>",
                "<style>p{x\\22 title\\3d pwned\\20 data-y/*</style><style>*/:1}</style><p>hi</p>",
            ] {
                let mut t = Body::new(Format::Html, body);
                t.images = images;
                assert!(render(&t, &Data::Null, &a).is_err(), "{body}");
            }
        }
        for body in [
            "<!--[if mso]><a href=\"&#106avascript:alert(1)\">x</a><![endif]--><p>x</p>",
            "<!--[if IE]><img src=\"https://e.example/x.png\" onerror =\"alert(1)\"><![endif]--><p>x</p>",
            "<!--[if mso]><a href=\"file://attacker.example/x\">x</a><![endif]--><p>x</p>",
            "<!--[if mso]><v:fill src=\"\\\\attacker.example\\share\\x.png\"/><![endif]--><p>x</p>",
            "<!--[if mso]><iframe src=\"https://e.example/\"></iframe><![endif]--><p>x</p>",
            "<!--[if mso]><p style=\"width:expr/**/ession(alert(1))\">x</p><![endif]--><p>x</p>",
            "<!--[if mso]><p style=\"behavior:url(x.htc)\">x</p><![endif]--><p>x</p>",
            "<!--[if mso]><a title=\"-->\" href=\"javascript:alert(1)\" x=\"<![endif]--><p>x</p>",
        ] {
            let mut t = Body::new(Format::Html, body);
            t.images = Images::Link;
            let h = render(&t, &Data::Null, &a).unwrap().html.unwrap();
            assert!(!h.contains("[if"), "{body}: {h}");
        }
        // ordinary Outlook markup stays with `Link`: a VML button, the `[if !mso]` pair
        let body = "<!--[if mso]><v:roundrect href=\"https://shop.example/online?utm_source=nl\" style=\"height:40px;v-text-anchor:middle\"><w:anchorlock/><center>Only today: on=1</center></v:roundrect><![endif]-->\
                    <!--[if !mso]><!--><p>not outlook</p><!--<![endif]--><p>all</p>";
        let mut t = Body::new(Format::Html, body);
        t.images = Images::Link;
        let h = render(&t, &Data::Null, &a).unwrap().html.unwrap();
        assert!(h.contains("v:roundrect") && h.contains("<!--[if !mso]><!-->") && h.contains("<!--<![endif]-->"), "{h}");
        // escaped class names before a pseudo-class are no property names
        render(&Body::new(Format::Html, "<style>.before\\:content-\\[\\'\\'\\]:before{content:\"\"} .foo\\ bar:hover{color:red}</style><p>x</p>"), &Data::Null, &a).unwrap();
        // with `Link` an MSO conditional comment without active content stays
        let mut t = Body::new(Format::Html, "<!--[if mso]><table><tr><td style=\"width:600px\"><![endif]--><p>x</p><!--[if mso]></td></tr></table><![endif]-->");
        t.images = Images::Link;
        assert_eq!(render(&t, &Data::Null, &a).unwrap().html.unwrap().matches("[if mso]").count(), 2);
        // plain references and a lookalike end tag stay fine
        let h = render(&Body::new(Format::Html, "<style>a{content:\"</stylex\"}</style><p style=\"font-family:&quot;Arial&quot;\">R &amp; D</p>"), &Data::Null, &a).unwrap().html.unwrap();
        assert!(h.contains("&quot;Arial&quot;") || h.contains("'Arial'"), "{h}");
        // CDO before url(, and functions whose names end in url, as a browser reads them
        for images in [Images::Embed, Images::Link] {
            for target in ["https://evil.example/p.png", "javascript:alert(1)"] {
                for body in [
                    format!("<p style=\"<!--url(/*); background:url({target}); /**/\">x</p>"),
                    format!("<style>@media all{{p{{<!--url(/*); background:url({target}); /**/}}}}</style><p>x</p>"),
                    format!("<p style=\"x:\u{e9}url(#/*) ' */) ; background:url({target}); y: '\">x</p>"),
                    format!("<p style=\"x:\\41 url(#/*) ' */) ; background:url({target}); y: '\">x</p>"),
                    format!("<style>@media all{{p{{x:\\41 url(#/*) \" */) ; background:url({target}); y: \"\n}}}}</style><p>x</p>"),
                ] {
                    let mut t = Body::new(Format::Html, &body);
                    t.images = images;
                    let e = render(&t, &Data::Null, &a);
                    assert!(blocked(&e, images), "{body}: {:?}", e.map(|p| p.html));
                }
            }
        }
        // a url( in a string is no reference
        render(&Body::new(Format::Html, "<style>a::after{content:\"see url(x) there\"}</style><p>x</p>"), &Data::Null, &a).unwrap();
    }

    /// What render writes, rendered again, loses nothing: the checks saw what a client sees.
    #[test]
    fn output_rendered_again_is_stable() {
        let body = "<style>@media (max-width:600px){.c{width:100%!important}} p{font-family:\"Helvetica Neue\",Arial;color:#333}</style>\
                    <table width=\"600\"><tr><td class=\"c\" style=\"padding:8px;background:url(https://cdn.example/bg.png)\">\
                    <p>R &amp; D &ouml; &nbsp;<a href=\"https://example.org/?a=1&amp;b=2\">Link</a></p>\
                    <img src=\"https://cdn.example/logo.png\" alt=\"Logo\" width=\"120\"></td></tr></table>";
        let mut t = Body::new(Format::Html, body);
        t.images = Images::Link;
        let once = render(&t, &Data::Null, &Assets::default()).unwrap();
        let mut t2 = Body::new(Format::Html, once.html.as_deref().unwrap());
        t2.images = Images::Link;
        let twice = render(&t2, &Data::Null, &Assets::default()).unwrap();
        assert!(!twice.warnings.iter().any(|w| w.starts_with("removed")), "{:?}", twice.warnings);
        assert!(twice.html.unwrap().contains("background:url(https://cdn.example/bg.png)"));
    }

    #[test]
    fn relative_targets_of_a_stylesheet_in_a_folder() {
        let mut a = Assets::default();
        a.insert("css/img/bg.png", PNG_1X1.to_vec(), None);
        a.insert("logo.png", PNG_1X1.to_vec(), None);
        a.insert("css/site.css", b".x{background:url(img/bg.png)} .y{background:url(../logo.png)} .z{background:url(/logo.png)}".to_vec(), None);
        let body = "<html><head><link rel=\"stylesheet\" href=\"css/site.css\"></head><body><p class=\"x\">a</p><p class=\"y\">b</p><p class=\"z\">c</p></body></html>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        assert_eq!(r.images.len(), 2, "{:?}", r.html);
        assert_eq!(r.html.unwrap().matches("url(cid:img").count(), 3);
        // a quoted target keeps its quotes; a string with a line continuation is no reference;
        // escapes elsewhere do not matter
        let mut a = Assets::default();
        a.insert("css/a)b.png", PNG_1X1.to_vec(), None);
        a.insert("css/img/bg.png", PNG_1X1.to_vec(), None);
        a.insert("css/site.css", b".\\75 x{color:red} .x{background:url(\"a)b.png\")} .y{content:\"a\\\r\nb url(zz.png)\";background:url(img/bg.png)}".to_vec(), None);
        let body = "<html><head><link rel=\"stylesheet\" href=\"css/site.css\"></head><body><p class=\"x\">a</p><p class=\"y\">b</p></body></html>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        assert_eq!(r.images.len(), 2, "{:?}", r.html);
        // an escaped parenthesis in an unquoted target
        let mut a = Assets::default();
        a.insert("css/img/a)b.png", PNG_1X1.to_vec(), None);
        a.insert("css/site.css", b".x{background:url(img/a\\)b.png)}".to_vec(), None);
        let body = "<html><head><link rel=\"stylesheet\" href=\"css/site.css\"></head><body><p class=\"x\">a</p></body></html>";
        let r = render(&Body::new(Format::Html, body), &Data::Null, &a).unwrap();
        assert_eq!(r.images.len(), 1, "{:?}", r.html);
    }

    #[test]
    fn errors_have_a_kind() {
        let mut b = Body::new(Format::Md, "Hallo {{ name }}");
        b.placeholders = true;
        assert_eq!(render(&b, &serde_json::json!({}), &Assets::default()).unwrap_err().kind, ErrorKind::Missing);
        let mut b = Body::new(Format::Md, "Hallo {{ name ");
        b.placeholders = true;
        assert_eq!(render(&b, &serde_json::json!({}), &Assets::default()).unwrap_err().kind, ErrorKind::Template);
        let e = render(&Body::new(Format::Html, "<img src=\"x.png\" alt=\"\">"), &Data::Null, &Assets::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Asset);
        let deep = format!("{}x", "<div>".repeat(300));
        assert_eq!(render(&Body::new(Format::Html, &deep), &Data::Null, &Assets::default()).unwrap_err().kind, ErrorKind::Limit);
        assert_eq!(Format::detect("pdf").unwrap_err().kind, ErrorKind::Content);
    }

    #[test]
    fn deep_html_is_refused_and_deep_markdown_flattened() {
        let deep = format!("{}x{}", "<div>".repeat(3000), "</div>".repeat(3000));
        let e = render(&Body::new(Format::Html, &deep), &Data::Null, &Assets::default()).unwrap_err();
        assert!(e.message.contains("nested"), "{e}");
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
        let (out, removed) = strip_font_rules(&css).unwrap();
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
        assert!(e.message.contains("remote reference"), "{e}");
        let t = Body::new(Format::Html, "<img src=\"b.png\" alt=\"\">");
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert_eq!(e.message, "image b.png: is not among the assets");
        let mut t = Body::new(Format::Txt, "x");
        t.letterhead = Some(Letterhead::new("<html><head><link rel=\"stylesheet\" href=\"a.css\"></head><body>{{ content }}</body></html>", None).unwrap());
        let e = render(&t, &Data::Null, &Assets::default()).unwrap_err();
        assert_eq!(e.message, "stylesheet a.css is not among the assets");
    }

    #[test]
    fn link_mode_keeps_urls() {
        let mut t = Body::new(Format::Html, "<img src=\"https://x/a.png\" alt=\"\">");
        t.images = Images::Link;
        let r = render(&t, &Data::Null, &Assets::default()).unwrap();
        assert!(r.html.unwrap().contains("https://x/a.png"));
        assert!(r.images.is_empty());
    }

    #[cfg(not(feature = "svg"))]
    #[test]
    fn svg_needs_the_feature() {
        let mut a = Assets::default();
        a.insert("a.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"/>"#.to_vec(), Some("image/svg+xml".into()));
        let e = render(&Body::new(Format::Html, "<img src=\"a.svg\" alt=\"\">"), &Data::Null, &a).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Asset);
        assert!(e.message.contains("svg"), "{e}");
    }

    #[cfg(feature = "svg")]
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

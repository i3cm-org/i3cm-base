//! The finished message (RFC 5322 and MIME) from the parts of a mail.
//!
//! The structure is that of imap-service (WRK-03): text alone is `text/plain`; text and HTML are
//! `multipart/alternative` with the text first; an HTML part with images is
//! `multipart/related`; attachments wrap the lot in `multipart/mixed`, their filenames per
//! RFC 2231 and their media type from the name when none is given. An empty text part is left
//! out: HTML alone (without images) is a single `text/html` part, attachments alone a
//! `multipart/mixed` without a body part.
//!
//! **Deterministic.** `Date` and `Message-ID` come from the caller and are never made up here;
//! boundaries are derived from the `Message-ID`. The same input gives the same bytes, so a
//! caller can fingerprint the message and compare it later.
//!
//! **Checked, not cleaned.** A header value with a control character, an address that is not
//! one, an id with blanks or angle brackets, a header name the builder writes itself: each is an
//! error naming the field (`subject: …`, `to[2]: …`, `header X-Foo: …`), never silently fixed.
//! The caller cleans what comes from elsewhere (the subject of a mail answered) first.
//!
//! Parts are `7bit` when they are ASCII with short lines, `quoted-printable` otherwise;
//! images and attachments are `base64`. Header lines are folded at 78 characters; a subject or
//! display name that is not plain ASCII, or holds a word too long to fold, is written as
//! RFC 2047 encoded words.

use std::borrow::Cow;

use super::{Error, ErrorKind, Parts};

type Result<T> = std::result::Result<T, Error>;

/// A mailbox: an address and optionally a display name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn new(email: impl Into<String>) -> Self {
        Address { name: None, email: email.into() }
    }

    pub fn named(name: impl Into<String>, email: impl Into<String>) -> Self {
        Address { name: Some(name.into()), email: email.into() }
    }
}

/// A file attached to the mail.
#[derive(Clone, Debug)]
pub struct Attachment {
    pub name: String,
    /// The media type; from the name ([`media_type_for`]) when `None`.
    pub media_type: Option<String>,
    pub data: Vec<u8>,
}

/// The headers of a mail.
#[derive(Clone, Debug)]
pub struct Message {
    pub from: Address,
    /// `Sender`, when someone sends on behalf of `from`.
    pub sender: Option<Address>,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    /// Whether the `Bcc` header is written: yes for a draft (the person who sends it later sees
    /// it), no for a mail to send (blind copies are envelope recipients only).
    pub write_bcc: bool,
    pub subject: String,
    /// `Date`, as seconds since 1970 (UTC); written as `+0000`. Years 1900 to 9999.
    pub date: i64,
    /// `Message-ID` without angle brackets; also the seed of the boundaries.
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Further headers (`X-I3cm-Deposit-Id`, `List-Unsubscribe`, `Auto-Submitted`), in order.
    /// Headers the builder writes itself are refused.
    pub headers: Vec<(String, String)>,
}

impl Message {
    pub fn new(from: Address, subject: impl Into<String>, date: i64, message_id: impl Into<String>) -> Self {
        Message {
            from,
            sender: None,
            reply_to: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            write_bcc: false,
            subject: subject.into(),
            date,
            message_id: message_id.into(),
            in_reply_to: None,
            references: Vec::new(),
            headers: Vec::new(),
        }
    }

    /// The envelope recipients: `to`, `cc` and `bcc`, each address once (case ignored).
    pub fn recipients(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for a in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            if !out.iter().any(|x| x.eq_ignore_ascii_case(&a.email)) {
                out.push(a.email.clone());
            }
        }
        out
    }
}

/// Headers the builder writes itself; a caller's header of that name is refused.
const OWN_HEADERS: &[&str] = &[
    "from",
    "sender",
    "reply-to",
    "to",
    "cc",
    "bcc",
    "subject",
    "date",
    "message-id",
    "in-reply-to",
    "references",
    "mime-version",
    "return-path",
    "received",
];

/// The media type of a file from its name; `application/octet-stream` when unknown.
pub fn media_type_for(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "eml" => "message/rfc822",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        _ => "application/octet-stream",
    }
}

/// A media type that fits `Content-Type` of a base64 part: `type/subtype` of token characters,
/// only a `charset` parameter kept for `text/*`; `message/*` and `multipart/*` (which must not be
/// base64, RFC 2045 6.4) and anything else become `application/octet-stream` (as in mail).
fn clean_media_type(m: &str) -> String {
    let token = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b));
    let mut parts = m.split(';');
    let base = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let ok = match base.split_once('/') {
        Some((t, st)) => token(t) && token(st) && t != "message" && t != "multipart",
        None => false,
    };
    if !ok {
        return "application/octet-stream".into();
    }
    let charset = parts
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("charset"))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .filter(|v| token(v));
    match charset {
        Some(c) if base.starts_with("text/") => format!("{base}; charset={c}"),
        _ => base,
    }
}

fn no_control(field: &str, value: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        return Err(Error::new(ErrorKind::Field, format!("{field}: control character")));
    }
    Ok(())
}

/// An address as `local@domain` of printable ASCII without the characters that end an address
/// in a header (as mail checks it).
fn address_ok(a: &str) -> bool {
    let mut halves = a.split('@');
    let (Some(local), Some(domain), None) = (halves.next(), halves.next(), halves.next()) else { return false };
    !local.is_empty() && !domain.is_empty() && a.chars().all(|c| c.is_ascii_graphic() && !"<>,;:\"()[]\\".contains(c))
}

/// A message id without brackets: `left@right` of printable ASCII, no angle brackets.
fn id_ok(id: &str) -> bool {
    id.contains('@') && !id.starts_with('@') && !id.ends_with('@') && id.chars().all(|c| c.is_ascii_graphic() && c != '<' && c != '>')
}

fn check_id(field: &str, id: &str) -> Result<String> {
    if !id_ok(id) || id.len() > MAX_ADDRESS {
        return Err(Error::new(ErrorKind::Field, format!("{field}: not a message id (left@right, without <>, blanks or control characters)")));
    }
    Ok(format!("<{id}>"))
}

/// A value as RFC 2047 encoded words of at most 75 characters, separated by blanks (where the
/// header may be folded; a reader joins adjacent encoded words without the blank).
fn encoded_words(value: &str) -> String {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        // "=?UTF-8?B?" + "?=" is 12 characters; 39 bytes are 52 characters of base64, so a word
        // fits on the first line after a header name of up to 12 characters
        if chunk.len() + c.len_utf8() > 39 {
            words.push(format!("=?UTF-8?B?{}?=", base64(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", base64(chunk.as_bytes())));
    }
    words.join(" ")
}

/// Unstructured text (a subject, a header value): as it is when it is ASCII with words that fold,
/// as encoded words otherwise.
fn unstructured(value: &str) -> String {
    // a long run of blanks cannot be folded (a line of blanks only is not allowed)
    let plain = value.is_ascii() && value.split(' ').all(|w| w.len() <= 76) && !value.contains("=?") && !value.contains(&" ".repeat(10));
    if plain { value.to_string() } else { encoded_words(value) }
}

/// A display name: as it is when it is plain ASCII words, quoted when it holds other ASCII
/// characters, encoded words otherwise.
fn display_name(name: &str) -> Option<String> {
    let n = name.trim();
    if n.is_empty() {
        return None;
    }
    if !n.is_ascii() || n.contains("=?") || n.split(' ').any(|w| w.len() > 70) || n.contains(&" ".repeat(10)) {
        return Some(encoded_words(n));
    }
    if n.chars().all(|c| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c)) {
        return Some(n.to_string());
    }
    Some(format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn mailbox(field: &str, a: &Address) -> Result<String> {
    if !address_ok(&a.email) || a.email.len() > MAX_ADDRESS {
        return Err(Error::new(ErrorKind::Field, format!("{field}: not an address")));
    }
    if let Some(n) = &a.name {
        no_control(field, n)?;
    }
    Ok(match a.name.as_deref().and_then(display_name) {
        Some(n) => format!("{n} <{}>", a.email),
        None => a.email.clone(),
    })
}

fn mailboxes(field: &str, list: &[Address]) -> Result<String> {
    let v: Vec<String> = list.iter().enumerate().map(|(i, a)| mailbox(&format!("{field}[{i}]"), a)).collect::<Result<_>>()?;
    Ok(v.join(", "))
}

/// Longest header line written before folding.
const FOLD_AT: usize = 78;
/// Longest unbroken word of a header value: with a header name it stays below the 998
/// characters a line may have.
const MAX_WORD: usize = 900;
/// Longest address and message id.
const MAX_ADDRESS: usize = 254;

/// `Name: value` folded before blanks so that lines stay short (RFC 5322 2.2.3).
fn header(out: &mut String, name: &str, value: &str) {
    let mut len = name.len() + 1;
    out.push_str(name);
    out.push(':');
    for word in value.split(' ') {
        // a word too long for this line goes on the next, even the first one
        if len + 1 + word.len() > FOLD_AT && !word.is_empty() {
            out.push_str("\r\n");
            len = 0;
        }
        out.push(' ');
        out.push_str(word);
        len += 1 + word.len();
    }
    out.push_str("\r\n");
}

/// RFC 2822 date of seconds since 1970 (UTC).
fn rfc2822(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // civil from days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MO: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{}, {d:02} {} {year:04} {h:02}:{m:02}:{s:02} +0000", WD[days.rem_euclid(7) as usize], MO[(month - 1) as usize])
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Base64 in lines of 76 characters, CRLF-terminated.
fn base64_lines(data: &[u8]) -> String {
    let enc = base64(data);
    let mut s = String::with_capacity(enc.len() + enc.len() / 38 + 2);
    for chunk in enc.as_bytes().chunks(76) {
        s.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        s.push_str("\r\n");
    }
    s
}

/// Quoted-printable (RFC 2045 6.7) of text with CRLF line ends: lines of at most 76 characters.
fn quoted_printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for (i, line) in text.split("\r\n").enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        let bytes = line.as_bytes();
        let mut len = 0;
        for (j, &b) in bytes.iter().enumerate() {
            let last = j + 1 == bytes.len();
            let literal = (b == b' ' || b == b'\t') && !last || (33..=126).contains(&b) && b != b'=';
            let piece = if literal { (b as char).to_string() } else { format!("={b:02X}") };
            // a soft break leaves room for its "="
            let room = if last { 76 } else { 75 };
            if len + piece.len() > room {
                out.push_str("=\r\n");
                len = 0;
            }
            out.push_str(&piece);
            len += piece.len();
        }
    }
    out
}

/// A text part's body: LF and CR as CRLF, control characters other than tab removed; `7bit`
/// when it is ASCII with lines up to 76 characters and cannot hold a boundary, quoted-printable
/// otherwise.
fn text_body(media: &str, text: &str) -> String {
    let crlf: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect::<String>()
        .replace('\n', "\r\n");
    let seven = crlf.is_ascii() && !crlf.contains("=_") && crlf.split("\r\n").all(|l| l.len() <= 76);
    let mut s = format!("Content-Type: {media}; charset=utf-8\r\n");
    if seven {
        s.push_str("Content-Transfer-Encoding: 7bit\r\n\r\n");
        s.push_str(&crlf);
    } else {
        s.push_str("Content-Transfer-Encoding: quoted-printable\r\n\r\n");
        s.push_str(&quoted_printable(&crlf));
    }
    s.push_str("\r\n");
    s
}

/// A `filename` parameter: quoted ASCII when short, else RFC 2231 percent-encoded UTF-8, in
/// continuations of at most 54 characters (`filename*0*=UTF-8''…; filename*1*=…`), each on a
/// line of its own.
fn filename_param(key: &str, name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_graphic() || c == ' ') && name.len() <= 60 {
        return format!("{key}=\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
    }
    let pieces: Vec<String> = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect();
    let mut chunks: Vec<String> = vec![String::new()];
    for p in pieces {
        if chunks.last().is_some_and(|c| c.len() + p.len() > 54) {
            chunks.push(String::new());
        }
        if let Some(c) = chunks.last_mut() {
            c.push_str(&p);
        }
    }
    if chunks.len() == 1 {
        return format!("{key}*=UTF-8''{}", chunks[0]);
    }
    chunks
        .iter()
        .enumerate()
        .map(|(i, c)| if i == 0 { format!("{key}*0*=UTF-8''{c}") } else { format!("{key}*{i}*={c}") })
        .collect::<Vec<_>>()
        .join(";\r\n ")
}

/// A content id as `render` makes them (`img1`): printable ASCII without blanks or brackets.
fn cid_ok(c: &str) -> bool {
    !c.is_empty() && c.len() <= MAX_ADDRESS && c.chars().all(|c| c.is_ascii_graphic() && !"<>()[]\\,;:\"".contains(c))
}

fn file_part(media: &str, disposition: &str, name: &str, cid: Option<&str>, data: &[u8]) -> String {
    let mut s = format!("Content-Type: {media}\r\nContent-Transfer-Encoding: base64\r\n");
    if let Some(c) = cid {
        s.push_str(&format!("Content-ID: <{c}>\r\n"));
    }
    s.push_str(&format!("Content-Disposition: {disposition};\r\n {}\r\n\r\n", filename_param("filename", name)));
    s.push_str(&base64_lines(data));
    s
}

/// A message to attach as `message/rfc822` in 7bit, as RFC 2046 wants it (no base64): ASCII,
/// lines ending in CRLF (the last may lack it) and at most 998 characters, no control characters but tab, no line
/// beginning like a boundary of this message. Anything else goes as `application/octet-stream`.
fn rfc822_7bit(data: &[u8], seed: u64) -> bool {
    // the boundary text anywhere (not only at a line start, which lenient readers do not insist
    // on), and a message needs at least a header line
    let mark = format!("=_i3cm_{seed:016x}");
    let lines: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    !data.windows(mark.len()).any(|w| w == mark.as_bytes())
        // a header field name first: printable, no blank, then `:`
        && lines.first().is_some_and(|l| l.iter().position(|b| *b == b':').is_some_and(|c| c > 0 && l[..c].iter().all(|b| b.is_ascii_graphic())))
        && data.is_ascii()
        && lines.iter().enumerate().all(|(i, line)| {
            let last = i + 1 == lines.len();
            // every line but a final empty one ends in CR before the LF
            // the last line has no LF, so a CR there would stand alone
            let (body, cr) = match line.split_last() {
                Some((b'\r', rest)) if !last => (rest, true),
                _ => (*line, false),
            };
            (cr || last)
                && body.len() <= 998
                && body.iter().all(|b| *b == b'\t' || !b.is_ascii_control())

        })
}

fn message_part(name: &str, data: &[u8]) -> String {
    let mut s = format!(
        "Content-Type: message/rfc822\r\nContent-Transfer-Encoding: 7bit\r\nContent-Disposition: attachment;\r\n {}\r\n\r\n",
        filename_param("filename", name)
    );
    s.push_str(&String::from_utf8_lossy(data));
    if !s.ends_with("\r\n") {
        s.push_str("\r\n");
    }
    s
}

/// Attributes that refer to an inline image.
const REFERRING: &[&str] = &["src", "style", "background", "poster", "dynsrc", "lowsrc"];

/// The content ids `render` gives (`img1`, `img2`, …) made unique per mail: `img1.<seed>@<domain
/// of the message id>` (a domain that is not a plain dot-atom gives `i3cm.invalid`), in the image
/// parts and where the HTML can refer to them: in the attributes of `REFERRING` and in `<style>`
/// blocks, never in text. Other ids are the caller's and stay as they are.
fn qualify_cids(html: &str, images: &[super::InlineImage], seed: u64, message_id: &str) -> Result<(String, Vec<String>)> {
    use lol_html::{element, rewrite_str, text};
    let ours = |c: &str| c.strip_prefix("img").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let domain = message_id
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| !d.is_empty() && d.split('.').all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')))
        .unwrap_or("i3cm.invalid");
    let ids: Vec<String> = images.iter().map(|i| if ours(&i.cid) { format!("{}.{seed:016x}@{domain}", i.cid) } else { i.cid.clone() }).collect();
    if !images.iter().any(|i| ours(&i.cid)) || !html.contains("img") {
        return Ok((html.to_string(), ids));
    }
    // `cid:imgN` with the digits whole (`cid:img12` is not `cid:img1`) and nothing of an id after
    let qualify = |v: &str| -> String {
        // the scheme in any case (`CID:img1`), the id as written; ASCII lowercase keeps offsets
        let lower = v.to_ascii_lowercase();
        let mut out = String::with_capacity(v.len());
        let mut pos = 0;
        let mut from = 0;
        while let Some(i) = lower[from..].find("cid:").map(|i| from + i) {
            from = i + 4;
            let rest = &v[from..];
            if !rest.starts_with("img") {
                continue;
            }
            let end = 3 + rest[3..].bytes().take_while(u8::is_ascii_digit).count();
            let id = &rest[..end];
            let next = rest.as_bytes().get(end).copied();
            if let Some(k) = images.iter().position(|img| img.cid == id).filter(|_| ours(id))
                && !matches!(next, Some(b) if b.is_ascii_alphanumeric() || b"._@-".contains(&b))
            {
                out.push_str(&v[pos..from]);
                out.push_str(&ids[k]);
                pos = from + end;
            }
            from += end;
        }
        out.push_str(&v[pos..]);
        out
    };
    let style = std::cell::RefCell::new(String::new());
    let out = rewrite_str(
        html,
        super::html::settings(vec![
                element!("*", |el| {
                    let attrs: Vec<(String, String)> = el.attributes().iter().map(|a| (a.name(), a.value())).collect();
                    for (n, v) in attrs {
                        if REFERRING.iter().any(|r| n.eq_ignore_ascii_case(r)) && v.contains("img") {
                            let q = qualify(&v);
                            if q != v {
                                // the value is the raw text (entities as written) and goes back so
                                el.set_attribute(&n, &q)?;
                            }
                        }
                    }
                    Ok(())
                }),
                text!("style", |t| {
                    style.borrow_mut().push_str(t.as_str());
                    if t.last_in_text_node() {
                        let css = std::mem::take(&mut *style.borrow_mut());
                        t.replace(&qualify(&css), lol_html::html_content::ContentType::Html);
                    } else {
                        t.remove();
                    }
                    Ok(())
                }),
        ]),
    )
    .map_err(|e| Error::new(ErrorKind::Content, format!("HTML: {e}")))?;
    Ok((out, ids))
}

/// FNV-1a over the message id: the seed of the boundaries.
fn seed(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// A multipart body of `parts` (each with its own headers), under a boundary of its own:
/// `=_` cannot occur in base64 or quoted-printable, and a 7bit part never holds it.
fn multipart(kind: &str, boundary: &str, parts: &[String]) -> String {
    // RFC 2387: a related body names the type of its root
    let ty = if kind == "related" { "\r\n type=\"text/html\";" } else { "" };
    let mut s = format!("Content-Type: multipart/{kind};{ty}\r\n boundary=\"{boundary}\"\r\n\r\n");
    for p in parts {
        s.push_str(&format!("--{boundary}\r\n"));
        s.push_str(p);
    }
    s.push_str(&format!("--{boundary}--\r\n"));
    s
}

/// Build the message: headers of `m`, the parts, the attachments.
pub fn build(m: &Message, parts: &Parts, attachments: &[Attachment]) -> Result<Vec<u8>> {
    let mut h = String::new();
    header(&mut h, "From", &mailbox("from", &m.from)?);
    if let Some(s) = &m.sender {
        header(&mut h, "Sender", &mailbox("sender", s)?);
    }
    if !m.reply_to.is_empty() {
        header(&mut h, "Reply-To", &mailboxes("reply_to", &m.reply_to)?);
    }
    let to = mailboxes("to", &m.to)?;
    let cc = mailboxes("cc", &m.cc)?;
    let bcc = mailboxes("bcc", &m.bcc)?;
    if !to.is_empty() {
        header(&mut h, "To", &to);
    } else if cc.is_empty() && !bcc.is_empty() {
        // only blind copies: say so instead of leaving the header out (a draft without any
        // recipient yet has no To)
        h.push_str("To: undisclosed-recipients:;\r\n");
    }
    if !cc.is_empty() {
        header(&mut h, "Cc", &cc);
    }
    if m.write_bcc && !bcc.is_empty() {
        header(&mut h, "Bcc", &bcc);
    }
    no_control("subject", &m.subject)?;
    header(&mut h, "Subject", &unstructured(&m.subject));
    // years 1900 to 9999
    if !(-2_208_988_800..=253_402_300_799).contains(&m.date) {
        return Err(Error::new(ErrorKind::Field, "date: not between the years 1900 and 9999"));
    }
    header(&mut h, "Date", &rfc2822(m.date));
    header(&mut h, "Message-ID", &check_id("message_id", &m.message_id)?);
    if let Some(id) = &m.in_reply_to {
        header(&mut h, "In-Reply-To", &check_id("in_reply_to", id)?);
    }
    if !m.references.is_empty() {
        let refs: Vec<String> = m.references.iter().enumerate().map(|(i, r)| check_id(&format!("references[{i}]"), r)).collect::<Result<_>>()?;
        header(&mut h, "References", &refs.join(" "));
    }
    for (name, value) in &m.headers {
        let lower = name.to_ascii_lowercase();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Error::new(ErrorKind::Field, format!("header {name}: not a header name")));
        }
        if OWN_HEADERS.contains(&lower.as_str()) || lower.starts_with("content-") {
            return Err(Error::new(ErrorKind::Field, format!("header {name}: written by the builder itself")));
        }
        no_control(&format!("header {name}"), value)?;
        // other headers are structured (List-Unsubscribe): ASCII, written as given and folded at
        // blanks; only `X-` headers take text, encoded when it is not ASCII
        let v = if value.is_ascii() {
            value.clone()
        } else if lower.starts_with("x-") {
            encoded_words(value)
        } else {
            return Err(Error::new(ErrorKind::Field, format!("header {name}: not ASCII")));
        };
        if name.len() > 76 || v.split(' ').any(|w| w.len() > MAX_WORD) || v.contains(&" ".repeat(100)) {
            return Err(Error::new(ErrorKind::Field, format!("header {name}: longer than a header line may be")));
        }
        header(&mut h, name, &v);
    }
    h.push_str("MIME-Version: 1.0\r\n");

    let seed = seed(&m.message_id);
    let boundary = |n: u8| format!("=_i3cm_{seed:016x}_{n}");
    // as imap-service: HTML alone is a single text/html part; nothing but attachments has no body
    // part of its own
    let text = text_body("text/plain", &parts.text);
    let no_text = parts.text.trim().is_empty();
    let content = match &parts.html {
        None if no_text && !attachments.is_empty() => String::new(),
        None => text,
        Some(html) if no_text && parts.images.is_empty() => text_body("text/html", html),
        Some(html) => {
            for (i, img) in parts.images.iter().enumerate() {
                if !cid_ok(&img.cid) {
                    return Err(Error::new(ErrorKind::Field, format!("images[{i}]: not a content id")));
                }
            }
            let (html, cids) = qualify_cids(html, &parts.images, seed, &m.message_id)?;
            let html_part = text_body("text/html", &html);
            let html_part = if parts.images.is_empty() {
                html_part
            } else {
                let mut related = vec![html_part];
                for (i, img) in parts.images.iter().enumerate() {
                    no_control(&format!("images[{i}]"), &img.filename)?;
                    related.push(file_part(&clean_media_type(&img.media_type), "inline", &img.filename, Some(&cids[i]), &img.bytes));
                }
                multipart("related", &boundary(2), &related)
            };
            multipart("alternative", &boundary(1), &[text, html_part])
        }
    };
    let body = if attachments.is_empty() {
        content
    } else {
        let mut mixed = if content.is_empty() { Vec::new() } else { vec![content] };
        for (i, a) in attachments.iter().enumerate() {
            no_control(&format!("attachments[{i}]"), &a.name)?;
            let given = a.media_type.as_deref().unwrap_or_else(|| media_type_for(&a.name));
            let base = given.split(';').next().unwrap_or_default().trim();
            if base.eq_ignore_ascii_case("message/rfc822") {
                // a message saved with bare LF line ends gets CRLF, as MIME wants
                let data: Cow<[u8]> = if a.data.contains(&b'\r') {
                    Cow::Borrowed(&a.data)
                } else {
                    let mut v = Vec::with_capacity(a.data.len() + a.data.len() / 32);
                    for &b in &a.data {
                        if b == b'\n' {
                            v.push(b'\r');
                        }
                        v.push(b);
                    }
                    Cow::Owned(v)
                };
                if rfc822_7bit(&data, seed) {
                    mixed.push(message_part(&a.name, &data));
                    continue;
                }
            }
            mixed.push(file_part(&clean_media_type(given), "attachment", &a.name, None, &a.data));
        }
        multipart("mixed", &boundary(0), &mixed)
    };
    h.push_str(&body);
    Ok(h.into_bytes())
}

#[cfg(test)]
mod tests {
    use mail_parser::{MessageParser, MimeHeaders};

    use super::super::InlineImage;
    use super::*;

    fn parts(html: Option<&str>, text: &str, images: usize) -> Parts {
        Parts {
            html: html.map(String::from),
            text: text.into(),
            images: (1..=images)
                .map(|n| InlineImage { cid: format!("img{n}"), filename: format!("image{n}.png"), bytes: vec![0x89, b'P', b'N', b'G', n as u8], media_type: "image/png".into() })
                .collect(),
            warnings: Vec::new(),
        }
    }

    fn msg() -> Message {
        let mut m = Message::new(Address::named("Verein Grün e. V.", "info@club.example"), "Einladung zur Versammlung", 1_796_478_703, "i3cm.abc@club.example");
        m.to = vec![Address::new("a@x.example"), Address::named("Bob \"B\" Brown", "b@x.example")];
        m.cc = vec![Address::new("A@x.example")];
        m.bcc = vec![Address::new("c@x.example")];
        m
    }

    fn s(b: &[u8]) -> String {
        String::from_utf8(b.to_vec()).unwrap()
    }

    #[test]
    fn text_only_is_a_single_part() {
        let b = build(&msg(), &parts(None, "Hallo\nWelt", 0), &[]).unwrap();
        let t = s(&b);
        assert!(t.contains("Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHallo\r\nWelt\r\n"), "{t}");
        assert!(!t.contains("multipart"), "{t}");
        assert!(t.starts_with("From: =?UTF-8?B?"), "{t}");
        assert!(t.contains("Date: Sat, 05 Dec 2026 13:51:43 +0000\r\n"), "{t}");
        assert!(t.contains("Message-ID: <i3cm.abc@club.example>\r\n"), "{t}");
        assert!(!t.contains("Bcc:"), "{t}");
    }

    #[test]
    fn text_html_images_and_attachments_nest_as_imap_service_does() {
        let a = [Attachment { name: "Einladung März.pdf".into(), media_type: None, data: b"%PDF-1.4".to_vec() }];
        let b = build(&msg(), &parts(Some("<p>Grüße</p>"), "Grüße", 2), &a).unwrap();
        let t = s(&b);
        let mixed = t.find("multipart/mixed").unwrap();
        let alt = t.find("multipart/alternative").unwrap();
        let rel = t.find("multipart/related").unwrap();
        let plain = t.find("text/plain").unwrap();
        let html = t.find("text/html").unwrap();
        assert!(mixed < alt && alt < plain && plain < rel && rel < html, "{t}");
        assert!(t.contains(&format!("Content-ID: <img2.{:016x}@club.example>", seed(&msg().message_id))), "{t}");
        assert!(t.contains("filename*=UTF-8''Einladung%20M%C3%A4rz.pdf"), "{t}");
        let p = MessageParser::default().parse(&b).unwrap();
        assert_eq!(p.subject(), Some("Einladung zur Versammlung"));
        assert_eq!(p.from().unwrap().first().unwrap().name(), Some("Verein Grün e. V."));
        assert_eq!(p.body_text(0).unwrap(), "Grüße");
        assert_eq!(p.body_html(0).unwrap(), "<p>Grüße</p>");
        let att = p.attachments().map(|a| (a.attachment_name().unwrap_or_default().to_string(), a.content_type().map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or_default())))).collect::<Vec<_>>();
        assert!(att.contains(&("Einladung März.pdf".to_string(), Some("application/pdf".into()))), "{att:?}");
        assert_eq!(p.attachments().find(|a| a.attachment_name() == Some("Einladung März.pdf")).unwrap().contents(), b"%PDF-1.4");
    }

    #[test]
    fn the_same_input_gives_the_same_bytes() {
        let p = parts(Some("<p>x</p>"), "x", 1);
        assert_eq!(build(&msg(), &p, &[]).unwrap(), build(&msg(), &p, &[]).unwrap());
        let mut other = msg();
        other.message_id = "i3cm.abd@club.example".into();
        assert_ne!(build(&msg(), &p, &[]).unwrap(), build(&other, &p, &[]).unwrap());
    }

    #[test]
    fn bcc_only_for_drafts_and_recipients_once() {
        let mut m = msg();
        m.write_bcc = true;
        assert!(s(&build(&m, &parts(None, "x", 0), &[]).unwrap()).contains("Bcc: c@x.example\r\n"));
        assert_eq!(m.recipients(), vec!["a@x.example", "b@x.example", "c@x.example"]);
        let mut m = msg();
        m.to.clear();
        m.cc.clear();
        assert!(s(&build(&m, &parts(None, "x", 0), &[]).unwrap()).contains("To: undisclosed-recipients:;\r\n"));
    }

    #[test]
    fn errors_name_the_field() {
        let p = parts(None, "x", 0);
        let mut m = msg();
        m.subject = "a\r\nBcc: evil@x.example".into();
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "subject: control character");
        let mut m = msg();
        m.to.push(Address::new("not an address"));
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "to[2]: not an address");
        let mut m = msg();
        m.headers.push(("X-Tag".into(), "a\nb".into()));
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "header X-Tag: control character");
        let mut m = msg();
        m.headers.push(("Content-Type".into(), "text/html".into()));
        assert!(build(&m, &p, &[]).unwrap_err().message.contains("written by the builder"));
        let mut m = msg();
        m.message_id = "<x@y>".into();
        assert!(build(&m, &p, &[]).unwrap_err().message.starts_with("message_id: "));
        let mut m = msg();
        m.from.name = Some("A\u{7}".into());
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "from: control character");
    }

    #[test]
    fn reply_headers_and_extra_headers() {
        let mut m = msg();
        m.in_reply_to = Some("orig@x.example".into());
        m.references = vec!["a@x.example".into(), "orig@x.example".into()];
        m.headers = vec![("X-I3cm-Deposit-Id".into(), "d-1".into()), ("List-Unsubscribe".into(), "<mailto:u@club.example>".into())];
        m.sender = Some(Address::new("bot@club.example"));
        m.reply_to = vec![Address::new("vorstand@club.example")];
        let t = s(&build(&m, &parts(None, "x", 0), &[]).unwrap());
        for line in ["In-Reply-To: <orig@x.example>\r\n", "References: <a@x.example> <orig@x.example>\r\n", "X-I3cm-Deposit-Id: d-1\r\n", "Sender: bot@club.example\r\n", "Reply-To: vorstand@club.example\r\n", "List-Unsubscribe: <mailto:u@club.example>\r\n"] {
            assert!(t.contains(line), "{line}: {t}");
        }
    }

    #[test]
    fn long_and_non_ascii_values_are_folded_and_encoded() {
        let mut m = msg();
        m.subject = format!("Größere Änderung {}", "wort ".repeat(40));
        m.to = (0..20).map(|i| Address::new(format!("person{i}@x.example"))).collect();
        let b = build(&m, &parts(Some(&format!("<p>{}</p>", "ä".repeat(200))), &"x".repeat(300), 0), &[]).unwrap();
        let t = s(&b);
        for line in t.split("\r\n") {
            assert!(line.len() <= 78, "{line}");
        }
        let p = MessageParser::default().parse(&b).unwrap();
        assert_eq!(p.subject().unwrap(), m.subject);
        assert_eq!(p.to().unwrap().iter().count(), 20);
        assert_eq!(p.body_text(0).unwrap(), "x".repeat(300));
        assert_eq!(p.body_html(0).unwrap(), format!("<p>{}</p>", "ä".repeat(200)));
    }

    #[test]
    fn a_seven_bit_part_never_holds_the_boundary() {
        let text = "--=_i3cm_0000000000000000_1\nx";
        let b = build(&msg(), &parts(Some("<p>y</p>"), text, 0), &[]).unwrap();
        let t = s(&b);
        assert!(t.contains("quoted-printable"), "{t}");
        let p = MessageParser::default().parse(&b).unwrap();
        assert_eq!(p.body_text(0).unwrap(), "--=_i3cm_0000000000000000_1\r\nx");
    }

    #[test]
    fn quoted_printable_lines_and_trailing_blanks() {
        let q = quoted_printable(&format!("{} \r\nb\tc", "a".repeat(100)));
        for line in q.split("\r\n") {
            assert!(line.len() <= 76, "{line}");
        }
        assert!(q.contains("=20\r\nb\tc"), "{q}");
        assert_eq!(quoted_printable("ä="), "=C3=A4=3D");
    }

    #[test]
    fn structured_headers_long_names_cids_and_dates() {
        let p = parts(None, "x", 0);
        let url = format!("<https://club.example/unsubscribe?token={}>", "a".repeat(120));
        let mut m = msg();
        m.headers = vec![("List-Unsubscribe".into(), url.clone()), ("List-Unsubscribe-Post".into(), "List-Unsubscribe=One-Click".into()), ("X-Note".into(), "Grüße".into())];
        let b = build(&m, &p, &[]).unwrap();
        let t = s(&b);
        assert!(t.contains(&format!("List-Unsubscribe:\r\n {url}\r\n")), "{t}");
        assert!(t.contains("X-Note: =?UTF-8?B?"), "{t}");
        let mut m = msg();
        m.headers = vec![("List-Id".into(), "Verein Grün <grün.club.example>".into())];
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "header List-Id: not ASCII");
        let mut m = msg();
        m.to = vec![Address::new(format!("{}@x.example", "a".repeat(2000)))];
        assert_eq!(build(&m, &p, &[]).unwrap_err().message, "to[0]: not an address");
        let mut m = msg();
        m.date = i64::MAX;
        assert!(build(&m, &p, &[]).unwrap_err().message.starts_with("date: "));
        let mut bad = parts(Some("<p>x</p>"), "x", 1);
        bad.images[0].cid = "x>\r\nBcc: evil@x.example".into();
        assert_eq!(build(&msg(), &bad, &[]).unwrap_err().message, "images[0]: not a content id");
        // a long non-ASCII file name in continuations, lines short, read back whole
        let name = format!("{}.pdf", "ä".repeat(500));
        let b = build(&msg(), &parts(None, "x", 0), &[Attachment { name: name.clone(), media_type: None, data: b"%PDF".to_vec() }]).unwrap();
        for line in s(&b).split("\r\n") {
            assert!(line.len() <= 78, "{line}");
        }
        let p = MessageParser::default().parse(&b).unwrap();
        assert_eq!(p.attachments().next().unwrap().attachment_name(), Some(name.as_str()));
    }

    #[test]
    fn html_alone_attachments_alone_and_drafts_without_recipients() {
        let mut m = msg();
        m.to.clear();
        m.cc.clear();
        m.bcc.clear();
        let t = s(&build(&m, &parts(Some("<p>x</p>"), "", 0), &[]).unwrap());
        assert!(t.contains("Content-Type: text/html; charset=utf-8") && !t.contains("multipart") && !t.contains("To:"), "{t}");
        let a = [Attachment { name: "a.pdf".into(), media_type: None, data: b"%PDF".to_vec() }];
        let t = s(&build(&msg(), &parts(None, "", 0), &a).unwrap());
        assert!(t.contains("multipart/mixed") && !t.contains("text/plain"), "{t}");
        let t = s(&build(&msg(), &parts(Some("<p>x</p>"), "x", 1), &[]).unwrap());
        assert!(t.contains("multipart/related;\r\n type=\"text/html\""), "{t}");
        let mut m = msg();
        m.subject = format!("a{}b", " ".repeat(1100));
        let b = build(&m, &parts(None, "x", 0), &[]).unwrap();
        assert!(s(&b).split("\r\n").all(|l| l.len() <= 78));
        assert_eq!(MessageParser::default().parse(&b).unwrap().subject().unwrap(), m.subject);
        let mut m = msg();
        m.to = vec![Address::named(format!("A{}B", " ".repeat(1500)), "a@x.example")];
        let b = build(&m, &parts(None, "x", 0), &[]).unwrap();
        assert!(s(&b).split("\r\n").all(|l| l.len() <= 78));
        let mut m = msg();
        m.headers = vec![("X-Foo".into(), format!("A{}B", " ".repeat(1500)))];
        assert!(build(&m, &parts(None, "x", 0), &[]).is_err());
    }

    #[test]
    fn content_ids_are_unique_per_mail_and_messages_attach_as_7bit() {
        let mut p = parts(Some("<p><img src=\"cid:img1\"><img src=\"cid:img10\"></p>"), "x", 1);
        p.images.push(InlineImage { cid: "img10".into(), ..p.images[0].clone() });
        let t = s(&build(&msg(), &p, &[]).unwrap());
        let seed = format!("{:016x}", seed(&msg().message_id));
        assert!(t.contains(&format!("Content-ID: <img1.{seed}@club.example>")), "{t}");
        assert!(t.contains(&format!("Content-ID: <img10.{seed}@club.example>")), "{t}");
        let parsed = MessageParser::default().parse(t.as_bytes()).unwrap();
        let html = parsed.body_html(0).unwrap();
        assert!(html.contains(&format!("cid:img1.{seed}@club.example\"")) && html.contains(&format!("cid:img10.{seed}@club.example\"")), "{html}");
        // references in attributes (not href) and <style>; never in text
        let p = parts(Some("<style>.x{background:url(cid:img1)}</style><p style=\"background:url( 'cid:img1' )\">\"cid:img1\" url(cid:img1) src=cid:img1 \
                            <a href=\"cid:img1\">a</a><img SRC = cid:img1><table background=\"cid:img1\"></table><video poster=\"cid:img1\"></video><img src=\"CID:img1\">\
                            <i style=\"background:url(&quot;cid:img1&quot;)\"></i></p>"), "x", 1);
        let t = s(&build(&msg(), &p, &[]).unwrap());
        let html = MessageParser::default().parse(t.as_bytes()).unwrap().body_html(0).unwrap().into_owned();
        let q = format!("cid:img1.{seed}@club.example");
        assert_eq!(html.matches(&q).count(), 6, "{html}");
        assert!(html.contains(&format!("CID:img1.{seed}@club.example")) && html.contains(&format!("url(&quot;{q}&quot;)")), "{html}");
        assert!(html.contains("\"cid:img1\" url(cid:img1) src=cid:img1 \
                            <a href=\"cid:img1\">"), "{html}");
        // caller ids stay; visible text is no reference; an odd domain is not copied
        let mut q = parts(Some("<p><img src=\"cid:a+b\"> write cid:img1 to us</p>"), "x", 1);
        q.images[0].cid = "a+b".into();
        q.images.push(InlineImage { cid: "img1".into(), ..q.images[0].clone() });
        let t = s(&build(&msg(), &q, &[]).unwrap());
        assert!(t.contains("Content-ID: <a+b>") && t.contains("cid:a+b") && t.contains("write cid:img1 to us"), "{t}");
        let mut odd = msg();
        odd.message_id = "m1@a\"onerror=\"x\"".into();
        let t = s(&build(&odd, &parts(Some("<img src=\"cid:img1\">"), "x", 1), &[]).unwrap());
        assert!(t.contains("@i3cm.invalid>") && !t.contains("onerror=\"x\"\">"), "{t}");
        let mut other = msg();
        other.message_id = "i3cm.other@club.example".into();
        assert!(!s(&build(&other, &p, &[]).unwrap()).contains(&format!("img1.{seed}")));

        let eml = b"From: a@x.example\r\nSubject: hi\r\n\r\nbody\r\n".to_vec();
        let att = [Attachment { name: "fwd.eml".into(), media_type: None, data: eml.clone() }];
        let t = s(&build(&msg(), &parts(None, "see attached", 0), &att).unwrap());
        assert!(t.contains("Content-Type: message/rfc822\r\nContent-Transfer-Encoding: 7bit"), "{t}");
        assert!(t.contains("\r\n\r\nFrom: a@x.example\r\nSubject: hi\r\n\r\nbody\r\n"), "{t}");
        let parsed = MessageParser::default().parse(t.as_bytes()).unwrap();
        let inner = parsed.attachment(0).unwrap().message().unwrap();
        assert_eq!(inner.subject(), Some("hi"));
        let lf = [Attachment { name: "fwd.eml".into(), media_type: None, data: b"Subject: lf\n\nbody".to_vec() }];
        let t = s(&build(&msg(), &parts(None, "x", 0), &lf).unwrap());
        assert!(t.contains("message/rfc822") && t.contains("Subject: lf\r\n\r\nbody\r\n--"), "{t}");
        for bad in [b"".to_vec(), b":\r\n".to_vec(), b"From a@b Mon Jan 1 00:00:00 2026\r\n\r\nx\r\n".to_vec(), b"From: a@b\r\n\r\nbody\r".to_vec(), format!("Subject: a\r\n\r\nsee --=_i3cm_{seed}_0\r\n").into_bytes(), b"Subject: \xc3\xa4\r\n\r\nx\r\n".to_vec(), b"Subject: a\r\n\nx\r\n".to_vec(), b"Subject: a\r\n\x0cx\r\n".to_vec(), format!("Subject: a\r\n\r\n--=_i3cm_{seed}_0\r\n").into_bytes()] {
            let att = [Attachment { name: "fwd.eml".into(), media_type: None, data: bad }];
            let t = s(&build(&msg(), &parts(None, "x", 0), &att).unwrap());
            assert!(t.contains("Content-Type: application/octet-stream") && !t.contains("message/rfc822"), "{t}");
        }
    }

    #[test]
    fn dates_and_media_types() {
        assert_eq!(rfc2822(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(rfc2822(951_782_400), "Tue, 29 Feb 2000 00:00:00 +0000");
        assert_eq!(rfc2822(-1), "Wed, 31 Dec 1969 23:59:59 +0000");
        assert_eq!(clean_media_type("Text/Plain; charset=\"latin1\"; x=y"), "text/plain; charset=latin1");
        assert_eq!(clean_media_type("multipart/mixed"), "application/octet-stream");
        assert_eq!(clean_media_type("image/png\r\nX: y"), "application/octet-stream");
        assert_eq!(media_type_for("a.XLSX"), "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
        assert_eq!(base64(b"ab"), "YWI=");
    }
}

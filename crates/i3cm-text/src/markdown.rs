//! Markdown to the HTML and the text part of a mail (feature `compose`), by the rules of
//! imap-service (`core/markdown.py`, API-13, D-30):
//!
//! - **Raw HTML in the source is escaped**, never passed through: CommonMark passes it, so the
//!   parser's HTML events are turned into text here. An HTML block becomes a paragraph of its
//!   own text.
//! - **A single line break is a line break** (`<br>`), or the line before a closing salutation
//!   runs into the next one.
//! - **Dangerous link targets are dropped:** a link or image to `javascript:`, `vbscript:`,
//!   `file:` or `data:` (other than `data:image/` gif, png, jpeg or webp) is not rendered as a
//!   link at all; its Markdown stays in the output as literal text, so nothing is clickable and
//!   nothing silently disappears. The target is judged after entities are decoded
//!   (`&#106;avascript:`), with blanks and control characters removed (`java\tscript:`).
//!
//! The text part comes from the same parse of the same source, so both parts agree on what the
//! document is and the text part inherits the link rule: headings and emphasis lose their
//! markers, links keep their target (`Text <https://…>`, not doubled when the text is the
//! target), images say what they were (`Alt <src>`), list items keep their markers and numbers,
//! quotations keep `> `, code keeps its content without fences, paragraphs are a blank line
//! apart.
//!
//! The source is `&str`: decoding bytes (and refusing what is not UTF-8) is the caller's part.

use std::ops::Range;

use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, html::push_html};

/// Tables and strikethrough, as markdown-it's `default` preset; no task lists (the reference
/// writes `[ ] a` as text, and mail clients drop `<input>` unpredictably).
fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH
}

/// Nested block quotes and lists beyond this depth keep their content but lose their nesting: a
/// few kilobytes of `>` would otherwise nest the HTML deeper than the steps after it (and a
/// text part with a marker per level per line) can take.
pub(crate) const MAX_NESTING: usize = 32;

/// Whether a link or image target may become a link: not `javascript:`, `vbscript:`, `file:`
/// or `data:` (except `data:image/gif;`, `png;`, `jpeg;`, `webp;`), case ignored, blanks and
/// control characters removed first.
pub fn link_allowed(target: &str) -> bool {
    let s: String = target.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    for bad in ["javascript:", "vbscript:", "file:", "data:"] {
        if s.starts_with(bad) {
            return bad == "data:" && ["gif;", "png;", "jpeg;", "webp;"].iter().any(|t| s.starts_with(&format!("data:image/{t}")));
        }
    }
    true
}

/// The parser's events with the rules applied: raw HTML as text (an HTML block as a paragraph,
/// its lines as line breaks), links and images with a refused target as their source text.
fn events(md: &str) -> Vec<Event<'_>> {
    let mut out = Vec::new();
    let mut it = Parser::new_ext(md, options()).into_offset_iter();
    // inside an HTML block: whether a line of it was written already
    let mut html_line = false;
    // per open quote, list or item: whether it is written; and how many are
    let mut kept: Vec<bool> = Vec::new();
    let mut depth = 0usize;
    while let Some((ev, range)) = it.next() {
        match ev {
            Event::Start(Tag::BlockQuote(_) | Tag::List(_) | Tag::Item) => {
                // an item goes with its list; a quote or list beyond the limit is dropped
                let keep = if ev == Event::Start(Tag::Item) { kept.last().copied().unwrap_or(true) } else { depth < MAX_NESTING };
                kept.push(keep);
                if keep {
                    if ev != Event::Start(Tag::Item) {
                        depth += 1;
                    }
                    out.push(ev);
                }
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item) => {
                if kept.pop().unwrap_or(true) {
                    if ev != Event::End(TagEnd::Item) {
                        depth = depth.saturating_sub(1);
                    }
                    out.push(ev);
                } else if ev == Event::End(TagEnd::Item) {
                    // the items of a dropped list stay apart
                    out.push(Event::HardBreak);
                }
            }
            Event::Start(Tag::Link { ref dest_url, .. } | Tag::Image { ref dest_url, .. }) if !link_allowed(dest_url) => {
                let mut depth = 1usize;
                for (e, _) in it.by_ref() {
                    match e {
                        Event::Start(_) => depth += 1,
                        Event::End(_) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                // the source as text, its lines as line breaks, without the markers of the
                // quotes or lists it continues in
                for (i, line) in source(md, range).split('\n').enumerate() {
                    if i > 0 {
                        out.push(Event::SoftBreak);
                    }
                    let line = if i > 0 { line.trim_start_matches(|c: char| c == '>' || c.is_whitespace()) } else { line };
                    out.push(Event::Text(CowStr::Borrowed(line.trim_end_matches('\r'))));
                }
            }
            Event::Start(Tag::HtmlBlock) => {
                html_line = false;
                out.push(Event::Start(Tag::Paragraph));
            }
            Event::End(TagEnd::HtmlBlock) => out.push(Event::End(TagEnd::Paragraph)),
            Event::Html(s) => {
                for line in s.split('\n').filter(|l| !l.is_empty()) {
                    if html_line {
                        out.push(Event::HardBreak);
                    }
                    html_line = true;
                    out.push(Event::Text(CowStr::from(line.to_string())));
                }
            }
            Event::InlineHtml(s) => out.push(Event::Text(s)),
            e => out.push(e),
        }
    }
    out
}

/// The source of a refused link, without the line break a range may end with.
fn source(md: &str, range: Range<usize>) -> &str {
    md[range].trim_end_matches(['\n', '\r'])
}

/// Markdown as the HTML part of a mail: raw HTML escaped, a single line break as `<br>`,
/// dangerous link targets left as literal text.
pub fn markdown_to_html(md: &str) -> String {
    let mut out = String::with_capacity(md.len() * 3 / 2);
    push_html(&mut out, events(md).into_iter().map(|e| if e == Event::SoftBreak { Event::HardBreak } else { e }));
    // HTML-escaped text cannot contain a tag, so every `<br />` is a line break of the parser
    out.replace("<br />", "<br>")
}

/// Markdown as the text part of a mail: the same document without its markup.
pub fn markdown_to_text(md: &str) -> String {
    let mut b = Blocks::default();
    for e in events(md) {
        b.handle(e);
    }
    b.flush();
    b.joined()
}

/// Collects text blocks with the markers of what encloses them (as `_Blocks` of imap-service).
#[derive(Default)]
struct Blocks {
    /// `(text, the list it belongs to)`: items of one list join with one newline, everything
    /// else with a blank line.
    blocks: Vec<(String, Option<usize>)>,
    /// Per open list: `None` for a bullet list, the next number for an ordered one.
    lists: Vec<Option<u64>>,
    list_ids: Vec<usize>,
    lists_seen: usize,
    needs_marker: bool,
    quote_depth: usize,
    /// Inline text of the block being read.
    buf: String,
    /// Open links: target (none for an autolink) and where their text starts in `buf`.
    links: Vec<(Option<String>, usize)>,
    /// Open images: source and where their description starts in `buf`.
    images: Vec<(String, usize)>,
    /// Inside a code block: its text.
    code: Option<String>,
    /// Inside a table: its finished rows and the cells of the current one.
    table: Option<(Vec<String>, Vec<String>)>,
}

impl Blocks {
    fn handle(&mut self, e: Event<'_>) {
        if let Some(code) = self.code.as_mut() {
            match e {
                Event::Text(t) => code.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let c = self.code.take().unwrap_or_default();
                    self.emit(c.trim_end_matches('\n').to_string());
                }
                _ => {}
            }
            return;
        }
        match e {
            Event::Text(t) | Event::Code(t) => self.buf.push_str(&t),
            Event::SoftBreak | Event::HardBreak => self.buf.push('\n'),
            Event::Rule => {
                self.flush();
                self.emit("---".into());
            }
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                let target = match link_type {
                    LinkType::Autolink | LinkType::Email => None,
                    _ => Some(dest_url.to_string()),
                };
                self.links.push((target, self.buf.len()));
            }
            Event::End(TagEnd::Link) => {
                if let Some((Some(target), at)) = self.links.pop() {
                    let shown = self.buf[at..].trim().to_string();
                    if shown != target.trim() {
                        self.buf.push_str(&format!(" <{target}>"));
                    }
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => self.images.push((dest_url.to_string(), self.buf.len())),
            Event::End(TagEnd::Image) => {
                if let Some((src, at)) = self.images.pop() {
                    let alt = self.buf[at..].trim().to_string();
                    self.buf.truncate(at);
                    self.buf.push_str(&if alt.is_empty() { format!("<{src}>") } else { format!("{alt} <{src}>") });
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                self.flush();
                self.code = Some(String::new());
            }
            Event::Start(Tag::List(start)) => {
                self.flush();
                self.lists.push(start);
                self.lists_seen += 1;
                self.list_ids.push(self.lists_seen);
            }
            Event::End(TagEnd::List(_)) => {
                self.flush();
                self.lists.pop();
                self.list_ids.pop();
            }
            Event::Start(Tag::Item) => {
                self.flush();
                self.needs_marker = true;
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush();
                self.quote_depth = self.quote_depth.saturating_sub(1);
            }
            Event::Start(Tag::Table(_)) => {
                self.flush();
                self.table = Some((Vec::new(), Vec::new()));
            }
            Event::End(TagEnd::TableCell) => {
                let cell = std::mem::take(&mut self.buf).trim().to_string();
                if let Some((_, cells)) = self.table.as_mut() {
                    cells.push(cell);
                }
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some((rows, cells)) = self.table.as_mut() {
                    rows.push(std::mem::take(cells).join(" | "));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some((rows, _)) = self.table.take() {
                    self.emit(rows.join("\n"));
                }
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. })
            | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => self.flush(),
            _ => {}
        }
    }

    /// End the inline text read so far as a block.
    fn flush(&mut self) {
        let text = std::mem::take(&mut self.buf);
        self.emit(text.trim().to_string());
    }

    /// Add one block with the markers of whatever encloses it.
    fn emit(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        let mut prefix = "> ".repeat(self.quote_depth);
        let list_id = self.list_ids.last().copied();
        if let Some(marker) = self.lists.last_mut() {
            if self.needs_marker {
                match marker {
                    Some(n) => {
                        prefix.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    None => prefix.push_str("- "),
                }
                self.needs_marker = false;
            } else {
                // a further paragraph of an item: aligned, unmarked
                prefix.push_str("  ");
            }
        }
        let text = if prefix.is_empty() { text } else { text.split('\n').map(|l| format!("{prefix}{l}")).collect::<Vec<_>>().join("\n") };
        self.blocks.push((text, list_id));
    }

    fn joined(&self) -> String {
        let mut out = String::new();
        for (i, (text, list)) in self.blocks.iter().enumerate() {
            if i > 0 {
                let same_list = list.is_some() && *list == self.blocks[i - 1].1;
                out.push_str(if same_list { "\n" } else { "\n\n" });
            }
            out.push_str(text);
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    //! The cases of imap-service `tests/core/test_markdown.py` and `test_markdown_text.py`.
    //! Not taken over: that a source that is not UTF-8 raises (the source here is `&str`).

    use super::*;

    fn html(s: &str) -> String {
        markdown_to_html(s)
    }

    fn text(s: &str) -> String {
        markdown_to_text(s)
    }

    #[test]
    fn raw_html_in_the_source_is_escaped_not_passed_through() {
        let h = html("<script>alert(1)</script>\n\nRaw <b>bold</b> too.\n");
        assert!(!h.contains("<script>"), "{h}");
        assert!(h.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{h}");
        assert!(!h.contains("<b>"), "{h}");
        assert!(h.contains("&lt;b&gt;bold&lt;/b&gt;"), "{h}");
    }

    #[test]
    fn the_plain_parser_would_have_passed_the_script_through() {
        // the refuting form: without the rules of this module the script goes into the mail
        let mut plain = String::new();
        push_html(&mut plain, Parser::new("<script>alert(1)</script>\n"));
        assert!(plain.contains("<script>alert(1)</script>"), "{plain}");
    }

    #[test]
    fn a_multi_line_html_block_is_one_paragraph_of_lines() {
        assert_eq!(html("<div>\n<b>x</b>\n</div>\n"), "<p>&lt;div&gt;<br>\n&lt;b&gt;x&lt;/b&gt;<br>\n&lt;/div&gt;</p>\n");
    }

    #[test]
    fn a_soft_line_break_becomes_a_br() {
        let h = html("Mit freundlichen Grüßen\nder Autor\n");
        assert!(h.contains("Mit freundlichen Grüßen<br>"), "{h}");
    }

    #[test]
    fn without_the_rule_the_line_before_the_salutation_disappears() {
        let mut plain = String::new();
        push_html(&mut plain, Parser::new("Mit freundlichen Grüßen\nder Autor\n"));
        assert!(!plain.contains("<br"), "{plain}");
    }

    #[test]
    fn a_dangerous_link_target_is_dropped() {
        for target in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "data:text/html;base64,PHNjcmlwdD4=",
            "data:image/svg+xml;base64,PHN2Zz4=",
        ] {
            let h = html(&format!("[click me]({target})\n"));
            assert!(!h.contains("<a "), "{target}: {h}");
            assert!(!h.contains("href"), "{target}: {h}");
            assert!(h.contains("[click me]("), "{target}: {h}");
        }
    }

    #[test]
    fn dangerous_images_and_autolinks_are_dropped_too() {
        let h = html("![x](javascript:alert(1)) <javascript:alert(1)> [a](<java\tscript:x>)\n");
        assert!(!h.contains("<a ") && !h.contains("<img"), "{h}");
        assert!(h.contains("![x](javascript:alert(1))"), "{h}");
    }

    #[test]
    fn an_ordinary_link_target_survives() {
        for target in ["https://example.com/report", "mailto:dana@example.com", "data:image/png;base64,iVBORw0KGgo="] {
            let h = html(&format!("[click me]({target})\n"));
            assert!(h.contains(&format!("href=\"{target}\"")), "{target}: {h}");
        }
    }

    #[test]
    fn a_dangerous_target_hidden_in_an_entity_is_dropped_too() {
        let h = html("[x](&#106;avascript:alert(1))\n");
        assert!(!h.contains("<a "), "{h}");
    }

    #[test]
    fn ordinary_markdown_still_becomes_ordinary_html() {
        let h = html("# Report\n\n- one\n- two\n\n**bold** and *italic*\n");
        assert!(h.contains("<h1>Report</h1>"), "{h}");
        assert!(h.contains("<li>one</li>"), "{h}");
        assert!(h.contains("<strong>bold</strong>"), "{h}");
        assert!(h.contains("<em>italic</em>"), "{h}");
    }

    #[test]
    fn utf8_survives_the_conversion() {
        assert!(html("Grüße aus München — 30 °C\n").contains("Grüße aus München — 30 °C"));
    }

    #[test]
    fn an_empty_source_converts_to_nothing() {
        assert_eq!(html(""), "");
        assert_eq!(text(""), "");
        assert_eq!(text("\n\n"), "");
    }

    #[test]
    fn text_headings_emphasis_and_links() {
        assert_eq!(text("# Statusbericht\n"), "Statusbericht\n");
        assert_eq!(text("Das ist **wichtig** und *auch das*.\n"), "Das ist wichtig und auch das.\n");
        assert_eq!(text("siehe [die Seite](https://example.com/x)\n"), "siehe die Seite <https://example.com/x>\n");
        assert_eq!(text("<https://example.com/x>\n"), "https://example.com/x\n");
        assert_eq!(text("[https://example.com](https://example.com)\n"), "https://example.com\n");
    }

    #[test]
    fn a_dangerous_target_never_becomes_a_link_in_the_text_either() {
        let source = "[klick](javascript:alert(1))\n";
        assert_eq!(text(source), "[klick](javascript:alert(1))\n");
        let h = html(source);
        assert!(!h.contains("<a ") && !h.contains("href"), "{h}");
    }

    #[test]
    fn text_breaks_lists_code_quotes_images_paragraphs() {
        assert_eq!(text("Viele Grüße\nLea\n"), "Viele Grüße\nLea\n");
        assert_eq!(text("- eins\n- zwei\n"), "- eins\n- zwei\n");
        assert_eq!(text("3. drei\n4. vier\n"), "3. drei\n4. vier\n");
        assert_eq!(text("- a\n- b\n\n1. c\n"), "- a\n- b\n\n1. c\n");
        assert_eq!(text("```python\nx = 1\n```\n"), "x = 1\n");
        assert_eq!(text("ruf `GET /me` auf\n"), "ruf GET /me auf\n");
        assert_eq!(text("> zitiert\n"), "> zitiert\n");
        assert_eq!(text("![Diagramm](https://example.com/d.png)\n"), "Diagramm <https://example.com/d.png>\n");
        assert_eq!(text("eins\n\nzwei\n"), "eins\n\nzwei\n");
    }

    #[test]
    fn text_loose_items_tables_and_raw_html() {
        assert_eq!(text("- a\n\n  b\n- c\n"), "- a\n  b\n- c\n");
        assert_eq!(text("| A | B |\n|---|---|\n| 1 | 2 |\n"), "A | B\n1 | 2\n");
        assert_eq!(text("<b>x</b> y\n"), "<b>x</b> y\n");
    }

    #[test]
    fn no_markup_character_of_the_source_survives_by_accident() {
        let source = "# Titel\n\nEin **fetter** und _kursiver_ Text mit `code` und [Link](https://e.example).\n\n- Punkt\n- Punkt\n\n> Zitat\n\n---\n";
        let out = text(source);
        assert!(out.len() > 60, "{out}");
        for marker in ["**", "__", "`", "#"] {
            assert!(!out.contains(marker), "{marker} survived: {out}");
        }
    }

    #[test]
    fn a_refused_link_over_lines_in_a_quote() {
        let h = html("> [a\n> b](javascript:x)\n");
        assert!(h.contains("[a<br>\nb](javascript:x)") && !h.contains("href"), "{h}");
        assert_eq!(text("> [a\n> b](javascript:x)\n"), "> [a\n> b](javascript:x)\n");
    }

    #[test]
    fn task_lists_stay_text_as_in_the_reference() {
        let h = html("- [ ] a\n- [x] b\n");
        assert!(!h.contains("<input"), "{h}");
        assert!(h.contains("[ ] a"), "{h}");
        assert_eq!(text("- [ ] a\n"), "- [ ] a\n");
    }

    #[test]
    fn deep_nesting_is_flattened() {
        let src = format!("{}x\n{}", ">".repeat(5000), "y\n".repeat(2000));
        let h = html(&src);
        assert_eq!(h.matches("<blockquote>").count(), MAX_NESTING, "{}", h.len());
        let t = text(&src);
        assert!(t.len() < 2 * MAX_NESTING * 2100 + 10_000, "{}", t.len());
        let lists = format!("{}x\n", "- ".repeat(500));
        assert!(html(&lists).matches("<ul>").count() <= MAX_NESTING);
        assert!(text(&lists).ends_with("x\n"));
        let items = format!("{}- a\n- b\n", "> ".repeat(MAX_NESTING + 1));
        assert!(!html(&items).contains("ab"), "{}", html(&items));
    }

    #[test]
    fn links_allowed() {
        assert!(link_allowed("https://x"));
        assert!(link_allowed("cid:img1"));
        assert!(link_allowed("data:image/webp;base64,AA"));
        assert!(!link_allowed(" JAVASCRIPT:x"));
        assert!(!link_allowed("java\nscript:x"));
        assert!(!link_allowed("data:image/svg+xml;base64,AA"));
    }
}

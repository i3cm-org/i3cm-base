//! Text renditions for i3cm.
//!
//! - [`to_mdplain`]: `mdplain` is cut from `md`, never produced anew. The
//!   Markdown is read with `pulldown-cmark` (CommonMark, GFM tables, task
//!   lists, strikethrough, footnotes). Cut out by their source offsets:
//!   images, inline HTML tags and comments, link destinations and link
//!   reference definitions; links keep their text. A raw HTML block gives
//!   its text (`html2text`: tags, comments, link targets, images, scripts
//!   and styles go). Code
//!   blocks stay exactly as written, everything else (headings, lists,
//!   tables) too. Control characters other than newline and tab are
//!   dropped, as the core requires for this text type; outside code,
//!   trailing blanks and runs of blank lines go.
//! - [`verdict`]: the judgement on a rendition looks only at the produced
//!   text, never at a tool's exit code: characters per page, share of
//!   replacement characters, empty.
//! - `html_to_md` (feature `html`): HTML to Markdown with `htmd`, without
//!   active or invisible content.
//!
//! Untrusted input: Markdown is read in linear time. Raw HTML is read only
//! up to 400 000 tags per document and 2 000 levels of nesting
//! (measured on the parsed tree); beyond that it is cut.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "html")]
mod html;
mod htmltext;
#[cfg(feature = "html")]
pub use html::{html_to_md, promote_headers};

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
}

/// A change to the source: cut a range, put text in its place, or keep a
/// code block exactly as it is.
enum Edit {
    Cut,
    Replace(String),
    Code,
}

/// Cuts `mdplain` out of `md`.
pub fn to_mdplain(md: &str) -> String {
    // Lone carriage returns end lines too.
    let md = md.replace("\r\n", "\n").replace('\r', "\n");
    let md = md.as_str();
    let mut edits: Vec<(Range<usize>, Edit)> = Vec::new();
    // Open links: their whole range, and the range their content spans.
    let mut links: Vec<(Range<usize>, Option<Range<usize>>)> = Vec::new();
    // Depth inside an image or an HTML block: everything there goes.
    let mut skip = 0usize;
    // Tags all raw HTML blocks of the document may still bring to the
    // parser; blocks beyond it are cut.
    let mut html_budget = htmltext::MAX_TAGS;
    let mut it = Parser::new_ext(md, options()).into_offset_iter();
    for (ev, r) in it.by_ref() {
        if skip > 0 {
            match ev {
                Event::Start(_) => skip += 1,
                Event::End(_) => skip -= 1,
                _ => {}
            }
            continue;
        }
        match ev {
            Event::Start(Tag::Image { .. }) => {
                edits.push((r, Edit::Cut));
                skip = 1;
                continue;
            }
            // Raw HTML loses its tags, comments and active content, not its text.
            Event::Start(Tag::HtmlBlock) => {
                let text = html_block_text(&md[r.clone()], &mut html_budget);
                edits.push((
                    r,
                    if text.is_empty() {
                        Edit::Cut
                    } else {
                        Edit::Replace(text)
                    },
                ));
                skip = 1;
                continue;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                // An indented block starts after its first indent; keep that too.
                let line = md[..r.start].rfind('\n').map_or(0, |i| i + 1);
                let start = if md[line..r.start].chars().all(|c| c == ' ' || c == '\t') {
                    line
                } else {
                    r.start
                };
                edits.push((start..r.end, Edit::Code));
                skip = 1;
                widen(&mut links, &r);
                continue;
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                edits.push((r, Edit::Cut));
                continue;
            }
            Event::Start(Tag::Link { .. }) => {
                links.push((r, None));
                continue;
            }
            Event::End(TagEnd::Link) => {
                if let Some((whole, inner)) = links.pop() {
                    match inner {
                        Some(mut i) => {
                            // `[\*x](u)`: the text starts right after the bracket,
                            // escapes included.
                            if md.as_bytes()[whole.start] == b'[' {
                                i.start = i.start.min(whole.start + 1);
                            }
                            edits.push((whole.start..i.start, Edit::Cut));
                            edits.push((i.end..whole.end, Edit::Cut));
                        }
                        None => edits.push((whole, Edit::Cut)),
                    }
                    // The link as a whole is content of an enclosing link.
                    widen(&mut links, &r);
                }
                continue;
            }
            _ => {}
        }
        widen(&mut links, &r);
    }
    for (_, def) in it.reference_definitions().iter() {
        edits.push((def.span.clone(), Edit::Cut));
    }
    tidy(md, edits)
}

/// The text of a raw HTML block (see [`htmltext`]): tags, comments, link
/// targets, images, scripts and styles go, entities are decoded, table
/// cells come line by line. Empty when the block is not read.
fn html_block_text(html: &str, budget: &mut usize) -> String {
    let tags = htmltext::tags(html);
    if tags > *budget {
        *budget = 0;
        return String::new();
    }
    *budget -= tags;
    htmltext::text(html)
        .unwrap_or_default()
        .trim_matches('\n')
        .to_string()
}

/// The innermost open link spans `r` too.
fn widen(links: &mut [(Range<usize>, Option<Range<usize>>)], r: &Range<usize>) {
    if let Some((_, inner)) = links.last_mut() {
        *inner = Some(match inner.take() {
            Some(i) => i.start.min(r.start)..i.end.max(r.end),
            None => r.clone(),
        });
    }
}

/// Applies `edits` to `s` (they may overlap), then drops control characters but
/// newline and tab everywhere, and outside code blocks also trailing blanks
/// and runs of blank lines. The result ends in exactly one newline.
fn tidy(s: &str, mut edits: Vec<(Range<usize>, Edit)>) -> String {
    edits.retain(|(r, _)| r.start < r.end);
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(s.len());
    let mut prose = String::new();
    let mut blanks = 0;
    let mut pos = 0;
    for (r, e) in edits {
        if r.start > pos {
            prose.push_str(&s[pos..r.start]);
        }
        match e {
            Edit::Cut => {}
            Edit::Replace(t) => {
                prose.push_str(&t);
                prose.push('\n');
            }
            // A code block an earlier cut reached into: what is left, as prose.
            Edit::Code if r.start < pos => {
                if r.end > pos {
                    prose.push_str(&s[pos..r.end]);
                }
            }
            Edit::Code => {
                // The start of its line (`> `, `- `) goes with the block.
                let lead = prose.rfind('\n').map_or(0, |i| i + 1);
                let lead = prose.split_off(lead);
                flush(&mut out, &mut prose, &mut blanks);
                let code: String = lead
                    .chars()
                    .chain(s[r.clone()].chars())
                    .filter(|c| !c.is_control() || *c == '\t' || *c == '\n')
                    .collect();
                out.push_str(&code);
                if !code.ends_with('\n') {
                    out.push('\n');
                }
                blanks = 0;
            }
        }
        pos = pos.max(r.end);
    }
    if pos < s.len() {
        prose.push_str(&s[pos..]);
    }
    flush(&mut out, &mut prose, &mut blanks);
    out.trim_matches('\n').to_string() + "\n"
}

fn flush(out: &mut String, prose: &mut String, blanks: &mut usize) {
    for line in prose.lines() {
        let l: String = line
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect();
        let l = l.trim_end();
        if l.trim().is_empty() {
            *blanks += 1;
            if *blanks > 1 {
                continue;
            }
            out.push('\n');
            continue;
        }
        *blanks = 0;
        out.push_str(l);
        out.push('\n');
    }
    prose.clear();
}

/// Thresholds of the verdict. The defaults are starting values; set them per deployment.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Thresholds {
    /// Below this many visible characters per page the result is `poor`.
    pub min_chars_per_page: f64,
    /// Above this share of replacement characters the result is `poor`.
    pub max_replacement_ratio: f64,
    /// Below this many visible characters in total the result is `empty`.
    pub min_chars_total: usize,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            min_chars_per_page: 100.0,
            max_replacement_ratio: 0.01,
            min_chars_total: 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Grade {
    Ok,
    Poor,
    Empty,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Verdict {
    pub grade: Grade,
    pub pages: u32,
    pub chars: usize,
    pub chars_per_page: f64,
    pub replacement_chars: usize,
    pub replacement_ratio: f64,
    pub tables: usize,
}

/// Is this a character a reader sees as damage? U+FFFD, controls, private use.
fn is_replacement(c: char) -> bool {
    c == '\u{FFFD}'
        || (c.is_control() && c != '\n' && c != '\t' && c != '\r' && c != '\u{0C}')
        || ('\u{E000}'..='\u{F8FF}').contains(&c)
}

/// Counts the tables of a Markdown text.
pub fn count_tables(md: &str) -> usize {
    Parser::new_ext(md, options())
        .filter(|e| matches!(e, Event::Start(Tag::Table(_))))
        .count()
}

pub fn verdict(text: &str, pages: u32, th: &Thresholds) -> Verdict {
    let visible: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let chars = visible.len();
    let repl = visible.iter().filter(|c| is_replacement(**c)).count();
    let pages_n = pages.max(1);
    let cpp = chars as f64 / pages_n as f64;
    let ratio = if chars == 0 {
        0.0
    } else {
        repl as f64 / chars as f64
    };
    let grade = if chars < th.min_chars_total {
        Grade::Empty
    } else if cpp < th.min_chars_per_page || ratio > th.max_replacement_ratio {
        Grade::Poor
    } else {
        Grade::Ok
    };
    Verdict {
        grade,
        pages: pages_n,
        chars,
        chars_per_page: (cpp * 10.0).round() / 10.0,
        replacement_chars: repl,
        replacement_ratio: (ratio * 10000.0).round() / 10000.0,
        tables: count_tables(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The cases of the former line filter, unchanged.

    #[test]
    fn cuts_images_and_comments() {
        let md = "# Title\n\n![figure](img/a.png)\n\n<!-- image -->\n\nSee [the docs](https://x.y/z) now.\n\n\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let p = to_mdplain(md);
        assert_eq!(
            p,
            "# Title\n\nSee the docs now.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"
        );
    }

    #[test]
    fn keeps_angle_brackets_that_are_not_tags() {
        let p = to_mdplain("a < b and c > d, mail <info@example.org>, <https://e.org>\n");
        assert!(p.contains("a < b and c > d"));
        assert!(p.contains("info@example.org"));
        assert!(p.contains("https://e.org"));
    }

    #[test]
    fn removes_simple_tags() {
        assert_eq!(to_mdplain("x<br>y <span class=\"q\">z</span>\n"), "xy z\n");
    }

    #[test]
    fn drops_control_characters_but_keeps_tab() {
        assert_eq!(
            to_mdplain("a\u{0C}b\tc\u{7}d\r\ne\u{1B}[0m\n"),
            "ab\tcd\ne[0m\n"
        );
    }

    #[test]
    fn unterminated_comment_drops_rest() {
        assert_eq!(to_mdplain("a\n<!-- never closed\nb\n"), "a\n");
    }

    #[test]
    fn verdict_grades() {
        let th = Thresholds::default();
        assert_eq!(verdict("", 1, &th).grade, Grade::Empty);
        assert_eq!(
            verdict("short text here, two pages of nothing", 2, &th).grade,
            Grade::Poor
        );
        let good = "Sehr geehrte Damen und Herren, ".repeat(10);
        assert_eq!(verdict(&good, 1, &th).grade, Grade::Ok);
        let bad = format!("{}{}", good, "\u{FFFD}".repeat(20));
        let v = verdict(&bad, 1, &th);
        assert_eq!(v.grade, Grade::Poor);
        assert_eq!(v.replacement_chars, 20);
    }

    #[test]
    fn counts_tables() {
        assert_eq!(
            count_tables("| a |\n|---|\n|1|\n\n| b | c |\n| :-- | --: |\n"),
            2
        );
        assert_eq!(count_tables("--- not a table\n"), 0);
    }

    // Where a line filter fails.

    #[test]
    fn code_stays_as_written() {
        let md = "Use:\n\n```html\n<b>bold</b> ![x](y.png) [a](b)\n```\n\n    <i>indented</i> ![z](w)\n\nand `<br>` inline.\n";
        let p = to_mdplain(md);
        assert!(p.contains("<b>bold</b> ![x](y.png) [a](b)"), "{p}");
        assert!(p.contains("    <i>indented</i> ![z](w)"), "{p}");
        assert!(p.contains("`<br>`"), "{p}");
    }

    #[test]
    fn reference_links_keep_their_text_and_lose_the_definition() {
        let md = "See [the docs][d] and [Other] and ![pic][p].\n\n[d]: https://x.y/z \"Title\"\n[other]: <https://o.example>\n[p]: img.png\n";
        assert_eq!(to_mdplain(md), "See the docs and Other and .\n");
    }

    #[test]
    fn html_blocks_keep_their_text() {
        let md = "Before\n\n<div class=\"x\">\n<p>inside &amp; more</p>\n</div>\n\nAfter <span\nclass=\"y\">text</span> end\n\n<!--\nmany\nlines\n-->\nLast\n";
        let p = to_mdplain(md);
        assert!(!p.contains('<') && !p.contains("many"), "{p}");
        for w in ["Before", "inside & more", "After", "text", "end", "Last"] {
            assert!(p.contains(w), "{w}: {p}");
        }
        let p = to_mdplain(
            "Text\n<div>Betrag: 12 €</div>\nnext line\n\n<table><tr><td>12,50</td><td>EUR</td></tr></table>\n\n<script>alert(1)</script>\n<style>p{}</style>\n",
        );
        for w in ["Text", "Betrag: 12 €", "next line", "12,50", "EUR"] {
            assert!(p.contains(w), "{w}: {p}");
        }
        assert!(!p.contains("alert") && !p.contains("p{}"), "{p}");
    }

    #[test]
    fn deep_or_huge_html_is_cut_not_read() {
        let deep = format!("Vorher\n\n{}tief\n\nNachher\n", "<div></x>".repeat(5_000));
        assert_eq!(to_mdplain(&deep), "Vorher\n\nNachher\n");
        // Many blocks share one budget of start tags.
        let many = "<div><b>a</b></div>\n\n".repeat(110_000);
        let t = std::time::Instant::now();
        let p = to_mdplain(&many);
        assert!(t.elapsed().as_secs() < 30);
        assert_eq!(p.matches('a').count(), 100_000, "{}", p.len());
    }

    #[test]
    fn html_blocks_drop_link_targets_and_images() {
        let p = to_mdplain(
            "<p>Ein <a href=\"https://x.y/z\">Link</a> <img src=a.png alt=\"Bild\"> Ende</p>\n",
        );
        assert!(
            p.contains("Link")
                && p.contains("Ende")
                && !p.contains("x.y")
                && !p.contains("Bild")
                && !p.contains('['),
            "{p}"
        );
    }

    #[test]
    fn code_in_quotes_and_lists_keeps_its_line() {
        assert_eq!(
            to_mdplain("> ```\n> <b>x</b>\n> ```\n"),
            "> ```\n> <b>x</b>\n> ```\n"
        );
        assert_eq!(
            to_mdplain("- item\n\n  ```\n  code\n  ```\n"),
            "- item\n\n  ```\n  code\n  ```\n"
        );
    }

    #[test]
    fn code_blocks_keep_blank_lines_and_trailing_blanks() {
        let md = "Text\n\n```\na  \n\n\n\nb\x07\n```\n\n\n\nEnd\n";
        assert_eq!(to_mdplain(md), "Text\n\n```\na  \n\n\n\nb\n```\n\nEnd\n");
    }

    #[test]
    fn carriage_returns_end_lines() {
        assert_eq!(to_mdplain("a\rb\r\nc\n"), "a\nb\nc\n");
    }

    #[test]
    fn footnotes_stay_and_escapes_in_links_keep_their_backslash() {
        assert_eq!(
            to_mdplain("Siehe[^1] dort.\n\n[^1]: Ebenda\n"),
            "Siehe[^1] dort.\n\n[^1]: Ebenda\n"
        );
        assert_eq!(to_mdplain("[\\*x](u) y\n"), "\\*x y\n");
    }

    #[test]
    fn hostile_inputs_end_quickly() {
        for md in [
            "[".repeat(50_000),
            "![".repeat(50_000),
            "<".repeat(50_000),
            "> ".repeat(20_000) + "x",
            "*".repeat(50_000),
            "[a](".repeat(20_000),
            "<!--".repeat(20_000),
            "`".repeat(50_000),
        ] {
            let t = std::time::Instant::now();
            let p = to_mdplain(&md);
            assert!(t.elapsed().as_secs() < 5 && p.ends_with('\n'));
            assert_eq!(to_mdplain(&p), to_mdplain(&to_mdplain(&p)));
        }
    }

    #[test]
    fn links_keep_formatted_text_and_images_in_links_go() {
        assert_eq!(
            to_mdplain("A [**bold** link](u) and [![logo](l.png)](home) end\n"),
            "A **bold** link and  end\n"
        );
        assert_eq!(to_mdplain("[outer [inner](i)](o)\n"), "[outer inner](o)\n");
        assert_eq!(to_mdplain("Empty [](x) link\n"), "Empty  link\n");
    }

    #[test]
    fn brackets_that_are_no_links_stay() {
        let p = to_mdplain("[not a link] and [x] (y) and a[1]\n");
        assert_eq!(p, "[not a link] and [x] (y) and a[1]\n");
    }

    #[test]
    fn headings_lists_and_tables_stay() {
        let md = "Title\n=====\n\n- one\n- [x] done\n  1. nested\n\n> quote with <b>tag</b>\n\na | b\n--|--\n1 | ~~2~~\n";
        let p = to_mdplain(md);
        assert_eq!(
            p,
            "Title\n=====\n\n- one\n- [x] done\n  1. nested\n\n> quote with tag\n\na | b\n--|--\n1 | ~~2~~\n"
        );
        assert_eq!(count_tables(md), 1);
    }

    #[test]
    fn empty_and_blank_inputs() {
        assert_eq!(to_mdplain(""), "\n");
        assert_eq!(to_mdplain("\n\n  \n"), "\n");
        assert_eq!(to_mdplain("![only](image.png)\n"), "\n");
    }

    #[test]
    fn multibyte_text_survives_cuts() {
        assert_eq!(
            to_mdplain("Grüße <b>aus</b> Köln [Straße](ü) ✓\n"),
            "Grüße aus Köln Straße ✓\n"
        );
    }
}

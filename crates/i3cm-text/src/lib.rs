//! Text renditions for i3cm.
//!
//! - [`to_mdplain`]: `mdplain` is cut from `md`, never produced anew. The
//!   Markdown is read with `pulldown-cmark` (CommonMark and GFM tables);
//!   images, raw HTML (blocks, inline tags, comments, image placeholders),
//!   link destinations and link reference definitions are cut out by their
//!   source offsets, links keep their text, and everything else (headings,
//!   lists, tables, code) stays as written. Control characters other than
//!   newline and tab are dropped, as the core requires for this text type.
//! - [`verdict`]: the judgement on a rendition looks only at the produced
//!   text, never at a tool's exit code: characters per page, share of
//!   replacement characters, empty.
//! - `html_to_md` (feature `html`): HTML to Markdown with `htmd`, without
//!   active or invisible content.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "html")]
mod html;
#[cfg(feature = "html")]
pub use html::{html_to_md, promote_headers};

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Cuts `mdplain` out of `md`.
pub fn to_mdplain(md: &str) -> String {
    let mut cuts: Vec<Range<usize>> = Vec::new();
    // Open links: their whole range, and the range their content spans.
    let mut links: Vec<(Range<usize>, Option<Range<usize>>)> = Vec::new();
    // Depth inside an image or an HTML block: everything there goes.
    let mut skip = 0usize;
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
            Event::Start(Tag::Image { .. }) | Event::Start(Tag::HtmlBlock) => {
                cuts.push(r);
                skip = 1;
                continue;
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                cuts.push(r);
                continue;
            }
            Event::Start(Tag::Link { .. }) => {
                links.push((r, None));
                continue;
            }
            Event::End(TagEnd::Link) => {
                if let Some((whole, inner)) = links.pop() {
                    match inner {
                        Some(i) => {
                            cuts.push(whole.start..i.start);
                            cuts.push(i.end..whole.end);
                        }
                        None => cuts.push(whole),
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
        cuts.push(def.span.clone());
    }
    tidy(&cut(md, cuts))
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

/// `s` without the byte ranges in `cuts` (they may overlap).
fn cut(s: &str, mut cuts: Vec<Range<usize>>) -> String {
    cuts.retain(|r| r.start < r.end);
    cuts.sort_by_key(|r| r.start);
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    for r in cuts {
        if r.start > pos {
            out.push_str(&s[pos..r.start]);
        }
        pos = pos.max(r.end);
    }
    if pos < s.len() {
        out.push_str(&s[pos..]);
    }
    out
}

/// Drops control characters but newline and tab, trailing blanks, and runs
/// of blank lines; the result ends in exactly one newline.
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blanks = 0;
    for line in s.lines() {
        let l: String = line.chars().filter(|c| !c.is_control() || *c == '\t').collect();
        let l = l.trim_end();
        if l.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
            out.push('\n');
            continue;
        }
        blanks = 0;
        out.push_str(l);
        out.push('\n');
    }
    out.trim_matches('\n').to_string() + "\n"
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
        Thresholds { min_chars_per_page: 100.0, max_replacement_ratio: 0.01, min_chars_total: 20 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "lowercase"))]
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
    Parser::new_ext(md, options()).filter(|e| matches!(e, Event::Start(Tag::Table(_)))).count()
}

pub fn verdict(text: &str, pages: u32, th: &Thresholds) -> Verdict {
    let visible: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let chars = visible.len();
    let repl = visible.iter().filter(|c| is_replacement(**c)).count();
    let pages_n = pages.max(1);
    let cpp = chars as f64 / pages_n as f64;
    let ratio = if chars == 0 { 0.0 } else { repl as f64 / chars as f64 };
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
        assert_eq!(p, "# Title\n\nSee the docs now.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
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
        assert_eq!(to_mdplain("a\u{0C}b\tc\u{7}d\r\ne\u{1B}[0m\n"), "ab\tcd\ne[0m\n");
    }

    #[test]
    fn unterminated_comment_drops_rest() {
        assert_eq!(to_mdplain("a\n<!-- never closed\nb\n"), "a\n");
    }

    #[test]
    fn verdict_grades() {
        let th = Thresholds::default();
        assert_eq!(verdict("", 1, &th).grade, Grade::Empty);
        assert_eq!(verdict("short text here, two pages of nothing", 2, &th).grade, Grade::Poor);
        let good = "Sehr geehrte Damen und Herren, ".repeat(10);
        assert_eq!(verdict(&good, 1, &th).grade, Grade::Ok);
        let bad = format!("{}{}", good, "\u{FFFD}".repeat(20));
        let v = verdict(&bad, 1, &th);
        assert_eq!(v.grade, Grade::Poor);
        assert_eq!(v.replacement_chars, 20);
    }

    #[test]
    fn counts_tables() {
        assert_eq!(count_tables("| a |\n|---|\n|1|\n\n| b | c |\n| :-- | --: |\n"), 2);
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
    fn multiline_html_goes_whole() {
        let md = "Before\n\n<div class=\"x\">\n<p>inside</p>\n</div>\n\nAfter <span\nclass=\"y\">text</span> end\n\n<!--\nmany\nlines\n-->\nLast\n";
        let p = to_mdplain(md);
        assert!(!p.contains('<') && !p.contains("many"), "{p}");
        assert!(p.contains("Before") && p.contains("After") && p.contains("text") && p.contains("end") && p.contains("Last"), "{p}");
    }

    #[test]
    fn links_keep_formatted_text_and_images_in_links_go() {
        assert_eq!(to_mdplain("A [**bold** link](u) and [![logo](l.png)](home) end\n"), "A **bold** link and  end\n");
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
        assert_eq!(p, "Title\n=====\n\n- one\n- [x] done\n  1. nested\n\n> quote with tag\n\na | b\n--|--\n1 | ~~2~~\n");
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
        assert_eq!(to_mdplain("Grüße <b>aus</b> Köln [Straße](ü) ✓\n"), "Grüße aus Köln Straße ✓\n");
    }
}

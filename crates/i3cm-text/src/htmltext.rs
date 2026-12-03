//! HTML as plain text, with `html2text`, within limits for untrusted input.
//!
//! The parser needs time that grows with the number of tags times the
//! depth of the tree (start and end tags alike), and the converters walk
//! the tree recursively. So the tags are counted first (cheap, never too
//! few), the tree is parsed only up to [`MAX_TAGS`] and its real depth
//! measured without recursion; deeper than [`MAX_DEPTH`] it is not read.

use html2text::render::TrivialDecorator;
use html2text::{Handle, RcDom};

/// More tags than this: the HTML is not read. Measured worst case below it
/// (release build): 30 000 nested elements and 30 000 end tags that close
/// nothing, about 3.5 s; at 100 000 tags it was 8.7 s.
pub(crate) const MAX_TAGS: usize = 60_000;
/// A tree deeper than this is not read.
pub(crate) const MAX_DEPTH: usize = 2_000;

/// Elements whose content is not text a reader sees, or is active.
const SKIP: [&str; 13] = ["script", "style", "head", "noscript", "template", "iframe", "object", "embed", "svg", "math", "form", "img", "picture"];

/// Why HTML was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    TooManyTags,
    TooDeep,
    Unreadable,
}

/// `<` followed by a letter or `/`: every start and end tag, and some text
/// that only looks like one, so never fewer than the parser sees.
pub(crate) fn tags(html: &str) -> usize {
    html.as_bytes().windows(2).filter(|w| w[0] == b'<' && (w[1].is_ascii_alphabetic() || w[1] == b'/')).count()
}

fn config() -> html2text::config::Config<TrivialDecorator> {
    html2text::config::with_decorator(TrivialDecorator::new()).raw_mode(true).no_table_borders().no_link_wrapping()
}

/// The parsed tree and its depth, or why it is not read.
pub(crate) fn parse(html: &str) -> Result<(RcDom, usize), Refused> {
    if tags(html) > MAX_TAGS {
        return Err(Refused::TooManyTags);
    }
    let dom = config().parse_html(html.as_bytes()).map_err(|_| Refused::Unreadable)?;
    let d = depth(&dom);
    if d > MAX_DEPTH {
        return Err(Refused::TooDeep);
    }
    Ok((dom, d))
}

/// The depth of the tree, walked with a stack of its own.
fn depth(dom: &RcDom) -> usize {
    let mut stack: Vec<(Handle, usize)> = vec![(dom.document.clone(), 0)];
    let mut max = 0;
    while let Some((h, d)) = stack.pop() {
        max = max.max(d);
        for c in h.children.borrow().iter() {
            stack.push((c.clone(), d + 1));
        }
    }
    max
}

/// Removes the [`SKIP`] elements from the tree.
fn prune(dom: &RcDom) {
    let mut stack: Vec<Handle> = vec![dom.document.clone()];
    while let Some(h) = stack.pop() {
        h.children.borrow_mut().retain(|c| match &c.data {
            html2text::Element { name, .. } => !SKIP.contains(&&*name.local),
            _ => true,
        });
        stack.extend(h.children.borrow().iter().cloned());
    }
}

/// The text of a parsed tree: no tags, comments, links targets, images,
/// scripts or styles; table cells line by line.
pub(crate) fn render(dom: RcDom) -> String {
    prune(&dom);
    let cfg = config();
    cfg.dom_to_render_tree(&dom).and_then(|t| cfg.render_to_string(t, usize::MAX >> 2)).unwrap_or_default()
}

/// The text of `html`, or why it is not read.
pub(crate) fn text(html: &str) -> Result<String, Refused> {
    parse(html).map(|(dom, _)| render(dom))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_images_and_active_content_leave_no_trace() {
        let t = text("<p>Ein <a href=\"https://x.y/z\">Link</a> und <img src=a.png alt=\"Bild\"> Ende</p><noscript>ns</noscript><form>f<input value=v></form><svg><text>s</text></svg><script>x()</script>").unwrap();
        assert_eq!(t.split_whitespace().collect::<Vec<_>>().join(" "), "Ein Link und Ende");
    }

    #[test]
    fn real_depth_counts_not_the_tags() {
        // Stray end tags and `/>` on ordinary elements do not close anything.
        for h in ["<div></x>".repeat(3_000), "<div/>".repeat(3_000), (0..3_000).map(|i| format!("<div><object id={i}></div>")).collect()] {
            assert_eq!(parse(&h).err(), Some(Refused::TooDeep));
        }
        assert_eq!(parse(&"<p>x".repeat(70_000)).err(), Some(Refused::TooManyTags));
        // End tags cost time too: deep spans, then end tags that close nothing.
        let h = "<span>".repeat(49_000) + &"</p>".repeat(1_000_000);
        assert_eq!(parse(&h).err(), Some(Refused::TooManyTags));
        let h = "<span>".repeat(1_900) + &"</p>".repeat(58_000);
        let t = std::time::Instant::now();
        assert!(parse(&h).is_ok());
        assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
        let (_, d) = parse("<div><p>a<br>b</p></div>").unwrap();
        assert!(d < 10, "{d}");
        assert_eq!(tags("a < b, <1>, <b>x</b>"), 2);
    }

    #[test]
    fn rendering_at_the_depth_limit_fits_a_small_stack() {
        for h in ["<div>".repeat(1_900) + "x", "<table><tr><td>".repeat(450) + "x"] {
            let t = std::time::Instant::now();
            let r = std::thread::Builder::new().stack_size(512 << 10).spawn(move || text(&h)).unwrap().join().unwrap();
            assert!(r.unwrap().contains('x'));
            assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
        }
    }

    #[test]
    fn many_shallow_tags_are_quick() {
        let h = "<p>Hallo <b>Welt</b></p><table><tr><td>1</td></tr></table>".repeat(4_000);
        assert!(tags(&h) <= MAX_TAGS);
        let t = std::time::Instant::now();
        assert!(text(&h).unwrap().contains("Welt"));
        assert!(t.elapsed().as_secs() < 20);
    }
}

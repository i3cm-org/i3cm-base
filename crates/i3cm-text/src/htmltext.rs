//! HTML as plain text, with `html2text`, within limits for untrusted input.
//!
//! The parser needs time that grows with the number of tokens times the
//! depth of its stack of open elements, and the converters walk the tree
//! recursively. So the tree is built through [`DepthGuard`], which measures
//! the real depth of every inserted node; the input goes to the parser in
//! pieces, and parsing stops after the piece that went deeper than
//! [`MAX_DEPTH`], or after the piece whose measurements together took more
//! than [`MAX_STEPS`]. The tags are counted first (cheap, never too few)
//! and bound the rest: more than [`MAX_TAGS`] are not read.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use html2text::render::TrivialDecorator;
use html2text::{Handle, RcDom};
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, QualName};

/// More tags than this: the HTML is not read. Measured worst case below it
/// (release build, `worst_case_stays_within_seconds`): 1 990 nested
/// elements, then 398 000 end tags that close nothing, about 3 s; nodes
/// inserted that deep run out of [`MAX_STEPS`] first. A sheet of
/// about 27 000 rows by 5 columns as LibreOffice writes it fits.
pub(crate) const MAX_TAGS: usize = 400_000;
/// A tree deeper than this is not read.
pub(crate) const MAX_DEPTH: usize = 2_000;
/// Steps all depth measurements of one parse may take together (each node
/// costs its depth). Ordinary HTML needs a few per node; HTML that inserts
/// many nodes deep down runs out and is not read.
pub(crate) const MAX_STEPS: usize = 40_000_000;
/// Elements the parser may create beyond two per counted tag (it adds
/// implied ones like `tbody` and re-creates formatting elements that a
/// block closed); more and the HTML is not read.
pub(crate) const EXTRA_ELEMENTS: usize = 100_000;
/// Width for html2text: raw mode does not wrap, but its table sizing adds
/// to the width, so it must not be near `usize::MAX`.
const WIDTH: usize = 1 << 16;
/// The parser gets the input in pieces of this many bytes; after each the
/// depth and the steps are checked. Small, because one piece can make the
/// parser re-create many formatting elements (512 bytes: at most about
/// 250 000 nodes beyond the budget).
const PIECE: usize = 512;

/// Elements whose content is not text a reader sees, or is active.
const SKIP: [&str; 13] = [
    "script", "style", "head", "noscript", "template", "iframe", "object", "embed", "svg", "math",
    "form", "img", "picture",
];

/// Why HTML was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    TooManyTags,
    TooDeep,
    TooMuchWork,
    TooManyElements,
}

/// `<` followed by a letter or `/`: every start and end tag, and some text
/// that only looks like one, so never fewer than the parser sees.
pub(crate) fn tags(html: &str) -> usize {
    html.as_bytes()
        .windows(2)
        .filter(|w| w[0] == b'<' && (w[1].is_ascii_alphabetic() || w[1] == b'/'))
        .count()
}

fn config() -> html2text::config::Config<TrivialDecorator> {
    html2text::config::with_decorator(TrivialDecorator::new())
        .raw_mode(true)
        .no_table_borders()
        .no_link_wrapping()
}

/// The parsed tree and its depth, or why it is not read.
pub(crate) fn parse(html: &str) -> Result<(RcDom, usize), Refused> {
    let n = tags(html);
    if n > MAX_TAGS {
        return Err(Refused::TooManyTags);
    }
    let max_elements = 2 * n + EXTRA_ELEMENTS;
    let deepest = Rc::new(Cell::new(0usize));
    let steps = Rc::new(Cell::new(0usize));
    let elements = Rc::new(Cell::new(0usize));
    let guard = DepthGuard {
        dom: RcDom::default(),
        deepest: deepest.clone(),
        steps: steps.clone(),
        elements: elements.clone(),
        templates: RefCell::new(HashMap::new()),
    };
    // As html2text parses: scripting off.
    let opts = html5ever::ParseOpts {
        tree_builder: html5ever::tree_builder::TreeBuilderOpts {
            scripting_enabled: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut parser = html5ever::parse_document(guard, opts);
    let mut rest = html;
    while !rest.is_empty() {
        let mut cut = rest.len().min(PIECE);
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        parser.process(StrTendril::from_slice(&rest[..cut]));
        rest = &rest[cut..];
        if deepest.get() > MAX_DEPTH {
            return Err(Refused::TooDeep);
        }
        if steps.get() > MAX_STEPS {
            return Err(Refused::TooMuchWork);
        }
        if elements.get() > max_elements {
            return Err(Refused::TooManyElements);
        }
    }
    let dom = parser.finish();
    let d = depth(&dom);
    if d > MAX_DEPTH {
        return Err(Refused::TooDeep);
    }
    Ok((dom, d))
}

/// html2text's tree, built through html5ever, with the depth of every
/// inserted node measured along its parents (and from a template's
/// contents on to the template). The walk stops above [`MAX_DEPTH`], so it
/// costs no more than the parser's own work for the same node.
struct DepthGuard {
    dom: RcDom,
    deepest: Rc<Cell<usize>>,
    /// Steps of all measurements so far, and one per created element (the
    /// parser re-creates formatting elements without a tag for each); above
    /// [`MAX_STEPS`] no more are taken.
    steps: Rc<Cell<usize>>,
    /// Elements created so far.
    elements: Rc<Cell<usize>>,
    /// Contents of a template → the template.
    templates: RefCell<HashMap<*const (), Handle>>,
}

impl DepthGuard {
    fn measure(&self, node: &Handle) {
        if self.steps.get() > MAX_STEPS {
            return;
        }
        let mut d = 0;
        let mut cur = node.clone();
        while d <= MAX_DEPTH {
            let parent = cur.parent.take();
            cur.parent.set(parent.clone());
            match parent.and_then(|w| w.upgrade()) {
                Some(p) => cur = p,
                None => match self
                    .templates
                    .borrow()
                    .get(&(Rc::as_ptr(&cur) as *const ()))
                {
                    Some(t) => cur = t.clone(),
                    None => break,
                },
            }
            d += 1;
        }
        self.steps.set(self.steps.get() + d + 1);
        if d > self.deepest.get() {
            self.deepest.set(d);
        }
    }

    fn measure_child(&self, parent: &Handle) {
        // The new node is the last child of `parent` (text may have been
        // merged into the last text node there).
        if let Some(c) = parent.children.borrow().last() {
            self.measure(c);
        }
    }
}

impl TreeSink for DepthGuard {
    type Handle = Handle;
    type Output = RcDom;
    type ElemName<'a> = <RcDom as TreeSink>::ElemName<'a>;

    fn finish(self) -> RcDom {
        self.dom
    }
    fn parse_error(&self, msg: std::borrow::Cow<'static, str>) {
        self.dom.parse_error(msg)
    }
    fn get_document(&self) -> Handle {
        self.dom.get_document()
    }
    fn elem_name<'a>(&'a self, target: &'a Handle) -> Self::ElemName<'a> {
        self.dom.elem_name(target)
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.steps.set(self.steps.get() + 1);
        self.elements.set(self.elements.get() + 1);
        #[cfg(test)]
        tests::CREATED.with(|c| c.set(c.get() + 1));
        self.dom.create_element(name, attrs, flags)
    }
    fn create_comment(&self, text: StrTendril) -> Handle {
        self.dom.create_comment(text)
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.dom.create_pi(target, data)
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.dom.append(parent, child);
        self.measure_child(parent);
    }
    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        self.dom
            .append_based_on_parent_node(element, prev_element, child);
        self.measure_child(prev_element);
        self.measure(element);
    }
    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.dom
            .append_doctype_to_document(name, public_id, system_id)
    }
    fn mark_script_already_started(&self, node: &Handle) {
        self.dom.mark_script_already_started(node)
    }
    fn pop(&self, node: &Handle) {
        self.dom.pop(node)
    }
    fn get_template_contents(&self, target: &Handle) -> Handle {
        let c = self.dom.get_template_contents(target);
        self.templates
            .borrow_mut()
            .insert(Rc::as_ptr(&c) as *const (), target.clone());
        c
    }
    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode)
    }
    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        self.dom.append_before_sibling(sibling, new_node);
        self.measure(sibling);
    }
    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        self.dom.add_attrs_if_missing(target, attrs)
    }
    fn associate_with_form(
        &self,
        target: &Handle,
        form: &Handle,
        nodes: (&Handle, Option<&Handle>),
    ) {
        self.dom.associate_with_form(target, form, nodes)
    }
    fn remove_from_parent(&self, target: &Handle) {
        self.dom.remove_from_parent(target)
    }
    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent);
        self.measure_child(new_parent);
    }
    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(handle)
    }
    fn set_current_line(&self, line: u64) {
        self.dom.set_current_line(line)
    }
    fn allow_declarative_shadow_roots(&self, intended_parent: &Handle) -> bool {
        self.dom.allow_declarative_shadow_roots(intended_parent)
    }
    fn attach_declarative_shadow(
        &self,
        location: &Handle,
        template: &Handle,
        attrs: &[Attribute],
    ) -> bool {
        self.dom
            .attach_declarative_shadow(location, template, attrs)
    }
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
    cfg.dom_to_render_tree(&dom)
        .and_then(|t| cfg.render_to_string(t, WIDTH))
        .unwrap_or_default()
}

/// The text of `html`, or why it is not read.
pub(crate) fn text(html: &str) -> Result<String, Refused> {
    parse(html).map(|(dom, _)| render(dom))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Elements created by the parser in this test thread.
        pub(super) static CREATED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn links_images_and_active_content_leave_no_trace() {
        let t = text("<p>Ein <a href=\"https://x.y/z\">Link</a> und <img src=a.png alt=\"Bild\"> Ende</p><noscript>ns</noscript><form>f<input value=v></form><svg><text>s</text></svg><script>x()</script>").unwrap();
        assert_eq!(
            t.split_whitespace().collect::<Vec<_>>().join(" "),
            "Ein Link und Ende"
        );
    }

    #[test]
    fn real_depth_counts_not_the_tags() {
        // Stray end tags and `/>` on ordinary elements do not close anything.
        for h in [
            "<div></x>".repeat(3_000),
            "<div/>".repeat(3_000),
            (0..3_000)
                .map(|i| format!("<div><object id={i}></div>"))
                .collect(),
            "<template>".repeat(3_000),
            (0..3_000)
                .map(|i| format!("<b id={i}><p>"))
                .collect::<String>()
                + "x",
        ] {
            assert!(
                matches!(
                    parse(&h),
                    Err(Refused::TooDeep | Refused::TooMuchWork | Refused::TooManyElements)
                ),
                "{}",
                &h[..30]
            );
        }
        assert_eq!(
            parse(&"<p>x".repeat(MAX_TAGS + 1)).err(),
            Some(Refused::TooManyTags)
        );
        let (_, d) = parse("<div><p>a<br>b</p></div>").unwrap();
        assert!(d < 10, "{d}");
        assert_eq!(tags("a < b, <1>, <b>x</b>"), 2);
    }

    #[test]
    fn foster_parenting_stays_shallow_and_quick() {
        let t = std::time::Instant::now();
        let (_, d) = parse(&"<table><div>".repeat(3_000)).unwrap();
        assert!(
            d <= MAX_DEPTH && t.elapsed().as_secs() < 10,
            "{d} {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn deep_input_stops_early() {
        // Parsing ends after the piece that went too deep, not at the end.
        let h = "<span>".repeat(300_000);
        let t = std::time::Instant::now();
        assert_eq!(parse(&h).err(), Some(Refused::TooDeep));
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }

    #[test]
    fn large_shallow_office_html_is_read() {
        // A sheet of 20 000 rows by 5 columns as LibreOffice writes it.
        let row = "<tr><td><font face=\"Arial\">a</font></td><td>1</td><td>2</td><td>3</td><td>4</td></tr>";
        let h = format!("<table>{}</table>", row.repeat(20_000));
        assert!(tags(&h) > 60_000 && tags(&h) <= MAX_TAGS, "{}", tags(&h));
        let t = std::time::Instant::now();
        let (_, d) = parse(&h).unwrap();
        assert!(
            d < 10 && t.elapsed().as_secs() < 20,
            "{d} {:?}",
            t.elapsed()
        );
        // and what the callers do with it
        let t = std::time::Instant::now();
        let txt = text(&h).unwrap();
        assert!(txt.matches('a').count() >= 20_000);
        eprintln!("sheet text: {:?}", t.elapsed());
        assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
    }

    #[test]
    fn many_nodes_deep_down_run_out_of_steps() {
        let h = "<span>".repeat(MAX_DEPTH - 10) + &"<i></i>".repeat((MAX_TAGS - MAX_DEPTH) / 2);
        let t = std::time::Instant::now();
        assert_eq!(parse(&h).err(), Some(Refused::TooMuchWork));
        eprintln!("deep inserts: {:?}", t.elapsed());
        assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
    }

    #[test]
    fn reconstructed_formatting_runs_out_of_steps() {
        // Formatting elements closed by a block end tag stay active and are
        // re-created, nested, before every later text.
        for (k, tail, n) in [
            (1_990, "<div>x</div>", 95_000),
            (1_990, "<p>x", 95_000),
            (10, "<p>x", 390_000),
            (3, "<p>x", 390_000),
        ] {
            let open: String = (0..k).map(|k| format!("<div><i id={k}>x</div>")).collect();
            let h = open + &tail.repeat(n);
            CREATED.with(|c| c.set(0));
            let t = std::time::Instant::now();
            assert!(
                matches!(
                    parse(&h),
                    Err(Refused::TooMuchWork | Refused::TooDeep | Refused::TooManyElements)
                ),
                "{k} {tail}"
            );
            let created = CREATED.with(|c| c.get());
            eprintln!(
                "reconstruction {k} {tail}: {:?}, {created} elements",
                t.elapsed()
            );
            // The budget, plus at most one piece's overshoot.
            assert!(
                created < 2 * tags(&h) + EXTRA_ELEMENTS + 50_000,
                "{created}"
            );
            assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
        }
    }

    #[test]
    fn worst_case_stays_within_seconds() {
        // Just under the depth limit, then end tags that close nothing and
        // insert nothing (a stray `</p>` inserts a `<p>`), up to the tag cap.
        for end in ["</y>", "</td>", "</tr>"] {
            let h = "<span>".repeat(MAX_DEPTH - 10) + &end.repeat(MAX_TAGS - MAX_DEPTH);
            let t = std::time::Instant::now();
            assert!(parse(&h).is_ok());
            eprintln!("worst case {end}: {:?}", t.elapsed());
            assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
        }
    }

    #[test]
    fn rendering_at_the_depth_limit_fits_a_small_stack() {
        for h in [
            "<div>".repeat(1_900) + "x",
            "<table><tr><td>".repeat(450) + "x",
        ] {
            let t = std::time::Instant::now();
            let r = std::thread::Builder::new()
                .stack_size(512 << 10)
                .spawn(move || text(&h))
                .unwrap()
                .join()
                .unwrap();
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

//! Templates (feature `template`): named objects as JSON run through a template and come out as
//! text in a target format, every value escaped for that format.
//!
//! The data is a JSON object whose keys are names and whose values are objects (or any JSON
//! value): `{"member": {...}, "club": {...}}`, used in the template as `{{ member.lastName }}`.
//! The language is MiniJinja (Jinja2: `{{ … }}`, `{% if %}`, `{% for %}`, macros, filters). What
//! a placeholder writes is escaped for the [`Target`], so a value cannot add markup, commands or
//! formatting of its own; the template's own text is not touched. A value the template author
//! marks with `|safe` is written as it is.
//!
//! **Where placeholders are safe.** The escaping is that of running text. There no value can
//! change the structure, in every target. Inside other constructs the template author decides:
//! - HTML: attributes in double or single quotes are safe; URLs belong through `|url`.
//! - Markdown: link targets (use `|url`) and code spans (escapes show there).
//! - Typst: strings, math and raw blocks; a bad value there is a compile error, not code.
//! - LaTeX: arguments of commands that take no text.
//!
//! **Line breaks** of a value become line breaks of the target: a hard break in Markdown and
//! Typst, `\\` in LaTeX. Empty lines of a value go, so a value never starts a new paragraph, and
//! lines lose blanks at both ends, so a value cannot indent itself into a code block. In HTML a
//! line break stays a line break of the source; `|br` makes `<br>` of it. Where a break would end
//! a structure (a heading, a table row), use `|oneline`.
//!
//! **Filters** besides MiniJinja's own:
//! - `oneline` joins the lines of a value with spaces.
//! - `br` writes HTML line breaks (HTML only; other targets as usual).
//! - `url` lets only `http`, `https`, `mailto` and `tel` addresses through and fails otherwise.
//!
//! `escape`/`e` and `tojson` escape for the target like any other value. `{% if %}` on a missing
//! value is an error with [`Missing::Error`]; ask `{% if x is defined %}` or use `|default`.
//!
//! A [`Template`] is checked once and then renders any number of data sets (one per hit of a
//! search, for example); [`Template::check`] finds data sets that lack a value before a long run.
//! Each render has a budget of work ([`Template::with_fuel`]) and an output limit
//! ([`Template::with_max_output`]) that counts everything written. Values built inside the
//! template (`~`, `*` on strings) are not counted; a caller that runs templates of untrusted
//! authors also bounds memory and time.

use std::sync::{Arc, Mutex};

use minijinja::value::Serde;
use minijinja::{AutoEscape, Environment, UndefinedBehavior, Value};

/// What kind of error a template met: a caller rendering many data sets skips the set on
/// [`ErrorKind::Missing`] and stops on the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The template does not parse.
    Syntax,
    /// The data lacks a name or attribute the template uses.
    Missing,
    /// The work budget or the output limit is exhausted.
    Budget,
    /// The data is not an object of names.
    Data,
    /// Anything else MiniJinja reports: a wrong type in an expression, a value `url` refused.
    Other,
}

/// An error of a template, with the line where MiniJinja knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub line: Option<usize>,
    pub message: String,
}

impl Error {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error { kind, line: None, message: message.into() }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(f, "{} (line {l})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Error {}

/// The format the output is in; it decides how values are escaped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(rename_all = "lowercase"))]
pub enum Target {
    /// Plain text: values as they are.
    Text,
    /// HTML (also XML): `& < > " '` as entities.
    Html,
    /// CommonMark: `& < > "` as entities, every other ASCII punctuation character with a
    /// backslash.
    Markdown,
    /// Typst markup: every ASCII punctuation character with a backslash.
    Typst,
    /// LaTeX text mode: the special characters as commands.
    Latex,
}

impl Target {
    /// The target for a name: `txt`/`text`, `html`/`htm`/`xml`, `md`/`markdown`, `typ`/`typst`,
    /// `tex`/`latex`; also a file name with that extension.
    pub fn from_name(name: &str) -> Option<Target> {
        let n = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
        Some(match n.as_str() {
            "txt" | "text" => Target::Text,
            "html" | "htm" | "xml" => Target::Html,
            "md" | "markdown" => Target::Markdown,
            "typ" | "typst" => Target::Typst,
            "tex" | "latex" => Target::Latex,
            _ => return None,
        })
    }

    /// A value escaped for this target.
    pub fn escape(self, s: &str) -> String {
        match self {
            Target::Text => s.to_string(),
            Target::Html => escape_html(s),
            Target::Markdown => escape_markdown(s),
            Target::Typst => escape_typst(s),
            Target::Latex => escape_latex(s),
        }
    }
}

/// HTML and XML: `& < > " '` as entities.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The lines of a value: CRLF and CR read as LF, tabs as spaces, other control characters
/// removed, each line without blanks at either end, empty lines dropped.
fn lines(s: &str) -> Vec<String> {
    s.split(['\n', '\r'])
        .map(|l| {
            l.chars()
                .filter_map(|c| match c {
                    '\t' => Some(' '),
                    c if c.is_control() => None,
                    c => Some(c),
                })
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// Markdown: `& < > "` as entities (so a value cannot open a tag or end an attribute inside raw
/// HTML of the template), every other ASCII punctuation character with a backslash. Lines are
/// joined with a hard line break (`\` at the end of the line).
pub fn escape_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for (i, line) in lines(s).iter().enumerate() {
        if i > 0 {
            out.push_str("\\\n");
        }
        for c in line.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                c if c.is_ascii_punctuation() => {
                    out.push('\\');
                    out.push(c);
                }
                c => out.push(c),
            }
        }
    }
    out
}

/// Typst markup: every ASCII punctuation character gets a backslash (Typst reads `\` plus a
/// character as that character), so a value cannot start a heading, a list, a label, a
/// reference, math, code (`#`) or a comment. Lines are joined with a line break (`\`).
pub fn escape_typst(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for (i, line) in lines(s).iter().enumerate() {
        if i > 0 {
            out.push_str("\\\n");
        }
        for c in line.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// LaTeX text mode: `\ { } $ & # ^ _ ~ %` as commands or escaped; `< > |` as text commands (the
/// OT1 encoding has no such glyphs); `[ ]` in braces so that a value cannot give an optional
/// argument (after `\item` or `\\`); `-` followed by `{}` against the dash ligatures. Lines are
/// joined with `\\{}` (the braces end the command, so a following `[` or `*` is text).
pub fn escape_latex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for (i, line) in lines(s).iter().enumerate() {
        if i > 0 {
            out.push_str("\\\\{}\n");
        }
        for c in line.chars() {
            match c {
                '\\' => out.push_str("\\textbackslash{}"),
                '{' | '}' | '$' | '&' | '#' | '_' | '%' => {
                    out.push('\\');
                    out.push(c);
                }
                '^' => out.push_str("\\textasciicircum{}"),
                '~' => out.push_str("\\textasciitilde{}"),
                '<' => out.push_str("\\textless{}"),
                '>' => out.push_str("\\textgreater{}"),
                '|' => out.push_str("\\textbar{}"),
                '[' => out.push_str("{[}"),
                ']' => out.push_str("{]}"),
                '-' => out.push_str("-{}"),
                c => out.push(c),
            }
        }
    }
    out
}

/// What a name or attribute the data lacks does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Missing {
    /// An error naming it (default): a typo in a template does not go out a thousand times.
    #[default]
    Error,
    /// Nothing is written; `{% if x %}` is false.
    Empty,
}

/// Default budget of one render (MiniJinja fuel, about one unit per instruction); a letter with
/// a few loops needs some thousand.
pub const DEFAULT_FUEL: u64 = 200_000;
/// Default limit of one output.
pub const DEFAULT_MAX_OUTPUT: usize = 16 << 20;

const NAME: &str = "template";
/// The auto-escape mode of every template: a mode of its own, so that MiniJinja marks captured
/// output (macros, `{% set %}` blocks, `{% filter %}`) as safe and does not escape it twice.
const MODE: &str = "i3cm-target";

/// A checked template for one target, rendered as often as needed.
pub struct Template {
    env: Environment<'static>,
    target: Target,
    missing: Missing,
    fuel: u64,
    max_output: usize,
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template")
            .field("target", &self.target)
            .field("missing", &self.missing)
            .field("fuel", &self.fuel)
            .field("max_output", &self.max_output)
            .finish_non_exhaustive()
    }
}

fn convert(e: &minijinja::Error) -> Error {
    use minijinja::ErrorKind as K;
    let kind = match e.kind() {
        K::SyntaxError | K::BadEscape => ErrorKind::Syntax,
        K::UndefinedError => ErrorKind::Missing,
        // an operation on a missing value (`nope + 1`, `range(nope)`) is about the missing value
        K::InvalidOperation if e.to_string().contains("undefined") => ErrorKind::Missing,
        K::OutOfFuel | K::WriteFailure => ErrorKind::Budget,
        _ => ErrorKind::Other,
    };
    let what = match kind {
        ErrorKind::Syntax => "template syntax",
        ErrorKind::Missing => "a value the data lacks",
        ErrorKind::Budget => "the template takes too long",
        _ => "template",
    };
    let detail = e.detail().map(|d| format!(": {d}")).unwrap_or_default();
    Error { kind, line: e.line(), message: format!("{what}{detail}") }
}

/// The lines of a value joined with spaces.
fn oneline(v: String) -> String {
    lines(&v).join(" ")
}

/// An address for a link: `http`, `https`, `mailto` or `tel`, without blanks or control
/// characters (browsers drop them from a scheme, so `java\tscript:` would pass a plain check).
fn url(v: String) -> Result<String, minijinja::Error> {
    let s = v.trim();
    let lower = s.to_ascii_lowercase();
    let scheme = ["http://", "https://", "mailto:", "tel:"].iter().any(|p| lower.starts_with(p));
    if scheme && !s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Ok(s.to_string())
    } else {
        Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, "url: only http, https, mailto and tel addresses"))
    }
}

/// MiniJinja's `join`, refusing a missing item when missing values are errors.
fn join(
    state: &mut minijinja::State,
    value: &Value,
    joiner: Option<minijinja::value::StringInput<'_>>,
    attribute: Option<&str>,
    kwargs: minijinja::value::Kwargs,
) -> Result<Value, minijinja::Error> {
    let strict = state.undefined_behavior() == UndefinedBehavior::Strict;
    if strict && (value.is_undefined() || holds_undefined(value, 0)) {
        return Err(minijinja::Error::from(minijinja::ErrorKind::UndefinedError));
    }
    // a missing attribute of an item, too (`users|join(',', attribute='nick')`)
    let attr = kwargs.peek::<Option<&str>>("attribute")?.or(attribute);
    if strict && let Some(path) = attr && value.as_str().is_none() && !value.is_none() {
        for item in value.try_iter()? {
            let v = path.split('.').try_fold(item, |v, p| match p.parse::<usize>() {
                Ok(i) => v.get_item(&Value::from(i)),
                Err(_) => v.get_attr(p),
            });
            if v.is_ok_and(|v| v.is_undefined()) {
                return Err(minijinja::Error::from(minijinja::ErrorKind::UndefinedError));
            }
        }
    }
    minijinja::filters::join(state, value, joiner, attribute, kwargs)
}

/// Whether a list or map holds a missing value, down to 32 levels and 1 000 items per call. Data
/// from JSON holds none; what a template builds from literals does, and it is small.
fn holds_undefined(v: &Value, depth: usize) -> bool {
    use minijinja::value::ValueKind;
    const MAX_ITEMS: usize = 1_000;
    fn walk(v: &Value, depth: usize, seen: &mut usize) -> bool {
        if depth >= 32 || !matches!(v.kind(), ValueKind::Seq | ValueKind::Map) {
            return false;
        }
        let map = v.kind() == ValueKind::Map;
        let Ok(it) = v.try_iter() else { return false };
        for k in it {
            *seen += 1;
            if *seen > MAX_ITEMS {
                return false;
            }
            let x = if map { v.get_item(&k).unwrap_or_default() } else { k };
            if x.is_undefined() || walk(&x, depth + 1, seen) {
                return true;
            }
        }
        false
    }
    walk(v, depth, &mut 0)
}

/// `tojson` that is not safe: the JSON text is escaped for the target like any other value.
fn tojson(v: &Value) -> Result<String, minijinja::Error> {
    serde_json::to_string(v).map_err(|e| minijinja::Error::new(minijinja::ErrorKind::BadSerialization, e.to_string()))
}

impl Template {
    /// Check a template. A syntax error names the line.
    pub fn new(source: &str, target: Target) -> Result<Self, Error> {
        Self::build(source, target, Missing::Error, DEFAULT_FUEL, DEFAULT_MAX_OUTPUT)
    }

    fn build(source: &str, target: Target, missing: Missing, fuel: u64, max_output: usize) -> Result<Self, Error> {
        let mut env = Environment::new();
        env.set_undefined_behavior(match missing {
            Missing::Error => UndefinedBehavior::Strict,
            Missing::Empty => UndefinedBehavior::Chainable,
        });
        env.set_fuel(Some(fuel));
        env.set_auto_escape_callback(|_| AutoEscape::Custom(MODE.into()));
        let strict = missing == Missing::Error;
        env.set_formatter(move |out, _state, value| {
            // none and undefined (with Missing::Empty) write nothing
            if value.is_none() || value.is_undefined() {
                return Ok(());
            }
            // a list or map holding a missing value (`[nope]`) is no less missing
            if strict && holds_undefined(value, 0) {
                return Err(minijinja::Error::from(minijinja::ErrorKind::UndefinedError));
            }
            let raw = value.to_string();
            let s = if value.is_safe() { raw } else { target.escape(&raw) };
            out.write_str(&s).map_err(|_| minijinja::Error::new(minijinja::ErrorKind::WriteFailure, "write failed"))
        });
        // filters that would write a value unescaped (`escape` falls back to HTML, `tojson`
        // marks its result safe) leave the escaping to the target instead
        // a missing value given to them stays an error (with Missing::Error), as when it is written
        let undefined = move |v: &Value| -> Result<(), minijinja::Error> {
            if strict && (v.is_undefined() || holds_undefined(v, 0)) {
                return Err(minijinja::Error::from(minijinja::ErrorKind::UndefinedError));
            }
            Ok(())
        };
        let escape = move |v: Value| -> Result<Value, minijinja::Error> {
            undefined(&v)?;
            Ok(if v.is_safe() { v } else { Value::from(v.to_string()) })
        };
        env.add_filter("escape", escape);
        env.add_filter("e", escape);
        env.add_filter("tojson", move |v: Value| -> Result<String, minijinja::Error> {
            undefined(&v)?;
            tojson(&v)
        });
        env.add_filter("list", move |state: &minijinja::State, v: Value| -> Result<Value, minijinja::Error> {
            undefined(&v)?;
            minijinja::filters::list(state, v)
        });
        // the built-in join, but a missing item is an error (not an empty piece) with Missing::Error
        env.add_filter("join", join);
        env.add_filter("oneline", oneline);
        env.add_filter("url", url);
        env.add_filter("br", move |v: String| match target {
            Target::Html => Value::from_safe_string(lines(&v).iter().map(|l| escape_html(l)).collect::<Vec<_>>().join("<br>\n")),
            _ => Value::from(v),
        });
        let source = source.replace("\r\n", "\n").replace('\r', "\n");
        env.add_template_owned(NAME, source).map_err(|e| convert(&e))?;
        Ok(Template { env, target, missing, fuel, max_output })
    }

    /// The same template with another treatment of missing values.
    pub fn with_missing(self, missing: Missing) -> Result<Self, Error> {
        if missing == self.missing {
            return Ok(self);
        }
        Self::build(&self.source(), self.target, missing, self.fuel, self.max_output)
    }

    /// The same template with another budget per render.
    pub fn with_fuel(mut self, fuel: u64) -> Self {
        self.env.set_fuel(Some(fuel));
        self.fuel = fuel;
        self
    }

    /// The same template with another output limit per render.
    pub fn with_max_output(mut self, bytes: usize) -> Self {
        self.max_output = bytes;
        self
    }

    fn source(&self) -> String {
        self.env.get_template(NAME).map(|t| t.source().to_string()).unwrap_or_default()
    }

    pub fn target(&self) -> Target {
        self.target
    }

    fn undeclared(&self, nested: bool) -> Vec<String> {
        let t = self.env.get_template(NAME).expect("added in build");
        let mut v: Vec<String> = t
            .undeclared_variables(nested)
            .into_iter()
            .filter(|n| self.env.globals().all(|(g, _)| g != n.split('.').next().unwrap_or(n)))
            .collect();
        v.sort();
        v
    }

    /// The names the template takes from the data (`member` in `{{ member.lastName }}`), sorted;
    /// names it sets itself (`{% set %}`, loop variables) and MiniJinja's globals (`range`) are
    /// not among them.
    pub fn names(&self) -> Vec<String> {
        self.undeclared(false)
    }

    /// The names with the attributes used (`member.lastName`, `club.name`), sorted; a name used
    /// as a whole stays alone. Attributes of loop variables are not listed.
    pub fn paths(&self) -> Vec<String> {
        self.undeclared(true)
    }

    /// The [`paths`](Self::paths) the data lacks, to check data sets before a long run.
    pub fn check(&self, data: &serde_json::Value) -> Vec<String> {
        self.paths()
            .into_iter()
            .filter(|p| {
                let mut cur = data;
                for part in p.split('.') {
                    match cur.get(part) {
                        Some(v) => cur = v,
                        None => return true,
                    }
                }
                false
            })
            .collect()
    }

    /// Render with `data`, a JSON object of name → value.
    pub fn render(&self, data: &serde_json::Value) -> Result<String, Error> {
        if !data.is_object() {
            return Err(Error::new(ErrorKind::Data, "the data must be a JSON object of names"));
        }
        self.render_value(Value::from(Serde(data)))
    }

    /// Render with a context of MiniJinja values (for the letterhead's `content` of `merge`).
    pub(crate) fn render_value(&self, ctx: Value) -> Result<String, Error> {
        let t = self.env.get_template(NAME).map_err(|e| convert(&e))?;
        let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let full = Arc::new(Mutex::new(false));
        let w = Limited { buf: buf.clone(), full: full.clone(), max: self.max_output };
        if let Err(e) = t.render_captured_to(ctx, w) {
            if *full.lock().expect("not poisoned") {
                return Err(Error::new(ErrorKind::Budget, format!("the output is larger than {} bytes", self.max_output)));
            }
            return Err(convert(&e));
        }
        let bytes = std::mem::take(&mut *buf.lock().expect("not poisoned"));
        String::from_utf8(bytes).map_err(|_| Error::new(ErrorKind::Other, "the output is not UTF-8"))
    }
}

/// A writer that refuses to grow beyond `max` bytes: it counts the template's own text as well
/// as the values.
struct Limited {
    buf: Arc<Mutex<Vec<u8>>>,
    full: Arc<Mutex<bool>>,
    max: usize,
}

impl std::io::Write for Limited {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut b = self.buf.lock().map_err(|_| std::io::Error::other("poisoned"))?;
        if b.len() + data.len() > self.max {
            if let Ok(mut f) = self.full.lock() {
                *f = true;
            }
            return Err(std::io::Error::other("output limit"));
        }
        b.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A one-off render: check `source` for `target` and render `data` with it.
pub fn render(source: &str, target: Target, data: &serde_json::Value) -> Result<String, Error> {
    Template::new(source, target)?.render(data)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn data() -> serde_json::Value {
        json!({ "member": { "firstName": "Anna", "lastName": "*Stern* <b>", "address": "Weg 1\r\n\r\n  36037 Fulda", "fee": 12.5, "note": null },
                "club": { "name": "PC_Freunde & Co #1 $5 ~x^ 100% {a} \\ ok | [x] --" } })
    }

    #[test]
    fn values_are_escaped_per_target() {
        let d = data();
        assert_eq!(render("{{ member.lastName }}", Target::Html, &d).unwrap(), "*Stern* &lt;b&gt;");
        assert_eq!(render("{{ member.lastName }}", Target::Markdown, &d).unwrap(), "\\*Stern\\* &lt;b&gt;");
        assert_eq!(render("{{ member.lastName }}", Target::Typst, &d).unwrap(), "\\*Stern\\* \\<b\\>");
        assert_eq!(render("{{ member.lastName }}", Target::Text, &d).unwrap(), "*Stern* <b>");
        assert_eq!(
            render("{{ club.name }}", Target::Latex, &d).unwrap(),
            "PC\\_Freunde \\& Co \\#1 \\$5 \\textasciitilde{}x\\textasciicircum{} 100\\% \\{a\\} \\textbackslash{} ok \\textbar{} {[}x{]} -{}-{}"
        );
    }

    #[test]
    fn markdown_values_cannot_open_tags_or_indent() {
        let d = json!({ "x": "<h1 >WIN\" onclick=\"y" });
        assert_eq!(render("<div title=\"{{ x }}\">", Target::Markdown, &d).unwrap(), "<div title=\"&lt;h1 &gt;WIN&quot; onclick\\=&quot;y\">");
        assert_eq!(render("{{ v }}", Target::Markdown, &json!({ "v": "    code\n\tx" })).unwrap(), "code\\\nx");
    }

    #[test]
    fn line_breaks_in_values() {
        let d = data();
        assert_eq!(render("{{ member.address }}", Target::Latex, &d).unwrap(), "Weg 1\\\\{}\n36037 Fulda");
        assert_eq!(render("{{ member.address }}", Target::Typst, &d).unwrap(), "Weg 1\\\n36037 Fulda");
        assert_eq!(render("{{ member.address }}", Target::Markdown, &d).unwrap(), "Weg 1\\\n36037 Fulda");
        assert_eq!(render("{{ member.address }}", Target::Text, &d).unwrap(), "Weg 1\r\n\r\n  36037 Fulda");
        assert_eq!(render("# {{ member.address|oneline }}", Target::Markdown, &d).unwrap(), "# Weg 1 36037 Fulda");
        assert_eq!(render("<p>{{ member.address|br }}</p>", Target::Html, &d).unwrap(), "<p>Weg 1<br>\n36037 Fulda</p>");
        assert_eq!(render("{{ v|br }}", Target::Html, &json!({ "v": "<a>\nb" })).unwrap(), "&lt;a&gt;<br>\nb");
        assert_eq!(render("{{ v }}", Target::Latex, &json!({ "v": "a\n[100cm] b\u{c}" })).unwrap(), "a\\\\{}\n{[}100cm{]} b");
    }

    #[test]
    fn the_template_text_is_not_escaped_and_safe_is_raw() {
        let d = json!({ "x": "<i>a</i>" });
        assert_eq!(render("<p>{{ x }}</p>", Target::Html, &d).unwrap(), "<p>&lt;i&gt;a&lt;/i&gt;</p>");
        assert_eq!(render("<p>{{ x|safe }}</p>", Target::Html, &d).unwrap(), "<p><i>a</i></p>");
        assert_eq!(render("#set text(lang: \"de\")\n= {{ x }}", Target::Typst, &d).unwrap(), "#set text(lang: \"de\")\n= \\<i\\>a\\<\\/i\\>");
    }

    #[test]
    fn escape_and_tojson_escape_for_the_target() {
        let d = json!({ "x": "#read(\"/etc/passwd\")" });
        assert_eq!(render("{{ x|e }}", Target::Typst, &d).unwrap(), "\\#read\\(\\\"\\/etc\\/passwd\\\"\\)");
        assert_eq!(render("{{ x|tojson }}", Target::Latex, &json!({ "x": "\\input{a}" })).unwrap(), "\"\\textbackslash{}\\textbackslash{}input\\{a\\}\"");
        assert_eq!(render("{{ x|e }}", Target::Html, &json!({ "x": "<b>" })).unwrap(), "&lt;b&gt;");
    }

    #[test]
    fn macros_and_captures_are_escaped_once() {
        let d = json!({ "x": "A&B" });
        assert_eq!(render("{% macro b(v) %}<b>{{ v }}</b>{% endmacro %}{{ b(x) }}", Target::Html, &d).unwrap(), "<b>A&amp;B</b>");
        assert_eq!(render("{% set s %}*{{ x }}*{% endset %}{{ s }}", Target::Markdown, &d).unwrap(), "*A&amp;B*");
    }

    #[test]
    fn url_filter() {
        assert_eq!(render("<a href=\"{{ u|url }}\">", Target::Html, &json!({ "u": "https://e.org/?a=1&b=2" })).unwrap(), "<a href=\"https://e.org/?a=1&amp;b=2\">");
        for bad in ["javascript:alert(1)", "java\tscript:x", "\u{1}javascript:x", "data:text/html,x", "https://a b"] {
            let e = render("{{ u|url }}", Target::Html, &json!({ "u": bad })).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Other, "{bad}: {e}");
        }
    }

    #[test]
    fn numbers_none_loops_and_conditions() {
        let d = json!({ "m": { "fee": 12.5, "note": null, "tags": ["a", "b_c"] } });
        assert_eq!(render("{{ m.fee }}|{{ m.note }}|{% for t in m.tags %}{{ t }};{% endfor %}", Target::Latex, &d).unwrap(), "12.5||a;b\\_c;");
        assert_eq!(render("{% if m.note %}x{% else %}y{% endif %}", Target::Text, &d).unwrap(), "y");
        assert_eq!(render("{% if m.nope is defined %}x{% else %}y{% endif %}|{{ m.nope|default('-') }}", Target::Text, &d).unwrap(), "y|-");
    }

    #[test]
    fn missing_values_through_filters_and_operations_stay_missing() {
        for src in [
            "{{ nope|e }}",
            "{{ nope|escape }}",
            "{{ nope|tojson }}",
            "{{ nope + 1 }}",
            "{{ range(nope) }}",
            "{{ [nope] }}",
            "{{ {'a': nope} }}",
            "{{ [1, nope]|join(',') }}",
            "{{ nope|list }}",
            "{{ [[nope]]|tojson }}",
        ] {
            let e = Template::new(src, Target::Html).unwrap().render(&json!({})).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Missing, "{src}: {e}");
        }
        let t = Template::new("[{{ nope|e }}]", Target::Html).unwrap().with_missing(Missing::Empty).unwrap();
        assert_eq!(t.render(&json!({})).unwrap(), "[]");
        // join as before
        let t = Template::new("{{ xs|join(', ') }}|{{ 'ab'|join('-') }}|{{ users|join('/', attribute='n') }}|{{ xs|join }}", Target::Html).unwrap();
        assert_eq!(t.render(&json!({"xs": ["<a>", "b"], "users": [{"n": "x"}, {"n": "y"}]})).unwrap(), "&lt;a&gt;, b|a-b|x/y|&lt;a&gt;b");
        let t = Template::new("{{ xs|join('<br>'|safe) }}|{{ ['<b>'|safe, none, 'x']|join(',') }}", Target::Html).unwrap();
        assert_eq!(t.render(&json!({"xs": ["<a>", "b"]})).unwrap(), "&lt;a&gt;<br>b|<b>,,x");
        let e = Template::new("{{ users|join(',', attribute='nick') }}", Target::Text).unwrap().render(&json!({"users": [{"nick": "a"}, {}]})).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Missing);
        let e = Template::new("{{ users|join(',', attribute='a.b') }}", Target::Text).unwrap().render(&json!({"users": [{"a": {"b": 1}}, {"a": {}}]})).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Missing);
        let t = Template::new("{{ users|join(',', attribute='a.b') }}", Target::Text).unwrap();
        assert_eq!(t.render(&json!({"users": [{"a": {"b": 1}}, {"a": {"b": 2}}]})).unwrap(), "1,2");
    }

    #[test]
    fn missing_values_are_errors_or_empty() {
        let d = data();
        let e = render("{{ member.nope }}", Target::Text, &d).unwrap_err();
        assert_eq!((e.kind, e.line), (ErrorKind::Missing, Some(1)), "{e}");
        let e = render("a\n{{ nobody.name }}", Target::Text, &d).unwrap_err();
        assert_eq!(e.line, Some(2), "{e}");
        let t = Template::new("[{{ nobody.name }}]{% if member.nope %}x{% endif %}", Target::Text).unwrap().with_missing(Missing::Empty).unwrap();
        assert_eq!(t.render(&d).unwrap(), "[]");
    }

    #[test]
    fn syntax_errors_names_paths_and_check() {
        let e = Template::new("x\n{{ a ", Target::Text).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Syntax, "{e}");
        let t = Template::new("{{ member.lastName }} {% for x in club.items %}{{ x.n }}{% endfor %} {% for i in range(2) %}{% endfor %}{% set y = 1 %}{{ y }}", Target::Text).unwrap();
        assert_eq!(t.names(), vec!["club", "member"]);
        assert_eq!(t.paths(), vec!["club.items", "member.lastName"]);
        assert_eq!(t.check(&json!({ "member": { "lastName": "S" }, "club": {} })), vec!["club.items"]);
        assert!(t.check(&json!({ "member": { "lastName": "S" }, "club": { "items": [] } })).is_empty());
    }

    #[test]
    fn data_must_be_an_object() {
        assert_eq!(render("x", Target::Text, &json!([1])).unwrap_err().kind, ErrorKind::Data);
    }

    #[test]
    fn budget_and_output_limit_count_everything() {
        let t = Template::new("{% for i in range(100000) %}{% for j in range(100000) %}x{% endfor %}{% endfor %}", Target::Text).unwrap().with_fuel(10_000);
        assert_eq!(t.render(&json!({})).unwrap_err().kind, ErrorKind::Budget);
        let t = Template::new("{% for i in range(1000) %}{{ v }}{% endfor %}", Target::Text).unwrap().with_max_output(100);
        assert_eq!(t.render(&json!({ "v": "0123456789" })).unwrap_err().kind, ErrorKind::Budget);
        // the template's own text counts as well
        let t = Template::new("{% for i in range(1000) %}0123456789{% endfor %}", Target::Text).unwrap().with_max_output(100);
        assert_eq!(t.render(&json!({})).unwrap_err().kind, ErrorKind::Budget);
    }

    #[test]
    fn one_template_many_renders() {
        let t = Template::new("Hallo {{ p.name }}!", Target::Html).unwrap();
        let out: Vec<String> = ["A&B", "C"].iter().map(|n| t.render(&json!({ "p": { "name": n } })).unwrap()).collect();
        assert_eq!(out, vec!["Hallo A&amp;B!", "Hallo C!"]);
    }

    #[test]
    fn targets_by_name() {
        assert_eq!(Target::from_name("brief.typ"), Some(Target::Typst));
        assert_eq!(Target::from_name("LaTeX"), Some(Target::Latex));
        assert_eq!(Target::from_name("x.docx"), None);
    }
}

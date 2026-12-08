//! Display names and descriptions per type, rendered from Fluent templates.
//! Message ids: `<ns>-<Type>-name` and `<ns>-<Type>-description`; variables are the
//! attributes of the type part.

use crate::catalog::Model;
use crate::error::{BaseError, Result};
use crate::values::display;
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use unic_langid::LanguageIdentifier;

pub const DEFAULT_LANG: &str = "en";

pub fn parse_check(module: &str, lang: &str, src: &str) -> Result<()> {
    FluentResource::try_new(src.to_string())
        .map(|_| ())
        .map_err(|(_, errs)| {
            BaseError::invalid("i18n.parse", "Fluent file cannot be parsed")
                .with("module", module)
                .with("lang", lang)
                .with("errors", format!("{errs:?}"))
        })?;
    lang.parse::<LanguageIdentifier>().map(|_| ()).map_err(|_| {
        BaseError::invalid("i18n.lang", "unknown language tag")
            .with("module", module)
            .with("lang", lang)
    })
}

pub struct I18n {
    bundles: BTreeMap<String, FluentBundle<FluentResource>>,
    /// Per message id, the variables its value or attributes use, over all languages.
    vars: BTreeMap<String, std::collections::BTreeSet<String>>,
}

/// The variables (`$name`) an expression uses, nested ones included.
fn inline_vars(
    e: &fluent_syntax::ast::InlineExpression<&str>,
    out: &mut std::collections::BTreeSet<String>,
) {
    use fluent_syntax::ast::InlineExpression as I;
    match e {
        I::VariableReference { id } => {
            out.insert(id.name.to_string());
        }
        I::FunctionReference { arguments, .. }
        | I::TermReference {
            arguments: Some(arguments),
            ..
        } => {
            for a in &arguments.positional {
                inline_vars(a, out);
            }
            for a in &arguments.named {
                inline_vars(&a.value, out);
            }
        }
        I::Placeable { expression } => expr_vars(expression, out),
        _ => {}
    }
}

fn expr_vars(
    e: &fluent_syntax::ast::Expression<&str>,
    out: &mut std::collections::BTreeSet<String>,
) {
    match e {
        fluent_syntax::ast::Expression::Inline(i) => inline_vars(i, out),
        fluent_syntax::ast::Expression::Select { selector, variants } => {
            inline_vars(selector, out);
            for v in variants {
                pattern_vars(&v.value, out);
            }
        }
    }
}

fn pattern_vars(
    p: &fluent_syntax::ast::Pattern<&str>,
    out: &mut std::collections::BTreeSet<String>,
) {
    for el in &p.elements {
        if let fluent_syntax::ast::PatternElement::Placeable { expression } = el {
            expr_vars(expression, out);
        }
    }
}

impl I18n {
    pub fn new(model: &Model) -> Result<I18n> {
        let mut bundles: BTreeMap<String, FluentBundle<FluentResource>> = BTreeMap::new();
        let mut vars: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
        for m in &model.catalog.modules {
            for (lang, src) in &m.i18n {
                let id: LanguageIdentifier = lang.parse().map_err(|_| {
                    BaseError::invalid("i18n.lang", "unknown language tag")
                        .with("lang", lang.clone())
                })?;
                let b = bundles.entry(lang.clone()).or_insert_with(|| {
                    let mut b = FluentBundle::new_concurrent(vec![id]);
                    b.set_use_isolating(false);
                    b.set_formatter(Some(masked_placeable));
                    // TIME($dateTime): "HH:MM" (e.g. the fallback name of a mail)
                    let _ = b.add_function("TIME", |pos, _named| match pos.first() {
                        Some(fluent_bundle::FluentValue::String(s)) => {
                            fluent_bundle::FluentValue::String(time_of(s).into())
                        }
                        Some(v) => v.clone(),
                        None => fluent_bundle::FluentValue::None,
                    });
                    b
                });
                let res = FluentResource::try_new(src.clone()).map_err(|_| {
                    BaseError::invalid("i18n.parse", "Fluent file cannot be parsed")
                })?;
                for e in res.entries() {
                    if let fluent_syntax::ast::Entry::Message(msg) = e {
                        let set = vars.entry(msg.id.name.to_string()).or_default();
                        if let Some(v) = &msg.value {
                            pattern_vars(v, set);
                        }
                        for a in &msg.attributes {
                            pattern_vars(&a.value, set);
                        }
                    }
                }
                b.add_resource(res).map_err(|e| {
                    BaseError::invalid("i18n.duplicate", "duplicate Fluent message")
                        .with("errors", format!("{e:?}"))
                })?;
            }
        }
        Ok(I18n { bundles, vars })
    }

    /// The attributes the display name of a type uses (`<ns>-<Type>-name`, every language and
    /// aspect variant counted): a change of one of them can change the name.
    pub fn name_vars(&self) -> std::collections::BTreeSet<String> {
        self.vars
            .iter()
            .filter(|(k, _)| k.ends_with("-name"))
            .flat_map(|(_, v)| v.iter().cloned())
            .collect()
    }

    /// Whether the bundle of a language exists.
    pub fn has_lang(&self, lang: &str) -> bool {
        self.bundles.contains_key(lang)
    }

    /// Pick the best language from an Accept-Language header.
    pub fn pick(&self, accept: Option<&str>) -> String {
        if let Some(h) = accept {
            for part in h.split(',') {
                let tag = part.split(';').next().unwrap_or("").trim().to_lowercase();
                let primary = tag.split('-').next().unwrap_or("");
                if self.bundles.contains_key(&tag) {
                    return tag;
                }
                if self.bundles.contains_key(primary) {
                    return primary.to_string();
                }
            }
        }
        if self.bundles.contains_key(DEFAULT_LANG) {
            DEFAULT_LANG.to_string()
        } else {
            self.bundles.keys().next().cloned().unwrap_or_default()
        }
    }

    fn render(&self, lang: &str, id: &str, attrs: &Map<String, Value>) -> Option<String> {
        self.render_part(lang, id, None, attrs)
    }

    /// Render a message, or one of its attributes (`.fallback`).
    fn render_part(
        &self,
        lang: &str,
        id: &str,
        attribute: Option<&str>,
        attrs: &Map<String, Value>,
    ) -> Option<String> {
        let b = self.bundles.get(lang)?;
        let msg = b.get_message(id)?;
        let pattern = match attribute {
            Some(a) => msg.get_attribute(a)?.value(),
            None => msg.value()?,
        };
        let mut args = FluentArgs::new();
        for (k, v) in attrs {
            args.set(k.clone(), display(v));
        }
        let mut errs = vec![];
        let s = b.format_pattern(pattern, Some(&args), &mut errs);
        Some(s.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// Display name and description of a type part within an aspect; the aspect's texts
    /// (`<aspect>--<type>-name`) override the global ones.
    pub fn names_in(
        &self,
        aspect: Option<&str>,
        lang: &str,
        type_name: &str,
        attrs: &Map<String, Value>,
    ) -> (String, String) {
        let (mut n, mut d) = self.names(lang, type_name, attrs);
        if let Some(a) = aspect {
            let base = format!("{}--{}", a.replace(':', "-"), type_name.replace(':', "-"));
            if let Some(x) = self.render(lang, &format!("{base}-name"), attrs) {
                n = x;
            }
            if let Some(x) = self.render(lang, &format!("{base}-description"), attrs) {
                d = x;
            }
        }
        (n, d)
    }

    /// Name by the fallback rule: the attribute `.fallback` of the name message in force (the
    /// aspect's, else the global one); used when names in a directory collide.
    pub fn fallback_in(
        &self,
        aspect: Option<&str>,
        lang: &str,
        type_name: &str,
        attrs: &Map<String, Value>,
    ) -> Option<String> {
        let t = type_name.replace(':', "-");
        // the fallback belongs to the name rule that is in force
        if let Some(a) = aspect {
            let id = format!("{}--{t}-name", a.replace(':', "-"));
            if self.bundles.get(lang).is_some_and(|b| b.has_message(&id)) {
                return self.render_part(lang, &id, Some("fallback"), attrs);
            }
        }
        self.render_part(lang, &format!("{t}-name"), Some("fallback"), attrs)
    }

    /// Display text of an enum value: message `<ns>-<Type>-<attr>-<value>`.
    pub fn enum_label(
        &self,
        lang: &str,
        type_name: &str,
        attr: &str,
        value: &str,
    ) -> Option<String> {
        self.render(
            lang,
            &format!("{}-{attr}-{value}", type_name.replace(':', "-")),
            &Map::new(),
        )
    }

    /// A plain text of the modules' `.ftl` files (no variables), if the language has it.
    pub fn text(&self, lang: &str, id: &str) -> Option<String> {
        self.render(lang, id, &Map::new())
    }

    /// Label of an attribute, folder, tab, column or function within an aspect.
    pub fn label(&self, aspect: &str, lang: &str, label: &str) -> String {
        let id = format!("{}--label-{}", aspect.replace(':', "-"), label);
        self.render(lang, &id, &Map::new())
            .unwrap_or_else(|| label.to_string())
    }

    /// The display name of a type part in `lang`, else in the default language (the search
    /// index: a module may name its types in one language only); `None` without a name message.
    pub fn name_or_default(
        &self,
        lang: &str,
        type_name: &str,
        attrs: &Map<String, Value>,
    ) -> Option<String> {
        let id = format!("{}-name", type_name.replace(':', "-"));
        self.render(lang, &id, attrs)
            .or_else(|| self.render(DEFAULT_LANG, &id, attrs))
    }

    /// Whether a language has a name message for a type (`<ns>-<Type>-name`).
    pub fn has_name(&self, lang: &str, type_name: &str) -> bool {
        self.bundles
            .get(lang)
            .is_some_and(|b| b.has_message(&format!("{}-name", type_name.replace(':', "-"))))
    }

    /// A message rendered as Markdown: the output of every placeable masked (see
    /// [`mask_markdown`]), so values reach functions (`TIME`) and selectors unchanged and come out
    /// as text; the lines of the message kept (trailing blanks cut).
    fn render_markdown(&self, lang: &str, id: &str, attrs: &Map<String, Value>) -> Option<String> {
        let b = self.bundles.get(lang)?;
        let pattern = b.get_message(id)?.value()?;
        let mut args = FluentArgs::new();
        for (k, v) in attrs {
            args.set(k.clone(), display(v));
        }
        let mut errs = vec![];
        // written element by element: the message's text as it is, each placeable through the
        // formatter (format_pattern would pass the finished text through it once more)
        let mut s = String::new();
        MASK_PLACEABLES.with(|m| m.set(true));
        let _ = b.write_pattern(&mut s, pattern, Some(&args), &mut errs);
        MASK_PLACEABLES.with(|m| m.set(false));
        Some(
            s.lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string(),
        )
    }

    /// The description of a default view (Markdown): `<ns>-<Type>--view-description` of the type
    /// or, without one, of the nearest supertype (`chain`: the type first, then its supertypes); in
    /// an aspect its `<aspect>--<ns>-<Type>--view-description` first. In `lang`, else in the
    /// default language; empty without any.
    pub fn view_description(
        &self,
        aspect: Option<&str>,
        lang: &str,
        chain: &[&str],
        attrs: &Map<String, Value>,
    ) -> String {
        let langs = if lang == DEFAULT_LANG {
            vec![lang]
        } else {
            vec![lang, DEFAULT_LANG]
        };
        for l in langs {
            for t in chain {
                let t = t.replace(':', "-");
                if let Some(a) = aspect {
                    if let Some(x) = self.render_markdown(
                        l,
                        &format!("{}--{t}--view-description", a.replace(':', "-")),
                        attrs,
                    ) {
                        return x;
                    }
                }
                if let Some(x) = self.render_markdown(l, &format!("{t}--view-description"), attrs) {
                    return x;
                }
            }
        }
        String::new()
    }

    /// The label of a field a view provider gave (`key`): `<ns>-<Type>--field-<key>` of the type
    /// or, without one, of the nearest supertype (`chain`: the type first); in an aspect its
    /// `<aspect>--<ns>-<Type>--field-<key>` first. In `lang`, else in the default language; `None`
    /// without any (the caller shows the key).
    pub fn field_label(
        &self,
        aspect: Option<&str>,
        lang: &str,
        chain: &[&str],
        key: &str,
    ) -> Option<String> {
        let langs = if lang == DEFAULT_LANG {
            vec![lang]
        } else {
            vec![lang, DEFAULT_LANG]
        };
        let none = Map::new();
        for l in langs {
            for t in chain {
                let t = t.replace(':', "-");
                if let Some(x) = aspect.and_then(|a| {
                    self.render(
                        l,
                        &format!("{}--{t}--field-{key}", a.replace(':', "-")),
                        &none,
                    )
                }) {
                    return Some(x);
                }
                if let Some(x) = self.render(l, &format!("{t}--field-{key}"), &none) {
                    return Some(x);
                }
            }
        }
        None
    }

    /// (display name, description) of a type part.
    pub fn names(
        &self,
        lang: &str,
        type_name: &str,
        attrs: &Map<String, Value>,
    ) -> (String, String) {
        let base = type_name.replace(':', "-");
        let name = self
            .render(lang, &format!("{base}-name"), attrs)
            .unwrap_or_else(|| type_name.to_string());
        let desc = self
            .render(lang, &format!("{base}-description"), attrs)
            .unwrap_or_default();
        (name, desc)
    }
}

thread_local! {
    /// Set while a message is rendered as Markdown: placeables come out masked.
    static MASK_PLACEABLES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The formatter of the bundles: while a Markdown message is rendered, the text a placeable puts
/// out (a variable, a function's result) is masked; otherwise the bundle's own formatting.
fn masked_placeable<M: fluent_bundle::memoizer::MemoizerKind>(
    v: &fluent_bundle::FluentValue,
    intls: &M,
) -> Option<String> {
    if !MASK_PLACEABLES.with(|m| m.get()) {
        return None;
    }
    let text = match v {
        fluent_bundle::FluentValue::String(s) => s.to_string(),
        fluent_bundle::FluentValue::Number(n) => n.as_string().to_string(),
        fluent_bundle::FluentValue::Custom(c) => intls.stringify_value(&**c).to_string(),
        fluent_bundle::FluentValue::Error | fluent_bundle::FluentValue::None => String::new(),
    };
    Some(mask_markdown(&text))
}

/// A value inserted into a Markdown text (the description of a default view) as plain text: a
/// backslash before every ASCII punctuation character, so no value can emphasise, link, quote,
/// start a list or a heading, or carry HTML; any run of white space (line breaks included)
/// becomes one space, so no value starts a new block. The mark-up comes from the message alone.
pub fn mask_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for c in word.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// A time zone setting: an IANA name with summer time (`Europe/Berlin`), or a fixed offset from
/// UTC in seconds (`+01:00`, no summer time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Zone {
    Named(String),
    Offset(i32),
}

impl Zone {
    /// A setting as written: `+01:00` / `-05:30` (fixed offset) or a canonical IANA name (`UTC`,
    /// `Europe/Berlin`); anything else (`+1`, `Europe/Berlinn`, `posix/Europe/Berlin`) is `None`.
    pub fn parse(s: &str) -> Option<Zone> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let signed = s
            .strip_prefix('+')
            .map(|r| (1, r))
            .or_else(|| s.strip_prefix('-').map(|r| (-1, r)));
        if let Some((sign, r)) = signed {
            let (h, m) = r.split_once(':')?;
            if h.len() != 2 || m.len() != 2 {
                return None;
            }
            let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
            if !(0..=14).contains(&h) || !(0..60).contains(&m) {
                return None;
            }
            return Some(Zone::Offset(sign * (h * 3600 + m * 60)));
        }
        iana_zone(s).map(|z| Zone::Named(z.name().to_string()))
    }

    /// The zone of `I3CM_TIMEZONE`, UTC when unset; an invalid value is an error (the server
    /// refuses to start rather than fall back silently).
    pub fn from_env() -> std::result::Result<Zone, String> {
        match std::env::var("I3CM_TIMEZONE") {
            Err(_) => Ok(Zone::Offset(0)),
            Ok(v) if v.trim().is_empty() => Ok(Zone::Offset(0)),
            Ok(v) => Zone::parse(&v).ok_or_else(|| format!("I3CM_TIMEZONE={v:?} is neither a fixed offset like +01:00 nor an IANA time zone name like Europe/Berlin")),
        }
    }

    /// The name as stored and reported (`+01:00` for an offset).
    pub fn label(&self) -> String {
        match self {
            Zone::Named(n) => n.clone(),
            Zone::Offset(s) => {
                let (sign, a) = if *s < 0 { ('-', -s) } else { ('+', *s) };
                format!("{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
            }
        }
    }
}

/// A canonical IANA time zone name (the tz database's own names and its links such as
/// `US/Eastern`); aliases that only PostgreSQL knows (`posix/…`, `right/…`, abbreviations) are not.
pub fn iana_zone(s: &str) -> Option<chrono_tz::Tz> {
    if s.starts_with("posix/") || s.starts_with("right/") {
        return None;
    }
    s.parse::<chrono_tz::Tz>().ok()
}

/// Clock time `HH:MM` of an ISO date-time in the server's time zone (`I3CM_TIMEZONE`: an IANA
/// name with summer time, or a fixed offset such as `+01:00`; default UTC). Anything else is
/// returned unchanged.
pub fn time_of(s: &str) -> String {
    time_in(s, &Zone::from_env().unwrap_or(Zone::Offset(0)))
}

/// Clock time `HH:MM` of an ISO date-time in zone `z` (summer time included for names).
pub fn time_in(s: &str, z: &Zone) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) else {
        return s.to_string();
    };
    match z.clone() {
        Zone::Named(n) => match iana_zone(&n) {
            Some(tz) => t.with_timezone(&tz).format("%H:%M").to_string(),
            None => t.with_timezone(&chrono::Utc).format("%H:%M").to_string(),
        },
        Zone::Offset(secs) => {
            let off = chrono::FixedOffset::east_opt(secs)
                .unwrap_or_else(|| chrono::FixedOffset::east_opt(0).unwrap());
            t.with_timezone(&off).format("%H:%M").to_string()
        }
    }
}

#[cfg(test)]
mod zone_tests {
    use super::*;

    #[test]
    fn zone_settings_are_checked() {
        assert_eq!(Zone::parse("+01:00"), Some(Zone::Offset(3600)));
        assert_eq!(Zone::parse("-05:30"), Some(Zone::Offset(-19800)));
        assert_eq!(
            Zone::parse("Europe/Berlin"),
            Some(Zone::Named("Europe/Berlin".into()))
        );
        assert_eq!(Zone::parse("UTC"), Some(Zone::Named("UTC".into())));
        for bad in [
            "+1",
            "+1:00",
            "+15:00",
            "Europe/Berlinn",
            "posix/Europe/Berlin",
            "right/UTC",
            "Mars/Olympus",
            "",
        ] {
            assert_eq!(Zone::parse(bad), None, "{bad}");
        }
        assert_eq!(Zone::Offset(-19800).label(), "-05:30");
    }

    #[test]
    fn clock_time_follows_summer_time_for_names() {
        let berlin = Zone::Named("Europe/Berlin".into());
        assert_eq!(time_in("2026-01-15T23:30:00Z", &berlin), "00:30");
        assert_eq!(time_in("2026-07-15T22:30:00Z", &berlin), "00:30");
        assert_eq!(
            time_in("2026-07-15T22:30:00Z", &Zone::Offset(3600)),
            "23:30"
        );
    }
}

#[cfg(test)]
mod markdown_tests {
    use super::mask_markdown;

    #[test]
    fn values_in_markdown_are_masked() {
        assert_eq!(mask_markdown("**bold** [[x]]"), r"\*\*bold\*\* \[\[x\]\]");
        assert_eq!(
            mask_markdown("[x](/_id/1) `code` <script>"),
            r"\[x\]\(\/\_id\/1\) \`code\` \<script\>"
        );
        assert_eq!(
            mask_markdown("  # a\n\n- b\r\n1. c\tö "),
            r"\# a \- b 1\. c ö"
        );
        assert_eq!(mask_markdown("&amp; \\"), r"\&amp\; \\");
        assert_eq!(mask_markdown(""), "");
    }
}

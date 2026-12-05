//! Placeholders of a mail: the template engine of [`crate::template`] with the target of each
//! part (Markdown or HTML body, text subject and text part), plus the slot `{{ content }}` of a
//! letterhead.

use std::collections::BTreeMap;

use minijinja::Value;
use minijinja::value::Serde;

use super::{Data, Error, ErrorKind, template_error};
use crate::template::{Target, Template as Engine};

/// Convert CRLF and lone CR to LF (templates edited on Windows).
pub fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Fill the placeholders of one part from the data (an object of name → value); a missing value
/// is an error. `extra` adds one value of the module's own (the letterhead's `content`).
pub fn fill(template: &str, name: &str, data: &Data, target: Target, extra: Option<(&str, Value)>) -> Result<String, Error> {
    let t = Engine::new(template, target).map_err(|e| template_error(name, &e))?;
    let mut ctx: BTreeMap<String, Value> = match data {
        Data::Object(m) => m.iter().map(|(k, v)| (k.clone(), Value::from(Serde(v)))).collect(),
        Data::Null => BTreeMap::new(),
        _ => return Err(Error::new(ErrorKind::Template, "the data of a mail must be a JSON object of names")),
    };
    if let Some((k, v)) = extra {
        if ctx.contains_key(k) {
            return Err(Error::new(ErrorKind::Template, format!("{name}: the data has a value `{k}`, which is the letterhead's slot; rename it")));
        }
        ctx.insert(k.to_string(), v);
    }
    t.render_value(Value::from(ctx)).map_err(|e| template_error(name, &e))
}

/// Whether a letterhead uses `content` (`{{ content }}`, `{{- content -}}`, `{{ content|safe }}`;
/// not in a comment). A letterhead that does not parse has none.
pub fn has_content_slot(s: &str) -> bool {
    Engine::new(s, Target::Html).is_ok_and(|t| t.names().iter().any(|n| n == "content"))
}

/// The names a template takes from the data (`{{ Name }}`, `{% if Name %}`, `member` of
/// `{{ member.name }}`), for a check against the columns of a list before anything is rendered.
pub fn variables(template: &str) -> Result<Vec<String>, Error> {
    Ok(Engine::new(template, Target::Text).map_err(|e| Error::new(ErrorKind::Template, e.to_string()))?.names())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn markdown_values_cannot_inject() {
        let s = fill("Hi {{ Name }}", "t", &json!({ "Name": "*Bob* <b>" }), Target::Markdown, None).unwrap();
        assert_eq!(s, "Hi \\*Bob\\* &lt;b&gt;");
    }

    #[test]
    fn html_values_are_escaped_and_nested_names_work() {
        let s = fill("<p>{{ m.name }}</p>", "t", &json!({ "m": { "name": "<script>" } }), Target::Html, None).unwrap();
        assert_eq!(s, "<p>&lt;script&gt;</p>");
    }

    #[test]
    fn missing_field_is_an_error_naming_the_part() {
        let e = fill("{{ Nope }}", "subject", &json!({}), Target::Text, None).unwrap_err();
        assert!(e.message.starts_with("subject: "), "{e}");
    }

    #[test]
    fn a_value_named_content_is_refused() {
        let e = fill("{{ content }}", "layout.html", &json!({ "content": "x" }), Target::Html, Some(("content", Value::from("y")))).unwrap_err();
        assert!(e.message.contains("slot"), "{e}");
    }

    #[test]
    fn content_slot_and_variables() {
        assert!(has_content_slot("<div>{{content}}</div>"));
        assert!(has_content_slot("<div>{{- content|safe -}}</div>"));
        assert!(!has_content_slot("<div>{{ contents }}</div>{# {{ content }} #}"));
        assert_eq!(variables("{{ A }} {% if B %}{{ C.d }}{% endif %}").unwrap(), vec!["A", "B", "C"]);
    }
}

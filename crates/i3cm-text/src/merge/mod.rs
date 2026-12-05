//! Mail merge (Serienbrief, feature `merge`): one mail per data set (an object of name → value:
//! the columns of a row of a list, or named objects such as `member` and `club`), built with
//! [`crate::compose`].
//!
//! The subject, the body and the own text part are templates of [`crate::template`] (MiniJinja:
//! `{{ Name }}`, `{{ member.name }}`, `{% if Name %}`); a value is escaped for the body format,
//! so it cannot bring Markdown or HTML of its own. In a Markdown body a line break of a value is
//! a line break of the mail; in an HTML body use `|br`, in a heading `|oneline`. Everything after
//! the placeholders (letterhead, Markdown rules, CSS, images, text part) is [`compose::render`];
//! the message itself is [`compose::build`] with the subject rendered here.

use crate::compose::{self, Assets, Body, Error, ErrorKind, Parts, fill};
use crate::template::Target;

pub use crate::compose::{Data, Format, Images, Letterhead, has_content_slot, normalize_newlines, variables};

type Result<T> = std::result::Result<T, Error>;

/// What is the same for all mails of a mailing: the subject template and the body (with
/// [`Body::placeholders`] on).
#[derive(Clone, Debug)]
pub struct Template {
    pub subject: String,
    pub body: Body,
}

impl Template {
    pub fn new(format: Format, body: &str, subject: &str) -> Self {
        let mut b = Body::new(format, body);
        b.placeholders = true;
        Template { subject: subject.to_string(), body: b }
    }

    /// The names the template takes from the data at the top level, sorted; each data set must
    /// have them. `content` (the slot of the letterhead) is not among them.
    pub fn fields(&self) -> Result<Vec<String>> {
        let mut v = variables(&self.subject).map_err(|e| e.within("subject"))?;
        v.extend(self.body.fields()?);
        v.sort();
        v.dedup();
        Ok(v)
    }
}

/// The mail of one data set: its subject and its parts.
#[derive(Clone, Debug)]
pub struct Rendered {
    pub subject: String,
    pub parts: Parts,
}

/// Render the mail of one data set.
pub fn render(t: &Template, data: &Data, assets: &Assets) -> Result<Rendered> {
    let subject = fill(&t.subject, "subject", data, Target::Text, None)?;
    if subject.chars().any(char::is_control) {
        return Err(Error::new(ErrorKind::Field, "subject: control character"));
    }
    let parts = compose::render(&t.body, data, assets)?;
    Ok(Rendered { subject, parts })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::compose::{Address, Message, build};

    #[test]
    fn one_mail_per_data_set() {
        let mut t = Template::new(Format::Md, "Hallo **{{ m.first }}**,\n\nIhr Beitrag: {{ m.fee }} €\nGrüße", "Beitrag {{ m.year }} für {{ m.first }}");
        t.body.letterhead = Some(Letterhead::new("<html><body><h1>{{ club }}</h1>{{ content }}</body></html>", Some("{{ club }}\n\n{{ content }}")).unwrap());
        assert_eq!(t.fields().unwrap(), vec!["club", "m"]);
        let d = json!({ "m": { "first": "Ann*", "fee": 12.5, "year": 2027 }, "club": "TV <1860>" });
        let r = render(&t, &d, &Assets::default()).unwrap();
        assert_eq!(r.subject, "Beitrag 2027 für Ann*");
        let h = r.parts.html.as_deref().unwrap();
        assert!(h.contains("<h1>TV &lt;1860&gt;</h1>"), "{h}");
        assert!(h.contains("Hallo <strong>Ann*</strong>,"), "{h}");
        assert!(h.contains("Ihr Beitrag: 12.5 €<br>"), "{h}");
        assert_eq!(r.parts.text, "TV <1860>\n\nHallo Ann*,\n\nIhr Beitrag: 12.5 €\nGrüße");
        let mut m = Message::new(Address::new("info@club.example"), r.subject.clone(), 0, "m1@club.example");
        m.to = vec![Address::new("ann@x.example")];
        assert!(!build(&m, &r.parts, &[]).unwrap().is_empty());
    }

    #[test]
    fn errors_name_the_part() {
        let t = Template::new(Format::Txt, "x", "{{ Nope }}");
        assert!(render(&t, &json!({}), &Assets::default()).unwrap_err().message.starts_with("subject: "));
        let t = Template::new(Format::Txt, "x", "{{ S }}");
        assert_eq!(render(&t, &json!({ "S": "a\nBcc: x" }), &Assets::default()).unwrap_err().message, "subject: control character");
        let t = Template::new(Format::Md, "{{ content }}", "s");
        let mut t2 = t.clone();
        t2.body.letterhead = Some(Letterhead::new("{{ content }}", None).unwrap());
        assert!(render(&t2, &json!({ "content": "x" }), &Assets::default()).unwrap_err().message.contains("slot"));
    }
}

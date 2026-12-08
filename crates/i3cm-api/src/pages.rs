//! The pages of the user interface: those a tenant caller may see (`GET /v1/ui/pages`) and the
//! operator pages of the loaded modules (`GET /v1/operator/ui/pages`).
//!
//! A module declares its pages in `module.ts` (`pages`, see the catalog's `PageDef`); the frame
//! adds its own. The server decides who sees a page, the frame only places it.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use i3cm_core::Model;
use i3cm_core::catalog::{ANY, Art, Module};
use i3cm_core::i18n::{DEFAULT_LANG, I18n};
use i3cm_core::pages::{PAGE_LEVELS, PageDef, PageRequires};
use i3cm_store::Ctx;
use i3cm_store::pages::PageFacts;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Who sees a page of the frame.
#[derive(Clone, Copy)]
enum FrameWho {
    /// Every signed-in account but drones.
    Everyone,
    /// Tenant administrators (`grant` at the root, as `GET /v1/workers` asks).
    TenantAdmin,
    /// People holding `base:agentInviter`.
    AgentInviter,
}

/// The frame's own pages about the whole tenant: name, level, who sees it, English title.
const FRAME_PAGES: [(&str, &str, FrameWho, &str); 4] = [
    ("devices", "self", FrameWho::Everyone, "Devices"),
    (
        "invite-agent",
        "self",
        FrameWho::AgentInviter,
        "Invite an agent",
    ),
    ("modules", "tenantadmin", FrameWho::TenantAdmin, "Modules"),
    ("drones", "tenantadmin", FrameWho::TenantAdmin, "Drones"),
];

/// The single tool page of a module that declares no pages: its template without `data-name`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LegacyPage {
    pub title: Option<String>,
    pub title_key: Option<String>,
}

/// The template of the single tool page in a module's template file (`<template data-page="<ns>">`
/// without `data-name`), if there is one.
pub fn legacy_page(ns: &str, html: &str) -> Option<LegacyPage> {
    let mut rest = html;
    while let Some(i) = rest.find("<template") {
        let after = &rest[i + "<template".len()..];
        let end = after.find('>').unwrap_or(after.len());
        let attrs = attributes(&after[..end]);
        rest = &after[end..];
        if attrs.get("data-page").map(String::as_str) == Some(ns)
            && !attrs.contains_key("data-name")
        {
            return Some(LegacyPage {
                title: attrs.get("data-title").cloned(),
                title_key: attrs.get("data-title-key").cloned(),
            });
        }
    }
    None
}

/// The attributes of a start tag's inside (`name="value"`, `name='value'`, `name=value`, `name`).
fn attributes(s: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' {
            i += 1;
        }
        if start == i {
            break;
        }
        let name = s[start..i].to_ascii_lowercase();
        let mut value = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let from = i + 1;
                i = from;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = s[from..i.min(b.len())].to_string();
                i += 1;
            } else {
                let from = i;
                while i < b.len() && !b[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = s[from..i].to_string();
            }
        }
        out.entry(name).or_insert(value);
    }
    out
}

/// A text of the modules' `.ftl` files in `lang`, else in English.
fn text(i18n: &I18n, lang: &str, key: &str) -> Option<String> {
    i18n.text(lang, key)
        .or_else(|| i18n.text(DEFAULT_LANG, key))
        .filter(|t| !t.trim().is_empty())
}

/// The title of a module: its text `<module>-module-title`, else its name.
pub fn module_title(i18n: &I18n, lang: &str, module: &str) -> String {
    text(i18n, lang, &format!("{module}-module-title")).unwrap_or_else(|| module.to_string())
}

/// The title of a declared page: the text of its `titleKey`, else its `title`.
fn page_title(i18n: &I18n, lang: &str, p: &PageDef) -> String {
    p.title_key
        .as_deref()
        .and_then(|k| text(i18n, lang, k))
        .unwrap_or_else(|| p.title.clone())
}

fn tenant_admin(ctx: &Ctx) -> bool {
    ctx.subject.may(Art::Grant, ANY, &[vec![ctx.root]])
}

/// The caller sees the module: it is active, and the caller holds one of its profiles, reads the
/// entry type of one of its aspects somewhere, or reads one of its rooms. A guardian sees every
/// active module.
fn sees_module(model: &Model, ctx: &Ctx, facts: &PageFacts, m: &Module) -> bool {
    if ctx.inactive.contains(&m.name) {
        return false;
    }
    if ctx.subject.guardian
        || m.profiles
            .iter()
            .any(|p| ctx.subject.profiles.contains(&p.name))
    {
        return true;
    }
    let reads_aspect = model
        .aspects()
        .filter(|a| Model::module_of(&a.name) == m.name)
        .any(|a| {
            !ctx.subject
                .room_sets(Art::Read, &a.entry.type_name)
                .is_empty()
        });
    reads_aspect
        || m.rooms
            .iter()
            .filter_map(|r| facts.rooms.get(r))
            .any(|path| {
                ctx.subject.assigned_rooms.contains(&path[0])
                    || ctx
                        .subject
                        .may(Art::Read, "base:Room", std::slice::from_ref(path))
            })
}

/// Every condition of `requires` holds for the caller.
fn holds(ctx: &Ctx, facts: &PageFacts, r: &PageRequires) -> bool {
    (r.profiles.is_empty() || r.profiles.iter().any(|p| ctx.subject.profiles.contains(p)))
        && r.may.as_ref().is_none_or(|may| {
            facts.rooms.get(&may.room).is_some_and(|path| {
                ctx.subject
                    .may(may.art, &may.type_name, std::slice::from_ref(path))
            })
        })
        && (!r.tenant_admin || tenant_admin(ctx))
}

fn level_rank(level: &str) -> usize {
    PAGE_LEVELS
        .iter()
        .position(|l| *l == level)
        .unwrap_or(PAGE_LEVELS.len())
}

/// The pages the caller may see, sorted by level, the frame's pages first within a level, then by
/// module, a module's pages in the order it declares them. Never operator pages. `legacy` holds
/// the single tool page of modules that declare no pages (from their template file).
pub fn visible(
    model: &Model,
    i18n: &I18n,
    lang: &str,
    ctx: &Ctx,
    facts: &PageFacts,
    legacy: &BTreeMap<String, LegacyPage>,
) -> Vec<Value> {
    let admin = tenant_admin(ctx);
    let mut out: Vec<(usize, bool, String, usize, Value)> = vec![];
    for (i, (name, level, who, en)) in FRAME_PAGES.into_iter().enumerate() {
        let ok = match who {
            FrameWho::Everyone => !ctx.subject.drone && ctx.delegated.is_none(),
            FrameWho::TenantAdmin => admin,
            FrameWho::AgentInviter => {
                ctx.delegated.is_none()
                    && ctx
                        .subject
                        .profiles
                        .contains(i3cm_store::agents::AGENT_INVITER)
            }
        };
        if ok {
            let title =
                text(i18n, lang, &format!("base-page-{name}")).unwrap_or_else(|| en.to_string());
            out.push((
                level_rank(level),
                false,
                String::new(),
                i,
                json!({"frame": true, "name": name, "level": level, "title": title}),
            ));
        }
    }
    for m in &model.catalog.modules {
        if ctx.inactive.contains(&m.name) {
            continue;
        }
        let entry = |i: usize, name: &str, level: &str, title: String, key: Option<&str>| {
            let mut v = json!({"module": m.name, "moduleTitle": module_title(i18n, lang, &m.name), "name": name, "level": level, "title": title});
            if let Some(k) = key {
                v["titleKey"] = json!(k);
            }
            (level_rank(level), true, m.name.clone(), i, v)
        };
        if m.pages.is_empty() {
            // the tool page of a module without declared pages: as before, for every signed-in
            // account (drones included) while the module is active and brings aspects or browser
            // code
            if let Some(l) = legacy.get(&m.name)
                && (!m.aspects.is_empty() || m.ui.is_some())
            {
                let title = l
                    .title_key
                    .as_deref()
                    .and_then(|k| text(i18n, lang, k))
                    .or_else(|| l.title.clone().filter(|t| !t.trim().is_empty()))
                    .unwrap_or_else(|| m.name.clone());
                out.push(entry(0, "main", "work", title, l.title_key.as_deref()));
            }
            continue;
        }
        let sees = sees_module(model, ctx, facts, m);
        for (i, p) in m.pages.iter().enumerate() {
            let ok = match (p.level.as_str(), &p.requires) {
                ("operator", _) => false,
                // tenant administration is for tenant administrators, whatever else the page asks
                ("tenantadmin", _) if !admin => false,
                // a catalog never carries an empty requires (refused when it loads)
                (_, Some(r)) => !r.is_empty() && holds(ctx, facts, r),
                // every tenant administrator, also one who does not use the module itself
                ("tenantadmin", None) => true,
                (_, None) => sees,
            };
            if ok {
                out.push(entry(
                    i,
                    &p.name,
                    &p.level,
                    page_title(i18n, lang, p),
                    p.title_key.as_deref(),
                ));
            }
        }
    }
    out.sort_by(|a, b| (a.0, a.1, &a.2, a.3).cmp(&(b.0, b.1, &b.2, b.3)));
    out.into_iter().map(|x| x.4).collect()
}

/// The operator pages of all loaded modules (a module left out at the start has none): `module`, `moduleTitle`, `name`, `title` (and
/// `titleKey`), sorted by module, a module's pages in the order it declares them. Declared and
/// listed only: no module code runs.
pub fn operator_pages(model: &Model, i18n: &I18n, lang: &str) -> Vec<Value> {
    let mut out: Vec<(String, usize, Value)> = vec![];
    for m in &model.catalog.modules {
        for (i, p) in m
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.level == "operator")
        {
            let mut v = json!({"module": m.name, "moduleTitle": module_title(i18n, lang, &m.name), "name": p.name, "title": page_title(i18n, lang, p)});
            if let Some(k) = &p.title_key {
                v["titleKey"] = json!(k);
            }
            out.push((m.name.clone(), i, v));
        }
    }
    out.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    out.into_iter().map(|x| x.2).collect()
}

/// A strong entity tag over the bytes of an answer.
pub fn etag(body: &[u8]) -> String {
    let hex = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(body));
    format!("\"{}\"", &hex[..32])
}

/// `If-None-Match` names this tag (or `*`); weak tags compare by their value.
pub fn none_match(h: &HeaderMap, tag: &str) -> bool {
    h.get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag)
}

/// The list as JSON with its tag, or `304 Not Modified` when the caller has it already. The list
/// depends on the caller, so it is cached privately and checked again on every use.
pub fn answer(h: &HeaderMap, list: &[Value]) -> Response {
    let body = serde_json::to_vec(list).unwrap_or_else(|_| b"[]".to_vec());
    let tag = etag(&body);
    let cache = (
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    let tag_header = (
        header::ETAG,
        HeaderValue::from_str(&tag).unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
    );
    if none_match(h, &tag) {
        return (StatusCode::NOT_MODIFIED, [tag_header, cache]).into_response();
    }
    (
        StatusCode::OK,
        [
            tag_header,
            cache,
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_legacy_template_is_the_one_without_a_name() {
        let html = r#"<template data-aspect="x" data-type="t:A">a</template>
<template data-page="other">b</template>
<template data-page="t" data-name="setup" data-title="Setup">c</template>
<template data-title='Gantt' data-title-key=t-page-gantt data-page="t">d</template>"#;
        assert_eq!(
            legacy_page("t", html),
            Some(LegacyPage {
                title: Some("Gantt".into()),
                title_key: Some("t-page-gantt".into())
            })
        );
        assert_eq!(
            legacy_page("t", r#"<template data-page="t">x</template>"#),
            Some(LegacyPage::default())
        );
        assert_eq!(
            legacy_page(
                "t",
                r#"<template data-page="t" data-name="main">x</template>"#
            ),
            None,
            "a named page is declared, not legacy"
        );
        assert_eq!(legacy_page("t", ""), None);
    }

    #[test]
    fn tags_and_if_none_match() {
        let a = etag(b"[1]");
        assert_eq!(a, etag(b"[1]"));
        assert_ne!(a, etag(b"[2]"));
        assert!(a.starts_with('"') && a.ends_with('"') && !a.starts_with("W/"));
        let with = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(v).unwrap());
            h
        };
        assert!(none_match(&with(&a), &a));
        assert!(none_match(&with(&format!("\"x\", W/{a}")), &a));
        assert!(none_match(&with("*"), &a));
        assert!(!none_match(&with("\"x\""), &a));
        assert!(!none_match(&HeaderMap::new(), &a));
        let r = answer(&with(&etag(b"[]")), &[]);
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        let r = answer(&HeaderMap::new(), &[json!({"name": "x"})]);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "private, no-cache");
        assert_eq!(
            r.headers()[header::ETAG].to_str().unwrap(),
            etag(br#"[{"name":"x"}]"#)
        );
    }
}

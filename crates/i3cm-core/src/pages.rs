//! The browser pages a module declares (`pages` in `module.ts`): their form in the catalog and the
//! check the catalog passes when it loads. Who sees which page is decided per request by the API.

use crate::catalog::{ANY, Art, Catalog, Module};
use crate::error::{BaseError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The levels of a page, in the order the user interface places them.
pub const PAGE_LEVELS: [&str; 6] = [
    "work",
    "self",
    "useradmin",
    "moduleadmin",
    "tenantadmin",
    "operator",
];

/// Page names the user interface keeps for its own pages.
pub const PAGE_RESERVED: [&str; 7] = [
    "admin",
    "devices",
    "modules",
    "drones",
    "profiles",
    "module",
    "invite-agent",
];

/// A browser page of a module: its body is a `<template data-page="<module>" data-name="<name>">`
/// in the module's template file (operator pages are declared and listed only).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageDef {
    /// `[a-z][a-z0-9-]*`, unique in the module.
    pub name: String,
    /// One of [`PAGE_LEVELS`].
    pub level: String,
    /// The title, used where the module's texts have none for `titleKey`.
    #[serde(default)]
    pub title: String,
    /// A text of the module's `.ftl` files that gives the title in the caller's language.
    #[serde(rename = "titleKey", default, skip_serializing_if = "Option::is_none")]
    pub title_key: Option<String>,
    /// Who sees the page; without it, everyone who sees the module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<PageRequires>,
}

/// Who sees a page: every condition given must hold, and at least one is given. An unknown field
/// refuses the catalog: a misspelt condition must not silently drop out.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PageRequires {
    /// The caller holds any of these profiles (qualified), directly or through includes, at any room.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    /// The caller has this right.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may: Option<PageMay>,
    /// Tenant administrators only (`grant` at the root).
    #[serde(
        rename = "tenantAdmin",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub tenant_admin: bool,
}

impl PageRequires {
    /// No condition at all (`{}`, `{ profiles: [] }`, `{ tenantAdmin: false }`).
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty() && self.may.is_none() && !self.tenant_admin
    }
}

/// A right a page requires: `art` (one art, not `*`) on `type` at `room` (`root` or a room of the
/// page's module).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PageMay {
    pub art: Art,
    #[serde(rename = "type")]
    pub type_name: String,
    pub room: String,
}

/// The pages of every module (see [`check_module_pages`]), against the profiles and types of the
/// catalog.
pub fn check_pages(c: &Catalog) -> Result<()> {
    let profiles: HashSet<&str> = c
        .modules
        .iter()
        .flat_map(|m| m.profiles.iter().map(|p| p.name.as_str()))
        .collect();
    let types: HashSet<&str> = c.types.iter().map(|t| t.name.as_str()).collect();
    for m in &c.modules {
        check_module_pages(m, &|p| profiles.contains(p), &|t| types.contains(t))?;
    }
    Ok(())
}

/// The pages of one module: well-formed, unique names that are not reserved, a known level, a
/// title, `requires` with at least one condition, naming known profiles and types of the module
/// itself, of `base` or of a module it requires (so a page never outlives a module that is left
/// out), a single art and only `root` or a room of the module, and no `requires` on operator pages.
pub fn check_module_pages(
    m: &Module,
    profile_known: &dyn Fn(&str) -> bool,
    type_known: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let reachable = |name: &str| {
        let owner = name.split(':').next().unwrap_or("");
        owner == m.name || owner == "base" || m.requires.iter().any(|r| r == owner)
    };
    let mut seen = HashSet::new();
    for p in &m.pages {
        let fail = |id: &str, d: &str| {
            BaseError::invalid(id, d)
                .with("module", m.name.clone())
                .with("page", p.name.clone())
        };
        let well_formed = p.name.starts_with(|ch: char| ch.is_ascii_lowercase())
            && p.name
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-');
        if !well_formed || PAGE_RESERVED.contains(&p.name.as_str()) || !seen.insert(p.name.as_str())
        {
            return Err(fail(
                "page.name",
                "a page name is [a-z][a-z0-9-]*, unique in its module and not reserved for the frame's own pages",
            ));
        }
        if !PAGE_LEVELS.contains(&p.level.as_str()) {
            return Err(
                fail("page.unknown_level", "unknown page level").with("level", p.level.clone())
            );
        }
        if p.title.trim().is_empty() {
            return Err(fail("page.title_missing", "a page needs a title"));
        }
        let Some(r) = &p.requires else { continue };
        if p.level == "operator" {
            return Err(fail(
                "page.operator_requires",
                "an operator page takes no requires: only the operator sees it",
            ));
        }
        // an empty requires would show the page to every signed-in account, more than none
        if r.is_empty() {
            return Err(fail(
                "page.requires_empty",
                "requires names no condition: no profile, no right and no tenantAdmin",
            ));
        }
        for x in &r.profiles {
            if !profile_known(x) {
                return Err(
                    fail("page.requires_unknown", "requires names an unknown profile")
                        .with("profile", x.clone()),
                );
            }
            if !reachable(x) {
                return Err(fail(
                    "page.not_required",
                    "requires names a profile of a module this module does not require",
                )
                .with("profile", x.clone()));
            }
        }
        if let Some(may) = &r.may {
            // rights are loaded art by art: `*` would never hold
            if may.art == Art::All {
                return Err(fail("page.bad_art", "requires.may names one art, not *"));
            }
            if may.type_name != ANY {
                if !type_known(&may.type_name) {
                    return Err(
                        fail("page.requires_unknown", "requires names an unknown type")
                            .with("type", may.type_name.clone()),
                    );
                }
                if !reachable(&may.type_name) {
                    return Err(fail(
                        "page.not_required",
                        "requires names a type of a module this module does not require",
                    )
                    .with("type", may.type_name.clone()));
                }
            }
            if may.room != "root" && !m.rooms.contains(&may.room) {
                return Err(fail(
                    "page.foreign_room",
                    "requires names a room that is neither root nor a room of the module",
                )
                .with("room", may.room.clone()));
            }
        }
    }
    Ok(())
}

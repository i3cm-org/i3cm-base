//! Pages of a module in the catalog: what the checker accepts and refuses.

use i3cm_core::Model;
use serde_json::{Value, json};

fn catalog(pages: Value) -> Value {
    catalog_requiring(pages, &[])
}

/// The catalog with the module `m` requiring `requires`; `o` brings a profile and a type.
fn catalog_requiring(pages: Value, requires: &[&str]) -> Value {
    json!({
      "format": 1,
      "modules": [
        {"name": "m", "requires": requires, "rooms": ["mroom"], "i18n": {},
         "profiles": [{"name": "m:reader", "rights": [{"sign": "+", "art": ["read"], "types": ["m:A"], "room": "root"}]}],
         "pages": pages},
        {"name": "o", "requires": [], "rooms": ["oroom"], "i18n": {},
         "profiles": [{"name": "o:clerk", "rights": [{"sign": "+", "art": ["read"], "types": ["o:B"], "room": "root"}]}]}
      ],
      "types": [
        {"name": "m:A", "ns": "m", "local": "A", "abstract": false, "extends": null, "attributes": [],
         "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []},
        {"name": "o:B", "ns": "o", "local": "B", "abstract": false, "extends": null, "attributes": [],
         "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}
      ],
      "references": [],
      "textTypes": []
    })
}

fn check(pages: Value) -> Result<Model, String> {
    Model::from_json(&catalog(pages).to_string()).map_err(|e| e.error_id)
}

#[test]
fn well_formed_pages_load_and_keep_their_fields() {
    let m = check(json!([
        {"name": "main", "level": "work", "title": "Work"},
        {"name": "prefs", "level": "self", "title": "Preferences", "titleKey": "m-page-prefs"},
        {"name": "people", "level": "useradmin", "title": "People", "requires": {"profiles": ["m:reader"]}},
        {"name": "setup-2", "level": "moduleadmin", "title": "Setup", "requires": {"may": {"art": "write", "type": "m:A", "room": "mroom"}}},
        {"name": "tenant", "level": "tenantadmin", "title": "Tenant", "requires": {"tenantAdmin": true, "may": {"art": "read", "type": "*", "room": "root"}}},
        {"name": "health", "level": "operator", "title": "Health"}
    ]))
    .unwrap();
    let pages = &m.catalog.modules[0].pages;
    assert_eq!(pages.len(), 6);
    assert_eq!(pages[1].title_key.as_deref(), Some("m-page-prefs"));
    assert_eq!(
        pages[2].requires.as_ref().unwrap().profiles,
        vec!["m:reader".to_string()]
    );
    assert!(pages[4].requires.as_ref().unwrap().tenant_admin);
    // written back as read: optional fields stay absent
    let back = serde_json::to_value(&pages[0]).unwrap();
    assert_eq!(
        back,
        json!({"name": "main", "level": "work", "title": "Work"})
    );
    assert_eq!(
        serde_json::to_value(&pages[3]).unwrap()["requires"],
        json!({"may": {"art": "write", "type": "m:A", "room": "mroom"}})
    );
    // a module without pages keeps loading, and serializes without the key
    assert!(m.catalog.modules[1].pages.is_empty());
    assert!(
        serde_json::to_value(&m.catalog.modules[1])
            .unwrap()
            .get("pages")
            .is_none()
    );
}

#[test]
fn malformed_pages_are_refused() {
    let page = |extra: Value| {
        let mut p = json!({"name": "p", "level": "work", "title": "P"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        json!([p])
    };
    for name in [
        "Main",
        "1st",
        "-x",
        "a_b",
        "",
        "devices",
        "invite-agent",
        "admin",
    ] {
        assert_eq!(
            check(page(json!({"name": name}))).unwrap_err(),
            "page.name",
            "{name}"
        );
    }
    assert_eq!(check(json!([{"name": "p", "level": "work", "title": "A"}, {"name": "p", "level": "self", "title": "B"}])).unwrap_err(), "page.name", "duplicate");
    assert_eq!(
        check(page(json!({"level": "admin"}))).unwrap_err(),
        "page.unknown_level"
    );
    assert_eq!(
        check(page(json!({"title": " "}))).unwrap_err(),
        "page.title_missing"
    );
    assert_eq!(
        check(json!([{"name": "p", "level": "work"}])).unwrap_err(),
        "page.title_missing",
        "no title at all"
    );
    // a requires without any condition would show the page to every account: refused
    for empty in [
        json!({}),
        json!({"profiles": []}),
        json!({"tenantAdmin": false}),
        json!({"profiles": [], "tenantAdmin": false}),
    ] {
        assert_eq!(
            check(page(json!({"requires": empty}))).unwrap_err(),
            "page.requires_empty",
            "{empty}"
        );
    }
    assert_eq!(
        check(page(
            json!({"level": "operator", "requires": {"tenantAdmin": true}})
        ))
        .unwrap_err(),
        "page.operator_requires"
    );
    assert_eq!(
        check(page(json!({"requires": {"profiles": ["m:nobody"]}}))).unwrap_err(),
        "page.requires_unknown"
    );
    assert_eq!(
        check(page(
            json!({"requires": {"may": {"art": "read", "type": "m:Nothing", "room": "root"}}})
        ))
        .unwrap_err(),
        "page.requires_unknown"
    );
    assert_eq!(
        check(page(
            json!({"requires": {"may": {"art": "read", "type": "m:A", "room": "oroom"}}})
        ))
        .unwrap_err(),
        "page.foreign_room"
    );
    assert_eq!(
        check(page(
            json!({"requires": {"may": {"art": "read", "type": "m:A", "room": "nowhere"}}})
        ))
        .unwrap_err(),
        "page.foreign_room"
    );
    // an unknown art does not parse at all; `*` parses but would never hold
    assert_eq!(
        check(page(
            json!({"requires": {"may": {"art": "look", "type": "m:A", "room": "root"}}})
        ))
        .unwrap_err(),
        "catalog.parse"
    );
    assert_eq!(
        check(page(
            json!({"requires": {"may": {"art": "*", "type": "m:A", "room": "root"}}})
        ))
        .unwrap_err(),
        "page.bad_art"
    );
    // a misspelt condition refuses the catalog instead of dropping out
    assert_eq!(
        check(page(
            json!({"requires": {"profiles": ["m:reader"], "tenantadmin": true}})
        ))
        .unwrap_err(),
        "catalog.parse"
    );
    assert_eq!(check(page(json!({"requires": {"may": {"art": "read", "type": "m:A", "room": "root", "rooms": ["mroom"]}}}))).unwrap_err(), "catalog.parse");
}

/// A page names profiles and types of its own module, of base or of a module its module
/// requires: left out with that module, never alone.
#[test]
fn pages_name_only_what_their_module_requires() {
    let foreign_profile = json!([{"name": "p", "level": "work", "title": "P", "requires": {"profiles": ["o:clerk"]}}]);
    let foreign_type = json!([{"name": "p", "level": "work", "title": "P", "requires": {"may": {"art": "read", "type": "o:B", "room": "root"}}}]);
    let base_type = json!([{"name": "p", "level": "work", "title": "P", "requires": {"may": {"art": "read", "type": "base:Room", "room": "root"}}}]);
    let load = |pages: &Value, requires: &[&str]| {
        Model::from_json(&catalog_requiring(pages.clone(), requires).to_string())
            .map(|_| ())
            .map_err(|e| e.error_id)
    };
    assert_eq!(
        load(&foreign_profile, &[]).unwrap_err(),
        "page.not_required"
    );
    assert_eq!(load(&foreign_type, &[]).unwrap_err(), "page.not_required");
    assert_eq!(load(&foreign_profile, &["o"]), Ok(()));
    assert_eq!(load(&foreign_type, &["o"]), Ok(()));
    // base is no module of this catalog: an unknown type, not a foreign one
    assert_eq!(load(&base_type, &[]).unwrap_err(), "page.requires_unknown");
}

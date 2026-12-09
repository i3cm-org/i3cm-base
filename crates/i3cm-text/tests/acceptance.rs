//! The acceptance set of `i3cm-text`: the tests of the i3cm drones for `mdplain` and HTML to
//! Markdown, taken over from their former library (`i3cm-mdplain`, its cases unchanged), their
//! worker and their worker host (that case called through the library instead of the worker
//! component, which is what the wasm build checks here). They must pass natively
//! (`cargo test -p i3cm-text`) and as a `wasm32-wasip2` component on the kernel's wasm engine
//! (`make test-text-wasm`).

use i3cm_text::{Grade, Thresholds, count_tables, to_mdplain, verdict};

// The library's cases, unchanged.

#[test]
fn cuts_images_and_comments() {
    let md =
        "# Title\n\n![figure](img/a.png)\n\n<!-- image -->\n\nSee [the docs](https://x.y/z) now.\n\n\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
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

// The worker host's case: the depth limit for raw HTML (2 000 levels) fits the stack of a
// component, whose frames differ from native ones.

#[test]
fn raw_html_up_to_the_depth_limit_is_read_inside_a_component() {
    for (md, want) in [
        (format!("Vorher\n\n{}tief\n\nNachher\n", "<div>".repeat(1_900)), true),
        (format!("Vorher\n\n{}tief\n\nNachher\n", "<table><tr><td>".repeat(450)), true),
        (format!("Vorher\n\n{}tief\n\nNachher\n", "<div></x>".repeat(5_000)), false),
    ] {
        let p = to_mdplain(&md);
        assert_eq!(p.contains("tief"), want, "{p}");
        assert!(p.contains("Nachher"));
    }
}

// The worker's case: tables without header cells (LibreOffice, many mails).

#[cfg(feature = "html")]
#[test]
fn headerless_tables_become_markdown_tables() {
    let html =
        "<P>Liste</P><TABLE><TR><TD>Name</TD><TD WIDTH=40>Betrag</TD></TR><TR><TD>Müller</TD><TD>12,50 €</TD></TR></TABLE><p>Ende</p>";
    let md = i3cm_text::html_to_md(html).unwrap();
    assert!(md.contains("| Name"), "{md}");
    assert!(md.contains("| Müller"), "{md}");
    assert!(md.lines().any(|l| l.starts_with("| -")), "{md}");
    assert_eq!(count_tables(&md), 1);
    // tables with headers and nested tables stay as they are
    let th = "<table><tr><th>A</th></tr><tr><td>1</td></tr></table>";
    assert_eq!(i3cm_text::promote_headers(th), th);
    let nested = "<table><tr><td><table><tr><td>x</td></tr></table></td></tr></table>";
    assert_eq!(i3cm_text::promote_headers(nested), nested);
}

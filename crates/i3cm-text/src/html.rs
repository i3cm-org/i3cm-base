//! HTML to Markdown with `htmd`.

/// Deeper nesting is read as plain text: htmd walks the tree recursively
/// and overflows a 512 KiB stack at about 250 levels.
const HTMD_MAX_DEPTH: usize = 128;

/// HTML → Markdown without active or invisible content. HTML nested deeper
/// than [`HTMD_MAX_DEPTH`] gives its plain text instead; HTML with more than
/// 400 000 tags or deeper than 2 000 levels is refused (`InvalidData`).
pub fn html_to_md(html: &str) -> std::io::Result<String> {
    let refused = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    let (dom, depth) =
        crate::htmltext::parse(html).map_err(|r| refused(&format!("HTML not read: {r:?}")))?;
    if depth > HTMD_MAX_DEPTH {
        return Ok(crate::htmltext::render(dom));
    }
    drop(dom);
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "iframe", "object", "embed", "noscript", "head", "template", "svg",
            "form",
        ])
        .build()
        .convert(&promote_headers(html)[..])
}

/// htmd writes a Markdown table only for a table with header cells and
/// flattens the others into paragraphs; LibreOffice (and many mails) write
/// tables of `<td>` only. In a table without `<th>`/`<thead>` and without a
/// nested table, the cells of the first row become header cells.
pub fn promote_headers(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<table").map(|i| i + pos) {
        let Some(end) = lower[i..]
            .find("</table>")
            .map(|e| e + i + "</table>".len())
        else {
            break;
        };
        out.push_str(&html[pos..i]);
        let seg = &lower[i..end];
        let inner_tables = seg[1..].contains("<table");
        let has_header = seg.contains("<th") || seg.contains("<thead");
        match (
            inner_tables || has_header,
            seg.find("<tr"),
            seg.find("</tr>"),
        ) {
            (false, Some(a), Some(b)) if a < b => {
                let row = &html[i + a..i + b];
                let lrow = &lower[i + a..i + b];
                let mut r = String::with_capacity(row.len());
                let mut k = 0;
                while k < row.len() {
                    if lrow[k..].starts_with("<td")
                        && lrow[k + 3..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
                    {
                        r.push_str("<th");
                        k += 3;
                    } else if lrow[k..].starts_with("</td>") {
                        r.push_str("</th>");
                        k += 5;
                    } else {
                        let ch = row[k..].chars().next().unwrap();
                        r.push(ch);
                        k += ch.len_utf8();
                    }
                }
                out.push_str(&html[i..i + a]);
                out.push_str(&r);
                out.push_str(&html[i + b..end]);
            }
            _ => out.push_str(&html[i..end]),
        }
        pos = end;
    }
    out.push_str(&html[pos..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headerless_tables_become_markdown_tables() {
        let html = "<P>Liste</P><TABLE><TR><TD>Name</TD><TD WIDTH=40>Betrag</TD></TR><TR><TD>Müller</TD><TD>12,50 €</TD></TR></TABLE><p>Ende</p>";
        let md = html_to_md(html).unwrap();
        assert!(md.contains("| Name"), "{md}");
        assert!(md.contains("| Müller"), "{md}");
        assert!(md.lines().any(|l| l.starts_with("| -")), "{md}");
        assert_eq!(crate::count_tables(&md), 1);
        // tables with headers and nested tables stay as they are
        let th = "<table><tr><th>A</th></tr><tr><td>1</td></tr></table>";
        assert_eq!(promote_headers(th), th);
        let nested = "<table><tr><td><table><tr><td>x</td></tr></table></td></tr></table>";
        assert_eq!(promote_headers(nested), nested);
    }

    #[test]
    fn deep_html_gives_plain_text_or_is_refused() {
        let deep = format!(
            "{}<b>tief</b><script>x()</script>",
            "<div></x>".repeat(1_500)
        );
        let md = std::thread::Builder::new()
            .stack_size(512 << 10)
            .spawn(move || html_to_md(&deep).unwrap())
            .unwrap()
            .join()
            .unwrap();
        assert!(md.contains("tief") && !md.contains("x()"), "{md}");
        assert!(html_to_md(&"<div/>".repeat(3_000)).is_err());
        assert!(html_to_md(&"<p>x".repeat(400_001)).is_err());
    }

    #[test]
    fn a_large_sheet_becomes_a_table() {
        let row = "<tr><td>a</td><td>1</td><td>2</td><td>3</td><td>4</td></tr>";
        let h = format!("<table>{}</table>", row.repeat(20_000));
        let t = std::time::Instant::now();
        let md = html_to_md(&h).unwrap();
        eprintln!("sheet to md: {:?}", t.elapsed());
        assert!(
            md.lines().filter(|l| l.starts_with("| a")).count() >= 19_999
                && t.elapsed().as_secs() < 60,
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn html_drops_active_and_invisible_content() {
        let md = html_to_md("<head><title>Kopf</title></head><p>Text</p><script>alert(1)</script><style>p{}</style><iframe src=x></iframe><noscript>ns</noscript><form><input value=f></form>").unwrap();
        assert!(
            md.contains("Text")
                && !md.contains("alert")
                && !md.contains("p{}")
                && !md.contains("ns")
                && !md.contains("Kopf"),
            "{md}"
        );
    }
}

//! The worker `mdplain`: cuts `mdplain` out of the input `md` and judges it.
//!
//! Task (JSON, all optional): `{"pages": 3, "minCharsPerPage": 100, "maxReplacementRatio": 0.01,
//! "minCharsTotal": 20}`. Input: `md` (the Markdown, UTF-8). Output: the text `mdplain`, the
//! verdict `ok`, `poor` or `empty`, metrics `chars`, `pages`, `replacementChars`, `tables`.
//! No tools: the same component runs in a drone and in the kernel's preview.

pub mod plain;

#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({ path: "wit", world: "worker" });

    use super::plain;
    use i3cm::worker::host;
    use i3cm::worker::types::Verdict;

    struct Worker;

    fn err(id: &str, d: &str, hint: Option<&str>) -> Error {
        Error { error_id: id.into(), description: d.into(), hint: hint.map(str::to_string) }
    }

    /// The whole input, read in pieces.
    fn read_all(name: &str) -> Result<Vec<u8>, Error> {
        let mut out = vec![];
        loop {
            let b = host::read_input(name, out.len() as u64, 1 << 20)?;
            if b.is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(&b);
        }
    }

    impl Guest for Worker {
        fn run(task: String, inputs: Vec<InputRef>) -> Result<Output, Error> {
            let t: serde_json::Value = if task.trim().is_empty() { serde_json::json!({}) } else { serde_json::from_str(&task).map_err(|e| err("worker.bad_task", &format!("the task is not JSON: {e}"), Some("send the task as a JSON object, e.g. {\"pages\": 1}")))? };
            // `probe` (tests of the host's limits, ignored otherwise): `{"spin": true}` runs
            // until stopped, `{"spinMs": n}` computes for n ms, `{"allocMiB": n}` takes memory, `{"outputMiB": n}` writes a file of
            // n MiB, `{"file": "text"}` writes `probe.txt`
            if let Some(p) = t.get("probe") {
                if p["spin"].as_bool() == Some(true) {
                    loop {
                        std::hint::spin_loop();
                    }
                }
                if let Some(ms) = p["spinMs"].as_u64() {
                    // compute for that long (tests of the host's threads)
                    let t = std::time::Instant::now();
                    while t.elapsed().as_millis() < ms as u128 {
                        std::hint::spin_loop();
                    }
                }
                if let Some(m) = p["allocMiB"].as_u64() {
                    let v = vec![1u8; (m as usize) << 20];
                    host::log(&format!("probe: {} bytes", std::hint::black_box(&v).len()));
                }
                if let Some(n) = p["outputMiB"].as_u64() {
                    host::write_output("pad.bin", "application/octet-stream", &vec![0u8; (n as usize) << 20])?;
                }
                if let Some(s) = p["file"].as_str() {
                    host::write_output("probe.txt", "text/plain", s.as_bytes())?;
                }
            }
            if !inputs.iter().any(|i| i.name == "md") {
                return Err(err("worker.bad_input", "the input `md` is missing", Some("name the Markdown input `md`")));
            }
            let md = String::from_utf8(read_all("md")?).map_err(|_| err("worker.bad_input", "the input `md` is not UTF-8", None))?;
            let text = plain::to_mdplain(&md);
            let d = plain::Thresholds::default();
            let th = plain::Thresholds {
                min_chars_per_page: t["minCharsPerPage"].as_f64().unwrap_or(d.min_chars_per_page),
                max_replacement_ratio: t["maxReplacementRatio"].as_f64().unwrap_or(d.max_replacement_ratio),
                min_chars_total: t["minCharsTotal"].as_u64().map(|n| n as usize).unwrap_or(d.min_chars_total),
            };
            let pages = t["pages"].as_u64().unwrap_or(1).min(u32::MAX as u64) as u32;
            let v = plain::verdict(&text, pages, &th);
            host::log(&format!("mdplain: {} characters, {} pages, {:?}", v.chars, v.pages, v.grade));
            let verdict = match v.grade {
                plain::Grade::Ok => Verdict::Ok,
                plain::Grade::Poor => Verdict::Poor,
                plain::Grade::Empty => Verdict::Empty,
            };
            Ok(Output {
                verdict,
                texts: vec![("mdplain".into(), text)],
                blobs: vec![],
                metrics: vec![("chars".into(), v.chars as u64), ("pages".into(), v.pages as u64), ("replacementChars".into(), v.replacement_chars as u64), ("tables".into(), v.tables as u64)],
                note: None,
                tool_version: Some(concat!("mdplain ", env!("CARGO_PKG_VERSION")).into()),
            })
        }
    }

    export!(Worker);
}

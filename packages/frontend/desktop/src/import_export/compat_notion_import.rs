// compat(client-0275): notion-zip-import

//! Notion workspace exports (Markdown & CSV or HTML), including the outer ZIP that wraps the
//! export parts. Delete this file and its dispatch in `zip_install.rs` to drop the format.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, ensure};

use super::{
    PortableDocBundle,
    bundle::{self, Bundle, BundlePage, PageKind},
    mini_zip,
};

/// Notion appends a space and the 32 hex digits of the page ID to each file and folder name.
fn strip_id(name: &str) -> Option<&str> {
    let (stem, id) = name.rsplit_once(' ')?;
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(stem)
}

fn is_inner_zip(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".zip") && !path.contains('/')
}

/// True when the entries have the Notion export layout.
pub(super) fn detect(entries: &[(String, Vec<u8>)]) -> bool {
    entries.iter().any(|(path, _)| {
        is_inner_zip(path)
            || path
                .split('/')
                .any(|part| strip_id(bundle::file_stem(part)).is_some())
    })
}

pub(super) fn decode(entries: Vec<(String, Vec<u8>)>, now_ms: i64) -> Result<PortableDocBundle> {
    // One budget covers every decoded byte and entry, the inner ZIPs included, so the parts
    // together stay within the limits of one ZIP.
    let mut flat = BTreeMap::new();
    let mut total = entries.iter().map(|(_, bytes)| bytes.len()).sum::<usize>();
    let mut count = entries.len();
    ensure!(
        total <= mini_zip::MAX_TOTAL && count <= mini_zip::MAX_ENTRIES,
        "The ZIP expands beyond its limits."
    );
    for (path, bytes) in entries {
        if bundle::is_ignored(&path) {
            continue;
        }
        if !is_inner_zip(&path) {
            ensure!(
                flat.insert(path, bytes).is_none(),
                "The ZIP contains a duplicate path."
            );
            continue;
        }
        let inner = mini_zip::read_within(
            &bytes,
            mini_zip::MAX_ENTRIES - count,
            mini_zip::MAX_TOTAL - total,
        )?;
        count += inner.len();
        total += inner.iter().map(|(_, bytes)| bytes.len()).sum::<usize>();
        for (inner_path, bytes) in inner {
            if !bundle::is_ignored(inner_path) {
                ensure!(
                    flat.insert(inner_path.to_owned(), bytes).is_none(),
                    "The ZIP contains a duplicate path."
                );
            }
        }
    }

    let mut out = Bundle {
        pages: Vec::new(),
        files: BTreeMap::new(),
    };
    for (path, bytes) in flat {
        let extension = path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase());
        let kind = match extension.as_deref() {
            Some("md" | "markdown") => PageKind::Markdown,
            Some("html" | "htm") => PageKind::Html,
            // Notion writes each database twice; `_all.csv` repeats the rows of the linked one.
            Some("csv") if !bundle::file_stem(&path).ends_with("_all") => PageKind::Csv,
            _ => {
                out.files.insert(path, bytes);
                continue;
            }
        };
        let stem = bundle::file_stem(&path);
        out.pages.push(BundlePage {
            title: strip_id(stem).unwrap_or(stem).to_owned(),
            text: String::from_utf8(bytes)
                .with_context(|| format!("{path} must use UTF-8 text."))?,
            path,
            kind,
        });
    }
    bundle::import(out, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notion_names_lose_the_page_id_and_mark_the_export_layout() {
        for (name, stem) in [
            ("Roadmap 0123456789abcdef0123456789ABCDEF", Some("Roadmap")),
            (
                "Two Words 0123456789abcdef0123456789abcdef",
                Some("Two Words"),
            ),
            ("Roadmap 0123456789abcdef", None),
            ("Roadmap", None),
            ("Roadmap 0123456789abcdef0123456789abcdeg", None),
        ] {
            assert_eq!(strip_id(name), stem, "{name}");
        }
        let entry = |path: &str| (path.to_owned(), Vec::new());
        assert!(detect(&[entry("Export-1.zip")]));
        assert!(detect(&[entry(
            "Home 0123456789abcdef0123456789abcdef/a.png"
        )]));
        assert!(!detect(&[entry("notes.md"), entry("assets/a.png")]));
    }
}

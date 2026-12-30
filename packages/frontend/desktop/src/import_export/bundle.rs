//! Markdown documents with `assets/*` files in one ZIP, in both directions.

use std::collections::{BTreeMap, HashMap, HashSet};

use affine_store::blob::compute_blob_key;
use anyhow::{Context as _, Result, ensure};
use blocksuite_editor::clipboard::SliceBlock;
use blocksuite_playground_doc::try_random_client_id;
use playground::room_client::BlobMap;
use serde_json::{Value, json};
use y_octo::{AHashMap, Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    ImportFormat, ImportedDoc, PortableBlob, PortableDocBundle,
    bundle_rewrite::{rewrite_html, rewrite_markdown},
    image_mime, markdown_escape, mini_zip, parse_body,
};

pub(super) const OPEN: char = '\u{f8f0}';
const CLOSE: char = '\u{f8f1}';

pub(super) enum PageKind {
    Markdown,
    Html,
    Csv,
}

/// One document of a ZIP. `path` is its ZIP path, against which its relative links resolve.
pub(super) struct BundlePage {
    pub path: String,
    pub title: String,
    pub kind: PageKind,
    pub text: String,
}

pub(super) struct Bundle {
    pub pages: Vec<BundlePage>,
    pub files: BTreeMap<String, Vec<u8>>,
}

#[derive(Clone)]
struct CachedAsset {
    key: String,
    mime: &'static str,
    size: usize,
    image: bool,
}

enum Target {
    Doc(String),
    Asset(CachedAsset),
}

struct Token {
    label: String,
    target: Target,
}

/// Skip directories and the metadata files that archivers add.
pub(super) fn is_ignored(path: &str) -> bool {
    path.ends_with('/')
        || path.starts_with("__MACOSX/")
        || path.rsplit('/').next() == Some(".DS_Store")
}

pub(super) fn file_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

pub(super) fn decode_markdown_zip(
    entries: Vec<(String, Vec<u8>)>,
    now_ms: i64,
) -> Result<PortableDocBundle> {
    let mut bundle = Bundle {
        pages: Vec::new(),
        files: BTreeMap::new(),
    };
    for (path, bytes) in entries {
        if is_ignored(&path) {
            continue;
        }
        let extension = path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase());
        if matches!(extension.as_deref(), Some("md" | "markdown")) {
            bundle.pages.push(BundlePage {
                title: file_stem(&path).to_owned(),
                text: String::from_utf8(bytes)
                    .with_context(|| format!("{path} must use UTF-8 text."))?,
                path,
                kind: PageKind::Markdown,
            });
        } else {
            bundle.files.insert(path, bytes);
        }
    }
    import(bundle, now_ms)
}

/// Convert every page of a bundle and collect the files that its links reference.
/// A relative link to another page becomes a linked-page reference. A link to a file becomes an
/// image or attachment block after the block that holds it.
pub(super) fn import(mut bundle: Bundle, now_ms: i64) -> Result<PortableDocBundle> {
    ensure!(
        !bundle.pages.is_empty(),
        "The ZIP contains no Markdown, HTML, or CSV documents."
    );
    affine_client::sort_slice_by(&mut bundle.pages, |a, b| {
        (a.path.matches('/').count(), &a.path).cmp(&(b.path.matches('/').count(), &b.path))
    });
    let mut ids = HashMap::new();
    for page in &bundle.pages {
        let client = try_random_client_id()?;
        ids.insert(page.path.clone(), (format!("doc-{client:x}"), client));
    }
    let mut cached_assets: HashMap<String, CachedAsset> = HashMap::new();
    let mut blobs = BTreeMap::new();
    let mut docs = Vec::with_capacity(bundle.pages.len());
    for page in &bundle.pages {
        let (id, client) = ids
            .get(&page.path)
            .cloned()
            .context("The ZIP page is missing.")?;
        let base = page.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut tokens = Vec::new();
        let mut resolve = |dest: &str, label: &str| -> Option<String> {
            let path = resolve_path(base, dest)?;
            let target = if let Some((id, _)) = ids.get(&path) {
                Target::Doc(id.clone())
            } else if let Some(cached) = cached_assets.get(&path) {
                Target::Asset(cached.clone())
            } else {
                let bytes = bundle.files.remove(&path)?;
                let size = bytes.len();
                let sniffed = image_mime::sniff(&bytes);
                let key = compute_blob_key(&bytes);
                blobs.entry(key.clone()).or_insert(PortableBlob { bytes });
                let asset = CachedAsset {
                    key,
                    mime: sniffed.unwrap_or_else(|| file_mime(&path)),
                    size,
                    image: sniffed.is_some(),
                };
                let target = Target::Asset(asset.clone());
                cached_assets.insert(path, asset);
                target
            };
            tokens.push(Token {
                label: unescape(label),
                target,
            });
            Some(format!("{OPEN}{}{CLOSE}", tokens.len() - 1))
        };
        let (format, source) = match page.kind {
            PageKind::Markdown => (
                ImportFormat::Markdown,
                rewrite_markdown(&page.text, &mut resolve),
            ),
            PageKind::Html => (ImportFormat::Html, rewrite_html(&page.text, &mut resolve)),
            PageKind::Csv => (ImportFormat::Markdown, csv_table(&page.text)),
        };
        let body = resolve_tokens(parse_body(format, &source)?, &tokens);
        docs.push(
            ImportedDoc::build(id, client, body, &page.title, now_ms)?.into_portable(now_ms)?,
        );
    }
    Ok(PortableDocBundle { docs, blobs })
}

fn resolve_path(base: &str, dest: &str) -> Option<String> {
    let dest = dest.trim();
    let dest = match dest.strip_prefix('<') {
        Some(inner) => inner.split('>').next()?,
        None => dest.split_whitespace().next()?,
    };
    let dest = dest.split(['#', '?']).next()?;
    if dest.is_empty() || dest.starts_with('/') || dest.split('/').next()?.contains(':') {
        return None;
    }
    let decoded = percent_decode(dest)?;
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(decoded) if byte == b'%' => {
                out.push(decoded);
                index += 3;
            }
            _ => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn unescape(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        match chars.peek() {
            Some(next) if ch == '\\' && next.is_ascii_punctuation() => {}
            _ => out.push(ch),
        }
    }
    out
}

fn file_mime(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            ch => cell.push(ch),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
    rows
}

/// A CSV table as a Markdown table, whose first row is the header.
fn csv_table(text: &str) -> String {
    let rows = csv_rows(text);
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        out.push('|');
        for column in 0..columns {
            let cell = row.get(column).map_or("", String::as_str);
            let cell = markdown_escape::text(&cell.replace(['\r', '\n'], " ")).replace('|', "\\|");
            out.push_str(&format!(" {cell} |"));
        }
        out.push('\n');
        if index == 0 {
            out.push('|');
            out.push_str(&" --- |".repeat(columns));
            out.push('\n');
        }
    }
    out
}

fn text_json(delta: &[TextDeltaOp]) -> Value {
    let ops: Vec<_> = delta
        .iter()
        .filter_map(|op| {
            let TextDeltaOp::Insert { insert, format } = op else {
                return None;
            };
            let insert = match insert {
                TextInsert::Text(text) => json!(text),
                TextInsert::Embed(values) if values.len() == 1 => json!(&values[0]),
                TextInsert::Embed(values) => json!(values),
            };
            let mut out = json!({ "insert": insert });
            if let Some(attrs) = format.as_ref().filter(|attrs| !attrs.is_empty()) {
                out["attributes"] = json!(attrs);
            }
            Some(out)
        })
        .collect();
    json!({ "$blocksuite:internal:text$": true, "delta": ops })
}

/// Split `text` at its tokens. `Err` carries the index of a token, `Ok` plain text.
fn token_parts(text: &str) -> Vec<std::result::Result<&str, usize>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let Some((index, tail)) = rest[start + OPEN.len_utf8()..]
            .split_once(CLOSE)
            .and_then(|(index, tail)| Some((index.parse().ok()?, tail)))
        else {
            break;
        };
        if start > 0 {
            parts.push(Ok(&rest[..start]));
        }
        parts.push(Err(index));
        rest = tail;
    }
    if !rest.is_empty() {
        parts.push(Ok(rest));
    }
    parts
}

fn asset_block(token: &Token) -> Option<SliceBlock> {
    let Target::Asset(asset) = &token.target else {
        return None;
    };
    let mut props = BTreeMap::from([("sourceId".to_owned(), json!(asset.key))]);
    let flavour = if asset.image {
        if !token.label.is_empty() {
            props.insert("caption".into(), json!(token.label));
        }
        "affine:image"
    } else {
        let name = if token.label.is_empty() {
            "Attachment"
        } else {
            &token.label
        };
        props.insert("name".into(), json!(name));
        props.insert("size".into(), json!(asset.size));
        props.insert("type".into(), json!(asset.mime));
        props.insert("embed".into(), json!(false));
        "affine:attachment"
    };
    Some(SliceBlock {
        kind: "block".into(),
        id: format!("asset-{}", asset.key),
        flavour: flavour.into(),
        version: Some(1),
        props,
        children: Vec::new(),
    })
}

fn replace_labels(value: &mut Value, tokens: &[Token]) {
    match value {
        Value::String(text) if text.contains(OPEN) => {
            *text = token_parts(text)
                .into_iter()
                .map(|part| match part {
                    Ok(text) => text.to_owned(),
                    Err(index) => tokens
                        .get(index)
                        .map_or_else(String::new, |token| token.label.clone()),
                })
                .collect();
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| replace_labels(value, tokens)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|value| replace_labels(value, tokens)),
        _ => {}
    }
}

fn resolve_tokens(blocks: Vec<SliceBlock>, tokens: &[Token]) -> Vec<SliceBlock> {
    let mut out = Vec::with_capacity(blocks.len());
    for mut block in blocks {
        block.children = resolve_tokens(std::mem::take(&mut block.children), tokens);
        let mut assets = Vec::new();
        if block.editable() && block.flavour != "affine:code" && block.plain().contains(OPEN) {
            let mut delta = Vec::new();
            for op in block.delta() {
                let TextDeltaOp::Insert {
                    insert: TextInsert::Text(text),
                    format,
                } = &op
                else {
                    delta.push(op);
                    continue;
                };
                for part in token_parts(text) {
                    let token = match part {
                        Ok(text) => {
                            delta.push(TextDeltaOp::Insert {
                                insert: TextInsert::Text(text.to_owned()),
                                format: format.clone(),
                            });
                            continue;
                        }
                        Err(index) => tokens.get(index),
                    };
                    match token.map(|token| (token, &token.target)) {
                        Some((_, Target::Doc(page))) => {
                            let reference = AHashMap::from_iter([
                                ("type".to_owned(), Any::String("LinkedPage".into())),
                                ("pageId".to_owned(), Any::String(page.clone())),
                            ]);
                            delta.push(TextDeltaOp::Insert {
                                insert: TextInsert::Text(" ".into()),
                                format: Some(TextAttributes::from([(
                                    "reference".into(),
                                    Any::Object(Box::new(reference)),
                                )])),
                            });
                        }
                        Some((token, Target::Asset(_))) => assets.extend(asset_block(token)),
                        None => {}
                    }
                }
            }
            // A reference or an inline equation is a formatted space and keeps its paragraph.
            let empty = delta.iter().all(|op| {
                matches!(op, TextDeltaOp::Insert { insert: TextInsert::Text(text), format }
                    if text.trim().is_empty() && format.as_ref().is_none_or(|attrs| attrs.is_empty()))
            });
            let key = if block.flavour == "affine:page" {
                "title"
            } else {
                "text"
            };
            block.props.insert(key.into(), text_json(&delta));
            if empty
                && !assets.is_empty()
                && block.flavour == "affine:paragraph"
                && block.children.is_empty()
            {
                out.extend(assets);
                continue;
            }
        }
        block
            .props
            .values_mut()
            .for_each(|value| replace_labels(value, tokens));
        out.push(block);
        out.extend(assets);
    }
    out
}

/// ZIP path of an asset, which is also its Markdown link once `%` is escaped.
pub(super) fn asset_path(source_id: &str, extension: &str) -> String {
    let mut path = String::from("assets/");
    for byte in source_id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path.push('.');
    path.push_str(extension);
    path
}

/// A Markdown paragraph that links an asset file.
pub(super) fn asset_line(image: bool, label: &str, path: &str) -> String {
    let label: String = label
        .replace('\n', " ")
        .chars()
        .flat_map(|ch| {
            matches!(ch, '\\' | '[' | ']')
                .then_some('\\')
                .into_iter()
                .chain([ch])
        })
        .collect();
    let bang = if image { "!" } else { "" };
    format!("{bang}[{label}]({})\n\n", path.replace('%', "%25"))
}

/// Write Markdown documents (`stem`, text) and the assets they link (`path` → blob ID).
pub(super) fn encode(
    docs: Vec<(String, String)>,
    assets: BTreeMap<String, String>,
    images: Option<&BlobMap>,
) -> Result<Vec<u8>> {
    let mut used = HashSet::new();
    let mut entries = Vec::with_capacity(docs.len() + assets.len());
    for (stem, text) in docs {
        let name = (1..)
            .map(|count| match count {
                1 => format!("{stem}.md"),
                count => format!("{stem} ({count}).md"),
            })
            .find(|name| !used.contains(name))
            .context("Cannot name the Markdown file.")?;
        used.insert(name.clone());
        entries.push((name, text.into_bytes()));
    }
    for (path, source) in assets {
        let bytes = images
            .and_then(|images| images.get(&source))
            .context("Cannot export this document because an attachment is not loaded.")?;
        entries.push((path, bytes.as_ref().clone()));
    }
    mini_zip::write(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_links_resolve_against_the_page_and_ignore_external_targets() {
        for (base, dest, expected) in [
            (
                "Notes abc",
                "Sub%20Page%20abc.md",
                Some("Notes abc/Sub Page abc.md"),
            ),
            ("a/b", "../c.png#frag", Some("a/c.png")),
            ("", "<assets/x y.png>", Some("assets/x y.png")),
            ("", "img.png \"Title\"", Some("img.png")),
            ("", "https://example.com/a.md", None),
            ("", "mailto:lin@example.com", None),
            ("", "/etc/passwd", None),
            ("", "../escape.md", None),
            ("", "#heading", None),
        ] {
            assert_eq!(resolve_path(base, dest).as_deref(), expected, "{dest}");
        }
    }

    #[test]
    fn csv_quotes_become_one_markdown_table_with_a_header_row() {
        let table = csv_table("Name,Note\r\n\"A, B\",\"say \"\"hi\"\"\"\nC|D,\"two\nlines\"\n");
        assert_eq!(
            table,
            "| Name | Note |\n| --- | --- |\n| A, B | say \"hi\" |\n| C\\|D | two lines |\n"
        );
    }

    #[test]
    fn markdown_and_html_links_rewrite_only_resolved_targets() {
        let mut seen = Vec::new();
        let mut resolve = |dest: &str, label: &str| {
            seen.push((dest.to_owned(), label.to_owned()));
            dest.ends_with(".png").then(|| format!("{OPEN}0{CLOSE}"))
        };
        let markdown = rewrite_markdown(
            "a ![Cap \\[1\\]](x.png) [web](https://e.com) [x](y.md (z)) [no",
            &mut resolve,
        );
        assert_eq!(
            markdown,
            format!("a {OPEN}0{CLOSE} [web](https://e.com) [x](y.md (z)) [no")
        );
        // A code span continues across lines of its paragraph, but not past a blank line.
        for (source, expected) in [
            (
                "Before `sample\n[asset](img.png)` after\n[asset](img.png)\n",
                format!("Before `sample\n[asset](img.png)` after\n{OPEN}0{CLOSE}\n"),
            ),
            (
                "Open `tick\n\n[asset](img.png)`\n",
                format!("Open `tick\n\n{OPEN}0{CLOSE}`\n"),
            ),
        ] {
            assert_eq!(rewrite_markdown(source, &mut resolve), expected);
        }
        let html = rewrite_html(
            "<p><a href=\"x.png\"><IMG src='x.png' alt=\"A &amp; B\"></a> <a href=\"o.md\">Other</a></p>",
            &mut resolve,
        );
        assert_eq!(
            html,
            format!("<p>{OPEN}0{CLOSE} <a href=\"o.md\">Other</a></p>")
        );
        assert!(seen.contains(&("x.png".into(), "Cap \\[1\\]".into())));
        assert!(seen.contains(&("x.png".into(), "A & B".into())));
        assert!(seen.contains(&("o.md".into(), "Other".into())));
        assert_eq!(unescape("Cap \\[1\\] \\a"), "Cap [1] \\a");
    }
}

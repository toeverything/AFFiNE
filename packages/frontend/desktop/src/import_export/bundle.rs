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
    ImportFormat, ImportedDoc, PortableBlob, PortableDocBundle, image_mime, markdown_escape,
    mini_zip, parse_body,
};

const OPEN: char = '\u{f8f0}';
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

enum Target {
    Doc(String),
    Asset {
        key: String,
        mime: String,
        size: usize,
        image: bool,
    },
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
    bundle.pages.sort_by(|a, b| {
        (a.path.matches('/').count(), &a.path).cmp(&(b.path.matches('/').count(), &b.path))
    });
    let mut ids = HashMap::new();
    for page in &bundle.pages {
        let client = try_random_client_id()?;
        ids.insert(page.path.clone(), (format!("doc-{client:x}"), client));
    }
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
            } else {
                let bytes = bundle.files.get(&path)?;
                let key = compute_blob_key(bytes);
                blobs.entry(key.clone()).or_insert_with(|| PortableBlob {
                    bytes: bytes.clone(),
                });
                let sniffed = image_mime::sniff(bytes);
                Target::Asset {
                    key,
                    mime: sniffed.map_or_else(|| file_mime(&path).to_owned(), str::to_owned),
                    size: bytes.len(),
                    image: sniffed.is_some(),
                }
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

/// Byte index of the closing delimiter on the same line, after the opening one.
fn closing(text: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (index, byte) in text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'\n' {
            return None;
        } else if byte == open {
            depth += 1;
        } else if byte == close {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
        }
    }
    None
}

/// Rewrite the links of Markdown text outside fenced code blocks and inline code spans. A code
/// span can continue on the next line of its paragraph, so each paragraph is rewritten whole.
fn rewrite_markdown(text: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut paragraph = String::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let marker = trimmed
            .bytes()
            .next()
            .filter(|byte| matches!(byte, b'`' | b'~'));
        let run = marker.map_or(0, |marker| {
            trimmed.bytes().take_while(|byte| *byte == marker).count()
        });
        let info = &trimmed[run..];
        match (fence, marker) {
            (Some((open, width)), Some(marker))
                if marker == open && run >= width && info.trim().is_empty() =>
            {
                fence = None;
                out.push_str(line);
            }
            (Some(_), _) => out.push_str(line),
            (None, Some(marker)) if run >= 3 && (marker == b'~' || !info.contains('`')) => {
                out.push_str(&rewrite_inline(&std::mem::take(&mut paragraph), resolve));
                fence = Some((marker, run));
                out.push_str(line);
            }
            (None, _) if line.trim().is_empty() => {
                out.push_str(&rewrite_inline(&std::mem::take(&mut paragraph), resolve));
                out.push_str(line);
            }
            (None, _) => paragraph.push_str(line),
        }
    }
    out.push_str(&rewrite_inline(&paragraph, resolve));
    out
}

/// Rewrite the links of one paragraph and keep its code spans as written.
fn rewrite_inline(line: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let width = rest[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        let after = &rest[start + width..];
        out.push_str(&rewrite_links(&rest[..start], resolve));
        match backtick_run(after, width) {
            Some(end) => {
                out.push_str(&rest[start..start + width + end + width]);
                rest = &after[end + width..];
            }
            None => {
                out.push_str(&rest[start..start + width]);
                rest = after;
            }
        }
    }
    out.push_str(&rewrite_links(rest, resolve));
    out
}

/// Byte index of the next run of exactly `width` backticks.
fn backtick_run(text: &str, width: usize) -> Option<usize> {
    let mut index = 0;
    while let Some(offset) = text.get(index..)?.find('`') {
        let start = index + offset;
        let run = text[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        if run == width {
            return Some(start);
        }
        index = start + run;
    }
    None
}

fn rewrite_links(text: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = closing(after, b'[', b']').and_then(|close| {
            let tail = after[close + 1..].strip_prefix('(')?;
            let end = closing(tail, b'(', b')')?;
            let token = resolve(&tail[..end], &after[..close])?;
            Some((token, &tail[end + 1..]))
        });
        match link {
            Some((token, tail)) => {
                let start = if rest[..open].ends_with('!') {
                    open - 1
                } else {
                    open
                };
                out.push_str(&rest[..start]);
                out.push_str(&token);
                rest = tail;
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let start = lower.find(&format!(" {name}="))? + name.len() + 2;
    let quoted = tag.get(start..)?;
    let quote = quoted
        .chars()
        .next()
        .filter(|ch| matches!(ch, '"' | '\''))?;
    let value = quoted[1..].split(quote).next()?;
    Some(value.replace("&amp;", "&"))
}

fn plain_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            ch if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn rewrite_html(text: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let lower = text.to_ascii_lowercase();
    let mut images = String::with_capacity(text.len());
    let mut done = 0;
    let mut at = 0;
    while let Some(start) = lower[at..].find("<img").map(|offset| at + offset) {
        let Some(end) = lower[start..].find('>').map(|offset| start + offset + 1) else {
            break;
        };
        let tag = &text[start..end];
        if let Some(token) = attribute(tag, "src")
            .and_then(|src| resolve(&src, &attribute(tag, "alt").unwrap_or_default()))
        {
            images.push_str(&text[done..start]);
            images.push_str(&token);
            done = end;
        }
        at = end;
    }
    images.push_str(&text[done..]);

    let lower = images.to_ascii_lowercase();
    let mut out = String::with_capacity(images.len());
    let (mut done, mut at) = (0, 0);
    while let Some(start) = lower[at..].find("<a ").map(|offset| at + offset) {
        let Some(open_end) = lower[start..].find('>').map(|offset| start + offset + 1) else {
            break;
        };
        let Some(close) = lower[open_end..]
            .find("</a>")
            .map(|offset| open_end + offset)
        else {
            break;
        };
        let inner = &images[open_end..close];
        let replacement = if inner.contains(OPEN) {
            Some(inner.to_owned())
        } else {
            attribute(&images[start..open_end], "href")
                .and_then(|href| resolve(&href, &plain_html(inner)))
        };
        if let Some(replacement) = replacement {
            out.push_str(&images[done..start]);
            out.push_str(&replacement);
            done = close + "</a>".len();
        }
        at = close + "</a>".len();
    }
    out.push_str(&images[done..]);
    out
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
    let Target::Asset {
        key,
        mime,
        size,
        image,
    } = &token.target
    else {
        return None;
    };
    let mut props = BTreeMap::from([("sourceId".to_owned(), json!(key))]);
    let flavour = if *image {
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
        props.insert("size".into(), json!(size));
        props.insert("type".into(), json!(mime));
        props.insert("embed".into(), json!(false));
        "affine:attachment"
    };
    Some(SliceBlock {
        kind: "block".into(),
        id: format!("asset-{key}"),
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
                        Some((token, Target::Asset { .. })) => assets.extend(asset_block(token)),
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

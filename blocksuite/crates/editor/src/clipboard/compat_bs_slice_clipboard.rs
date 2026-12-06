// compat(client-0275): bs-slice-clipboard
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use ui::{ClipboardEntry, ClipboardItem};

use super::{
    MAX_CLIPBOARD_BLOB_BYTES, SNAPSHOT_MIME, Slice, SliceBlobs, SliceBlock, decode_html_snapshot,
    encode_html_snapshot, html::blocks_html,
};

pub(super) const SLICE_MIME: &str = "blocksuite/x-c+w";
const SNAPSHOT_KEY: &str = "BLOCKSUITE/SNAPSHOT";
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn metadata(item: &ClipboardItem) -> Option<Value> {
    let metadata = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::String(text) => text.metadata.as_deref(),
        _ => None,
    })?;
    serde_json::from_str(metadata).ok()
}

fn parse_slice(value: &Value) -> Option<(Slice, Value)> {
    let mut value = match value.as_str() {
        Some(json) => serde_json::from_str(json).ok()?,
        None => value.clone(),
    };
    let blobs = value
        .as_object_mut()?
        .remove("blobs")
        .unwrap_or(Value::Null);
    let snapshot = value
        .as_object_mut()
        .and_then(|object| object.remove("snapshot"))
        .unwrap_or(value);
    Some((Slice::parse_json(snapshot)?, blobs))
}

fn html_snapshot(html: &str) -> Option<(Slice, Value)> {
    let (_, rest) = html.split_once("data-blocksuite-snapshot=")?;
    let quote = rest.chars().next()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let (encoded, _) = rest[1..].split_once(quote)?;
    let decoded = decode_html_snapshot(encoded)?;
    let map: Value = serde_json::from_str(&decoded).ok()?;
    parse_slice(map.get(SNAPSHOT_KEY).or_else(|| map.get(SLICE_MIME))?)
}

pub(super) fn read_html(html: &str) -> Option<Slice> {
    html_snapshot(html).map(|(slice, _)| slice)
}

fn custom_slice(meta: &Value) -> Option<(Slice, Value)> {
    [SLICE_MIME, SNAPSHOT_MIME]
        .into_iter()
        .filter_map(|mime| meta.get(mime))
        .find_map(parse_slice)
}

pub(super) fn has_snapshot(item: &ClipboardItem) -> bool {
    metadata(item).is_some_and(|meta| {
        custom_slice(&meta).is_some()
            || meta["text/html"].as_str().and_then(html_snapshot).is_some()
    })
}

fn rich(item: &ClipboardItem) -> Option<(Slice, Value)> {
    let meta = metadata(item)?;
    let html = meta["text/html"].as_str();
    meta.get(SLICE_MIME)
        .and_then(parse_slice)
        .or_else(|| html.and_then(html_snapshot))
        .or_else(|| meta.get(SNAPSHOT_MIME).and_then(parse_slice))
        .or_else(|| {
            html.and_then(Slice::from_html)
                .map(|slice| (slice, Value::Null))
        })
        .or_else(|| {
            meta["text/markdown"]
                .as_str()
                .or_else(|| meta["text/x-markdown"].as_str())
                .and_then(Slice::from_markdown)
                .map(|slice| (slice, Value::Null))
        })
}

pub(super) fn read_rich(item: &ClipboardItem) -> Option<Slice> {
    rich(item).map(|(slice, _)| slice)
}

pub(super) fn read_rich_with_blobs(item: &ClipboardItem) -> Option<(Slice, SliceBlobs)> {
    let (slice, wire_blobs) = rich(item)?;
    let blobs = slice
        .media_blocks()
        .into_keys()
        .filter_map(|id| {
            let data = wire_blobs.get(id)?.get("content")?.as_str()?;
            Some((id.to_owned(), decode_base64(data)?))
        })
        .collect();
    Some((slice, blobs))
}

pub(super) fn wrap_html(snapshot: &Value, body: &str) -> String {
    let attr = encode_html_snapshot(&json!({(SNAPSHOT_KEY):snapshot.to_string()}).to_string());
    format!("<div data-blocksuite-snapshot=\"{attr}\">{body}</div>")
}

pub(super) fn envelope<'a>(
    slice: &Slice,
    lookup: impl Fn(&str) -> Option<&'a [u8]>,
) -> (Value, usize) {
    const MAX_COPY_BLOB_BYTES: usize = 4 * 1024 * 1024;
    const MAX_COPY_TOTAL_BYTES: usize = 6 * 1024 * 1024;

    let mut seen = BTreeSet::new();
    let mut total = 0usize;
    let mut skipped = 0;
    let blobs: BTreeMap<_, _> = slice
        .media_block_refs()
        .filter_map(|(id, block)| {
            if !seen.insert(id) {
                return None;
            }
            let bytes = lookup(id)?;
            if bytes.is_empty() {
                return None;
            }
            if bytes.len() > MAX_COPY_BLOB_BYTES {
                skipped += 1;
                return None;
            }
            let next = total.saturating_add(bytes.len());
            if next > MAX_COPY_TOTAL_BYTES {
                skipped += 1;
                return None;
            }
            total = next;
            let (name, mime) = media_metadata(block, bytes);
            Some((
                id,
                json!({"name": name, "type": mime, "content": encode_base64(bytes)}),
            ))
        })
        .collect();
    (json!({"snapshot":slice,"blobs":blobs}), skipped)
}

fn media_metadata<'a>(block: &'a SliceBlock, bytes: &[u8]) -> (String, &'a str) {
    if block.flavour == "affine:attachment" {
        let name = block
            .props
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("attachment");
        let mime = block
            .props
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        (name.to_owned(), mime)
    } else {
        let mime = image::guess_format(bytes)
            .ok()
            .map_or("application/octet-stream", |format| format.to_mime_type());
        let ext = mime.strip_prefix("image/").unwrap_or("bin");
        (format!("image.{ext}"), mime)
    }
}

pub(super) fn item(slice: &Slice, envelope: &Value) -> ClipboardItem {
    ClipboardItem::new_string_with_json_metadata(
        slice.plain(),
        json!({
            (SLICE_MIME): envelope,
            (SNAPSHOT_MIME): slice,
            "text/html": wrap_html(envelope, &blocks_html(&slice.content)),
            "text/markdown": slice.to_markdown(),
        }),
    )
}

// The clipboard wire uses padded RFC 4648 base64.
fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or_default();
        let c = chunk.get(2).copied().unwrap_or_default();
        let indices = [
            a >> 2,
            (a & 3) << 4 | b >> 4,
            (b & 15) << 2 | c >> 6,
            c & 63,
        ];
        for (i, index) in indices.into_iter().enumerate() {
            out.push(if i <= chunk.len() {
                char::from(BASE64[usize::from(index)])
            } else {
                '='
            });
        }
    }
    out
}

fn decode_base64(data: &str) -> Option<Vec<u8>> {
    let padding = data
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'=')
        .take(3)
        .count();
    if data.is_empty() || !data.len().is_multiple_of(4) || padding > 2 {
        return None;
    }
    let len = data.len() / 4 * 3 - padding;
    if len > MAX_CLIPBOARD_BLOB_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    let mut acc = 0_u16;
    let mut bits = 0;
    for byte in data.bytes().take(data.len() - padding) {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (acc & ((1 << bits) - 1) == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_slice_json_and_html_as_rich_clipboard_data() {
        let slice = Slice::from_html("<p><b>Ꭰ😀</b></p><p>second</p>").unwrap();
        let encoded = serde_json::to_string(&slice).unwrap();
        for meta in [
            json!({(SLICE_MIME): slice}),
            json!({(SLICE_MIME): encoded}),
            json!({(SLICE_MIME): {"snapshot": slice, "blobs": {}}}),
            json!({"text/html": slice.html().replace('"', "'")}),
        ] {
            let item = ClipboardItem::new_string_with_json_metadata("fallback".into(), meta);
            assert!(has_snapshot(&item));
            assert_eq!(read_rich(&item), Some(slice.clone()));
        }
        let (envelope, _) = envelope(&slice, |_| None);
        let item = item(&slice, &envelope);
        assert_eq!(metadata(&item).unwrap()[SLICE_MIME], envelope);
    }

    #[test]
    fn copy_limits_single_and_total_blob_size_in_both_envelopes() {
        const MIB: usize = 1024 * 1024;
        let bytes = vec![45; 5 * MIB];
        let ids = ["z", "y", "a"];
        for (sizes, expected, skipped) in [
            (&[5][..], &[][..], 1),
            (&[3, 3][..], &["y", "z"][..], 0),
            (&[3, 3, 3][..], &["y", "z"][..], 1),
            (&[3, 4, 1][..], &["a", "z"][..], 1),
        ] {
            let slice = Slice::new(
                "source",
                "page",
                ids.iter()
                    .take(sizes.len())
                    .map(|&id| SliceBlock {
                        kind: "block".into(),
                        id: id.into(),
                        flavour: "affine:attachment".into(),
                        version: Some(1),
                        props: BTreeMap::from([("sourceId".into(), json!(id))]),
                        children: Vec::new(),
                    })
                    .collect(),
            );
            let (wire, count) = envelope(&slice, |id| {
                let index = ids.iter().position(|candidate| *candidate == id)?;
                Some(&bytes[..sizes[index] * MIB])
            });
            assert_eq!(count, skipped);
            let meta = metadata(&item(&slice, &wire)).unwrap();
            let (_, html_blobs) = html_snapshot(meta["text/html"].as_str().unwrap()).unwrap();
            for blobs in [&meta[SLICE_MIME]["blobs"], &html_blobs] {
                let blobs = blobs.as_object().unwrap();
                assert_eq!(
                    blobs.keys().map(String::as_str).collect::<Vec<_>>(),
                    expected
                );
                for (id, asset) in blobs {
                    let index = ids.iter().position(|candidate| *candidate == id).unwrap();
                    assert_eq!(
                        asset["content"].as_str().unwrap().len(),
                        (sizes[index] * MIB).div_ceil(3) * 4
                    );
                }
            }
        }
    }

    #[test]
    fn padded_base64_matches_reference_vectors_and_rejects_invalid_input() {
        for (plain, wire) in [
            (b"f".as_slice(), "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(plain), wire);
            assert_eq!(decode_base64(wire).unwrap(), plain);
        }
        for invalid in ["Z===", "Zg=Z", "Zg=", "Zh==", "Zg-="] {
            assert_eq!(decode_base64(invalid), None);
        }
    }
}

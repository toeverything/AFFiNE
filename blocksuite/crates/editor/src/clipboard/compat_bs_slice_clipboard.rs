// compat(client-0275): bs-slice-clipboard
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use ui::{ClipboardEntry, ClipboardItem};

use super::{
    SNAPSHOT_MIME, Slice, SliceBlobs, SliceBlock, decode_html_snapshot, encode_html_snapshot,
    html::blocks_html,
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

pub(super) fn read_rich_with_blobs_within(
    item: &ClipboardItem,
    max_blob_bytes: usize,
    max_total_bytes: usize,
) -> Option<(Slice, SliceBlobs, usize)> {
    let (slice, wire_blobs) = rich(item)?;
    let mut seen = BTreeSet::new();
    let mut total = 0usize;
    let mut skipped = 0usize;
    let mut blobs = SliceBlobs::new();
    for (id, _) in slice.media_block_refs() {
        if !seen.insert(id) {
            continue;
        }
        let Some(data) = wire_blobs
            .get(id)
            .and_then(|entry| entry.get("content"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(len) = decoded_base64_len(data) else {
            continue;
        };
        if len > max_blob_bytes
            || total
                .checked_add(len)
                .is_none_or(|next| next > max_total_bytes)
        {
            skipped += 1;
            continue;
        }
        let Some(bytes) = decode_base64_within(data, max_blob_bytes) else {
            continue;
        };
        total += bytes.len();
        blobs.insert(id.to_owned(), bytes);
    }
    Some((slice, blobs, skipped))
}

pub(super) fn wrap_html(snapshot: &Value, body: &str) -> String {
    let inner = snapshot.to_string();
    let mut outer = Vec::with_capacity(inner.len() + 64);
    outer.extend_from_slice(br#"{"BLOCKSUITE/SNAPSHOT":"#);
    let _ = serde_json::to_writer(&mut outer, &inner);
    outer.push(b'}');
    let attr = std::str::from_utf8(&outer)
        .map(encode_html_snapshot)
        .unwrap_or_default();
    let mut html = String::with_capacity(38 + attr.len() + body.len());
    html.push_str("<div data-blocksuite-snapshot=\"");
    html.push_str(&attr);
    html.push_str("\">");
    html.push_str(body);
    html.push_str("</div>");
    html
}

pub(super) fn envelope<'a>(
    slice: &Slice,
    lookup: &mut dyn FnMut(&str) -> Option<&'a [u8]>,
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
    item_with_text(
        slice,
        envelope,
        slice.clipboard_plain(),
        slice.to_markdown(),
    )
}

pub(super) fn item_with_text(
    slice: &Slice,
    envelope: &Value,
    plain: String,
    markdown: String,
) -> ClipboardItem {
    let plain = plain.replace('\u{fffc}', "");
    ClipboardItem::new_string_with_json_metadata(
        plain,
        json!({
            (SLICE_MIME): envelope,
            (SNAPSHOT_MIME): slice,
            "text/html": wrap_html(envelope, &blocks_html(&slice.content)),
            "text/markdown": markdown,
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

fn decoded_base64_len(data: &str) -> Option<usize> {
    let padding = data
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'=')
        .take(3)
        .count();
    if data.is_empty() || !data.len().is_multiple_of(4) || padding > 2 {
        return None;
    }
    (data.len() / 4).checked_mul(3)?.checked_sub(padding)
}

fn decode_base64_within(data: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let len = decoded_base64_len(data)?;
    if len > max_bytes {
        return None;
    }
    let padding = (data.len() / 4) * 3 - len;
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
    use super::super::MAX_CLIPBOARD_BLOB_BYTES;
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
        let (envelope, _) = envelope(&slice, &mut |_| None);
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
            let (wire, count) = envelope(&slice, &mut |id| {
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
            assert_eq!(
                decode_base64_within(wire, MAX_CLIPBOARD_BLOB_BYTES).unwrap(),
                plain
            );
        }
        for invalid in ["Z===", "Zg=Z", "Zg=", "Zh==", "Zg-="] {
            assert_eq!(
                decode_base64_within(invalid, MAX_CLIPBOARD_BLOB_BYTES),
                None
            );
        }
    }

    #[test]
    fn read_budget_enforces_total_limit_deduplicates_and_preserves_text_and_fallbacks() {
        let make_block = |block_id: &str, source_id: &str| SliceBlock {
            kind: "block".into(),
            id: block_id.into(),
            flavour: "affine:attachment".into(),
            version: Some(1),
            props: BTreeMap::from([("sourceId".into(), json!(source_id))]),
            children: Vec::new(),
        };
        let b64_6 = encode_base64(b"aaaaaa");
        let b64_8 = encode_base64(b"bbbbbbbb");
        let b64_10 = encode_base64(b"cccccccccc");
        let b64_12 = encode_base64(b"dddddddddddd");

        // (a) Exact limit, over-budget skip with smaller tail fit, single-blob cap, and dedup.
        let cases = [
            (
                vec![("b1", "a8"), ("b2", "b8")],
                json!({"a8": {"content": b64_8}, "b8": {"content": b64_8}}),
                10usize,
                16usize,
                vec!["a8", "b8"],
                0usize,
            ),
            (
                vec![("b1", "a10"), ("b2", "b10"), ("b3", "c6")],
                json!({
                    "a10": {"content": b64_10},
                    "b10": {"content": b64_10},
                    "c6": {"content": b64_6},
                }),
                10,
                16,
                vec!["a10", "c6"],
                1,
            ),
            (
                vec![("b1", "big12"), ("b2", "c6")],
                json!({"big12": {"content": b64_12}, "c6": {"content": b64_6}}),
                10,
                16,
                vec!["c6"],
                1,
            ),
            (
                vec![("b1", "dup10"), ("b2", "dup10"), ("b3", "dup10")],
                json!({"dup10": {"content": b64_10}}),
                10,
                16,
                vec!["dup10"],
                0,
            ),
            (
                vec![("b1", "dup12"), ("b2", "dup12")],
                json!({"dup12": {"content": b64_12}}),
                10,
                16,
                vec![],
                1,
            ),
        ];

        for (blocks, wire_blobs, max_blob, max_total, expected_keys, expected_skipped) in cases {
            let mut content = vec![SliceBlock::plain_block("keep text", 0)];
            content.extend(blocks.iter().map(|&(bid, sid)| make_block(bid, sid)));
            let slice = Slice::new("ws", "page", content);
            let env = json!({"snapshot": slice, "blobs": wire_blobs});
            let html = wrap_html(&env, "<p>keep text</p>");
            for meta in [
                json!({(SLICE_MIME): env}),
                json!({"text/html": html}),
                json!({(SNAPSHOT_MIME): env}),
            ] {
                let item = ClipboardItem::new_string_with_json_metadata("plain".into(), meta);
                let (parsed, blobs, skipped) =
                    read_rich_with_blobs_within(&item, max_blob, max_total)
                        .expect("rich slice must survive over-budget blobs");
                assert_eq!(parsed.content[0].plain(), "keep text");
                assert_eq!(parsed.content.len(), 1 + blocks.len());
                assert_eq!(skipped, expected_skipped);
                let keys: Vec<&str> = blobs.keys().map(String::as_str).collect();
                let mut sorted_expected = expected_keys.clone();
                sorted_expected.sort();
                assert_eq!(keys, sorted_expected);
            }
        }

        // (b) Invalid over-budget base64 is rejected by precheck without decoding.
        let bad_over_limit = "@@@@".repeat(10);
        let slice = Slice::new(
            "ws",
            "page",
            vec![SliceBlock::plain_block("safe", 0), make_block("b1", "bad")],
        );
        let item = ClipboardItem::new_string_with_json_metadata(
            "plain".into(),
            json!({(SLICE_MIME): {"snapshot": slice, "blobs": {"bad": {"content": bad_over_limit}}}}),
        );
        let (parsed, blobs, skipped) = read_rich_with_blobs_within(&item, 10, 16).unwrap();
        assert_eq!(parsed.content[0].plain(), "safe");
        assert!(blobs.is_empty());
        assert_eq!(skipped, 1);

        // (c) HTML -> Markdown -> plain fallback chain stays intact.
        let html_only = ClipboardItem::new_string_with_json_metadata(
            "fallback".into(),
            json!({"text/html": "<p>From HTML</p>"}),
        );
        let (s_html, b_html, skip_html) = read_rich_with_blobs_within(&html_only, 10, 16).unwrap();
        assert_eq!(s_html.plain(), "From HTML");
        assert!(b_html.is_empty());
        assert_eq!(skip_html, 0);

        let md_only = ClipboardItem::new_string_with_json_metadata(
            "fallback".into(),
            json!({"text/markdown": "# From MD"}),
        );
        let (s_md, _, skip_md) = read_rich_with_blobs_within(&md_only, 10, 16).unwrap();
        assert_eq!(s_md.plain(), "From MD");
        assert_eq!(skip_md, 0);

        let plain_only =
            ClipboardItem::new_string_with_json_metadata("Only plain".into(), json!({}));
        assert!(read_rich_with_blobs_within(&plain_only, 10, 16).is_none());
    }
}

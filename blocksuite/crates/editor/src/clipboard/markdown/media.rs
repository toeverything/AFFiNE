use std::fmt::Write as _;

use serde_json::Value;

use super::{InlineReference, ReferenceLink, SliceBlock, link_destination, sanitize_url};
use crate::rich_text::InlineReferenceParams;

pub(super) fn media_to_markdown(
    block: &SliceBlock,
    reference_link: &ReferenceLink,
) -> Option<String> {
    let prop = |key| {
        block
            .props
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let (label, url) = match block.flavour.as_str() {
        "affine:embed-linked-doc" | "affine:embed-synced-doc" => {
            let params = block.props.get("params");
            let ids = |key| {
                params
                    .and_then(|p| p.get(key))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            };
            reference_link(&InlineReference {
                kind: "LinkedPage".into(),
                page_id: prop("pageId")?.into(),
                title: prop("title").map(str::to_owned),
                params: Some(InlineReferenceParams {
                    mode: params
                        .and_then(|p| p.get("mode"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    block_ids: ids("blockIds"),
                    element_ids: ids("elementIds"),
                }),
            })?
        }
        "affine:image" | "affine:attachment" => {
            let mut asset = String::new();
            for byte in prop("sourceId")?.bytes() {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                    asset.push(char::from(byte));
                } else {
                    let _ = write!(asset, "%{byte:02X}");
                }
            }
            let label = if block.flavour == "affine:image" {
                prop("caption").or_else(|| prop("alt")).unwrap_or("Image")
            } else {
                prop("name").unwrap_or("Attachment")
            };
            (label.to_owned(), format!("assets/{asset}"))
        }
        "affine:bookmark" => (
            prop("title").or_else(|| prop("url"))?.into(),
            sanitize_url(prop("url")?)?,
        ),
        flavour
            if blocksuite_playground_doc::read::ExternalEmbedKind::from_flavour(flavour)
                .is_some() =>
        {
            (
                prop("title").or_else(|| prop("url"))?.into(),
                sanitize_url(prop("url")?)?,
            )
        }
        _ => return None,
    };
    let label = escape_link_label(&label);
    let image = if block.flavour == "affine:image" {
        "!"
    } else {
        ""
    };
    Some(format!("{image}[{label}]({})", link_destination(&url)))
}

pub(super) fn escape_link_label(label: &str) -> String {
    label
        .chars()
        .flat_map(|c| {
            matches!(c, '\\' | '[' | ']')
                .then_some('\\')
                .into_iter()
                .chain([c])
        })
        .collect()
}

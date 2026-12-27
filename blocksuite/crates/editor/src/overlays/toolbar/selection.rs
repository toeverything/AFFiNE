use blocksuite_playground_doc::read::RichText;
use y_octo::{Any, TextDeltaOp, TextInsert};

use super::{BlockAlign, FlowRect, MarkState, SelectionFormatKind};

/// Linked UTF-16 ranges within a selection, in document order.
pub type SelectionLinkSpans = Vec<(usize, usize, String)>;

/// Return the actual linked ranges, merging adjacent runs with the same URL.
pub fn link_spans_in_range(text: &RichText, start: usize, end: usize) -> SelectionLinkSpans {
    let mut spans = SelectionLinkSpans::new();
    let mut from = 0;
    for op in &text.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let to = from
            + match insert {
                TextInsert::Text(value) => value.encode_utf16().count(),
                TextInsert::Embed(items) => items.len(),
            };
        let a = from.max(start);
        let b = to.min(end);
        if a < b
            && let Some(Any::String(url)) = format.as_ref().and_then(|attrs| attrs.get("link"))
        {
            if let Some((_, previous_end, previous_url)) = spans.last_mut()
                && *previous_end == a
                && previous_url == url
            {
                *previous_end = b;
            } else {
                spans.push((a, b, url.clone()));
            }
        }
        if to >= end {
            break;
        }
        from = to;
    }
    spans
}

/// One block under a Page text selection: its selected text and the link ranges in it,
/// counted from the start of that text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedBlockText {
    pub block_id: String,
    pub text: String,
    pub links: SelectionLinkSpans,
}

/// What the formatting toolbar reads from the editor's selection for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionFormat {
    pub kind: SelectionFormatKind,
    /// World-space box around the selected text.
    pub anchor_world: FlowRect,
    /// Marks every selected unit carries.
    pub marks: MarkState,
    /// Alignment the selected blocks share, `None` when they differ.
    pub align: Option<BlockAlign>,
    /// Selected plain text for single-block inline selections (seeds the `Text` field in LinkBar).
    pub selected_text: Option<ui::SharedString>,
    /// Exact link spans when editing a table cell. An empty list means the range has no link.
    pub link_spans: Option<SelectionLinkSpans>,
    /// The selected text and links of each block of a Page text selection without a
    /// uniform link. A new link is written only while the live selection reads the same.
    pub page_text: Option<Vec<SelectedBlockText>>,
    /// Slash item id of the primary selected block (for `Turn into ▾` icon and selected row).
    pub current_turn_into_id: Option<&'static str>,
    /// Whether the selected paragraph and list blocks can become database rows.
    pub can_create_table: bool,
}

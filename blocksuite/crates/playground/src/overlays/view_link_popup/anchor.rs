//! Document anchors of inline links, references, and equations. An anchor names the same
//! characters while peers or a composition change the text around them.

use std::ops::Range;

use blocksuite_editor::overlays::{InlineAnchor, InlineContent};
use blocksuite_playground_doc::{
    read::RichText,
    session::{PageDocSession, SelectionSnapshot},
};
use y_octo::{AHashMap, Any};

use crate::PlaygroundView;

use super::{LinkPopupTarget, link_range_at, matching_link_subranges, reference_object_at};

/// The current offsets of the first and the last characters of `characters` in their block, and
/// whether each character is still present. For a deleted character, the offset is where the next
/// character now starts (or the end of the text).
pub(in crate::overlays) fn find_characters(
    page: &PageDocSession,
    characters: &SelectionSnapshot,
) -> Option<[(u64, bool); 2]> {
    let now = page.resolve_selection_snapshot(characters).ok()??;
    let (first, last) = (now.anchor.1, now.focus.1);
    let found = page
        .capture_selection_snapshot(&now.anchor.0, first, &now.focus.0, last)
        .ok()?;
    Some([
        (first, found.anchor == characters.anchor),
        (last, found.focus == characters.focus),
    ])
}

/// An anchored link or reference as the document has it now.
pub(in crate::overlays) struct AnchoredInline {
    pub(in crate::overlays) block_id: String,
    pub(in crate::overlays) text: RichText,
    /// The parts of the link that still have its URL, or the reference. Never empty.
    pub(in crate::overlays) spans: Vec<(usize, usize)>,
    pub(in crate::overlays) reference: Option<AHashMap<String, Any>>,
}

impl AnchoredInline {
    pub(in crate::overlays) fn range(&self) -> Range<usize> {
        self.spans[0].0..self.spans[self.spans.len() - 1].1
    }
}

impl PlaygroundView {
    /// Open the popup of `target` and anchor the target in the document. The offsets of a
    /// hover target count the painted text, and all others count the document.
    pub(crate) fn open_link_popup(
        &mut self,
        target: LinkPopupTarget,
        anchor_utf16: Option<usize>,
        from_hover: bool,
        now_ms: f64,
    ) {
        let anchor = self.anchor_popup_target(&target, from_hover);
        self.overlays
            .open_link_popup(target, anchor, anchor_utf16, from_hover, now_ms);
    }

    fn anchor_popup_target(
        &self,
        target: &LinkPopupTarget,
        from_hover: bool,
    ) -> Option<InlineAnchor> {
        let (block_id, range) = (target.block_id(), target.utf16_range());
        let (block_id, range) = match self.painted_composition().filter(|_| from_hover) {
            Some(composition) => composition.document_range(block_id, range)?,
            None => (block_id.to_owned(), range),
        };
        let page = self.page()?;
        let content = match target {
            LinkPopupTarget::Link { url, .. } => InlineContent::Link { url: url.clone() },
            LinkPopupTarget::Reference { page_id, .. } => {
                let text = page.read_editable_rich_text(&block_id).ok()?;
                InlineContent::Reference(reference_object_at(&text, range.start, page_id)?)
            }
        };
        let last = range.end.checked_sub(1)?;
        let characters = page
            .capture_selection_snapshot(&block_id, range.start as u64, &block_id, last as u64)
            .ok()?;
        Some(InlineAnchor {
            characters,
            content,
        })
    }

    /// Find the link or reference of `anchor`. `None` when it is gone, or when a peer gave it
    /// another destination.
    pub(in crate::overlays) fn find_inline(&self, anchor: &InlineAnchor) -> Option<AnchoredInline> {
        let page = self.page()?;
        let [(first, has_first), (last, has_last)] = find_characters(page, &anchor.characters)?;
        let (first, last) = (first as usize, last as usize);
        let block_id = anchor.characters.anchor_block_id.clone();
        let text = page.read_editable_rich_text(&block_id).ok()?;
        let (spans, reference) = match &anchor.content {
            InlineContent::Link { url } => {
                // A peer can type over or re-link the endpoints. At least one surviving endpoint
                // must still carry the same URL.
                let run = |at| link_range_at(&text, at).filter(|(_, _, found)| found == url);
                let first_run = has_first.then(|| run(first)).flatten();
                let last_run = has_last.then(|| run(last)).flatten();
                if first_run.is_none() && last_run.is_none() {
                    return None;
                }
                let start = first_run
                    .or_else(|| (!has_first).then(|| run(first)).flatten())
                    .map_or(first, |(start, ..)| start);
                let end = match last_run {
                    Some((_, end, _)) => end,
                    None if has_last => last + 1,
                    None => {
                        let end_at = last.checked_sub(1)?;
                        run(end_at).map_or(end_at + 1, |(_, end, _)| end)
                    }
                };
                (matching_link_subranges(&text, start, end, url), None)
            }
            InlineContent::Reference(expected) => {
                let Some(Any::String(page_id)) = expected.get("pageId").filter(|_| has_first)
                else {
                    return None;
                };
                let found = reference_object_at(&text, first, page_id)?;
                if ["type", "params"]
                    .iter()
                    .any(|key| found.get(*key) != expected.get(*key))
                {
                    return None;
                }
                (vec![(first, first + 1)], Some(found))
            }
        };
        (!spans.is_empty()).then_some(AnchoredInline {
            block_id,
            text,
            spans,
            reference,
        })
    }
}

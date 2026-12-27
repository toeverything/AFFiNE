//! Selection and format caches keyed by one document revision and one `FlowLayout` instance.

use blocksuite_playground_doc::read::TextAlign as BlockAlign;

use super::toolbar::{MarkState, SelectedBlockText};
use crate::{
    block_flow::{FlowLayout, FlowRect},
    editor_session::DocumentSelection,
};

/// Marks, shared alignment, single-block selected text, and Page text of a selection.
pub type FormatCacheValue = (
    MarkState,
    Option<BlockAlign>,
    Option<ui::SharedString>,
    Option<Vec<SelectedBlockText>>,
);

/// Identity key for caches derived from one document revision and one `FlowLayout` instance.
#[derive(Clone, Debug, Default)]
pub struct LayoutCacheKey {
    pub doc_rev: u64,
    pub layout: std::rc::Weak<FlowLayout>,
}

impl LayoutCacheKey {
    pub fn new(doc_rev: u64, layout: &std::rc::Rc<FlowLayout>) -> Self {
        Self {
            doc_rev,
            layout: std::rc::Rc::downgrade(layout),
        }
    }

    pub fn matches(&self, doc_rev: u64, layout: &std::rc::Rc<FlowLayout>) -> bool {
        self.doc_rev == doc_rev && std::ptr::eq(self.layout.as_ptr(), std::rc::Rc::as_ptr(layout))
    }
}

/// Marks, alignment, and optional single-block selected text of one editor selection at one revision.
#[derive(Clone, Debug)]
pub struct FormatCache {
    pub key: LayoutCacheKey,
    pub selection: DocumentSelection,
    pub value: Option<FormatCacheValue>,
}

/// Cached world-space visual selection rectangles for whole-block `block_selection`.
#[derive(Clone, Debug, Default)]
pub struct BlockSelectionRectsCache {
    pub key: LayoutCacheKey,
    pub selected_ids: Vec<String>,
    pub rects: Vec<FlowRect>,
    pub is_surface_ref: Vec<bool>,
}

/// Cached formatting metadata and world-space anchor for whole-block `block_selection`.
#[derive(Clone, Debug)]
pub struct BlockFormatCache {
    pub key: LayoutCacheKey,
    pub selected_ids: Vec<String>,
    pub value: Option<(FlowRect, MarkState, Option<BlockAlign>)>,
}

/// Cached world-space line boxes of the editor's text selection, before viewport and
/// code-scroll clipping, shared by selection painting and the formatting toolbar anchor.
#[derive(Clone, Debug)]
pub struct TextSelectionRectsCache {
    key: LayoutCacheKey,
    selection: DocumentSelection,
    rects: Vec<FlowRect>,
    bounds: Option<FlowRect>,
    /// Largest bottom edge among `rects[..=i]`. Present only while no top edge lies above
    /// an earlier one, which is what lets `visible` find its range by binary search.
    prefix_max_bottom: Option<Vec<f32>>,
}

impl TextSelectionRectsCache {
    pub fn new(key: LayoutCacheKey, selection: DocumentSelection, rects: Vec<FlowRect>) -> Self {
        let ordered = rects.iter().all(|r| !r.y.is_nan() && !r.h.is_nan())
            && rects.windows(2).all(|pair| pair[0].y <= pair[1].y);
        let prefix_max_bottom = ordered.then(|| {
            let mut max = f32::NEG_INFINITY;
            rects
                .iter()
                .map(|r| {
                    max = max.max(r.bottom());
                    max
                })
                .collect()
        });
        Self {
            key,
            selection,
            bounds: super::bounding_rect(&rects),
            rects,
            prefix_max_bottom,
        }
    }

    pub fn matches(
        &self,
        doc_rev: u64,
        layout: &std::rc::Rc<FlowLayout>,
        selection: &DocumentSelection,
    ) -> bool {
        self.key.matches(doc_rev, layout) && &self.selection == selection
    }

    /// Box around every line box, `None` for a selection that covers no text.
    pub fn bounds(&self) -> Option<FlowRect> {
        self.bounds
    }

    /// Line boxes that touch the world rows `top..=bottom`, in paint order. Nested blocks can
    /// end below a later box, so the search runs on the running bottom edge and every box in
    /// the range is still tested on its own.
    pub fn visible(&self, top: f32, bottom: f32) -> impl Iterator<Item = FlowRect> + '_ {
        let range = match &self.prefix_max_bottom {
            Some(prefix_max_bottom) if top <= bottom => {
                let end = self.rects.partition_point(|r| r.y <= bottom);
                prefix_max_bottom.partition_point(|&b| b < top).min(end)..end
            }
            _ => 0..self.rects.len(),
        };
        self.rects[range]
            .iter()
            .copied()
            .filter(move |r| !(r.bottom() < top || r.y > bottom))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_selection_cache_visible_matches_a_linear_scan_for_ordered_and_unordered_boxes() {
        let rect = |y: f32, h: f32| FlowRect::new(0.0, y, 10.0, h);
        let cases: Vec<(&str, Vec<FlowRect>, bool)> = vec![
            ("empty", vec![], true),
            (
                "lines",
                vec![rect(0.0, 20.0), rect(20.0, 20.0), rect(40.0, 20.0)],
                true,
            ),
            (
                "bidi boxes share one line",
                vec![rect(0.0, 20.0), rect(0.0, 20.0), rect(20.0, 20.0)],
                true,
            ),
            (
                "nested block ends below the next boxes",
                vec![
                    rect(0.0, 300.0),
                    rect(10.0, 20.0),
                    rect(30.0, 20.0),
                    rect(310.0, 20.0),
                ],
                true,
            ),
            (
                "a later box starts above an earlier one",
                vec![rect(100.0, 20.0), rect(40.0, 20.0), rect(120.0, 20.0)],
                false,
            ),
            ("not a number", vec![rect(f32::NAN, 20.0)], false),
        ];
        let edges = [
            -50.0,
            0.0,
            5.0,
            19.9,
            20.0,
            35.0,
            60.0,
            125.0,
            305.0,
            400.0,
            f32::NAN,
        ];
        for (label, rects, ordered) in cases {
            let cache = TextSelectionRectsCache::new(
                LayoutCacheKey::default(),
                DocumentSelection::caret(crate::editor_session::DocPoint::new("b", 0)),
                rects.clone(),
            );
            assert_eq!(
                cache.prefix_max_bottom.is_some(),
                ordered,
                "ordering of `{label}`"
            );
            assert_eq!(
                format!("{:?}", cache.bounds()),
                format!("{:?}", super::super::bounding_rect(&rects))
            );
            for top in edges {
                for bottom in edges {
                    let expected: Vec<FlowRect> = rects
                        .iter()
                        .copied()
                        .filter(|r| !(r.bottom() < top || r.y > bottom))
                        .collect();
                    let actual: Vec<FlowRect> = cache.visible(top, bottom).collect();
                    assert_eq!(
                        format!("{actual:?}"),
                        format!("{expected:?}"),
                        "`{label}` rows {top}..={bottom}"
                    );
                }
            }
        }
    }
}

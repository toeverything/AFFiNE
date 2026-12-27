use ui::TextSystem;

use crate::rich_text::GlyphInkSpan;

use super::{FlowBlock, FlowRect, Prim};

pub(super) struct NoteInkIndex {
    prefix_ink_bottom: Vec<f32>,
    suffix_ink_top: Vec<f32>,
}

impl NoteInkIndex {
    pub(super) fn from_blocks(blocks: &[FlowBlock], text_system: &TextSystem) -> Option<Self> {
        let mut glyphs = GlyphInkSpan::for_transformed_text(text_system);
        let mut prefix_ink_bottom = Vec::with_capacity(blocks.len());
        let mut suffix_ink_top = Vec::with_capacity(blocks.len());
        let mut prefix = f32::NEG_INFINITY;
        for block in blocks {
            let (top, bottom) = block_ink_y_span(block, &mut glyphs)?;
            if !top.is_finite() || !bottom.is_finite() || top > bottom {
                return None;
            }
            prefix = prefix.max(bottom);
            prefix_ink_bottom.push(prefix);
            suffix_ink_top.push(top);
        }
        let mut suffix = f32::INFINITY;
        for top in suffix_ink_top.iter_mut().rev() {
            suffix = suffix.min(*top);
            *top = suffix;
        }
        Some(Self {
            prefix_ink_bottom,
            suffix_ink_top,
        })
    }

    pub(super) fn slice<'a>(
        &self,
        blocks: &'a [FlowBlock],
        top: f32,
        bottom: f32,
    ) -> &'a [FlowBlock] {
        if self.prefix_ink_bottom.len() != blocks.len() {
            return blocks;
        }
        let start = self.prefix_ink_bottom.partition_point(|&edge| edge < top);
        let end = self.suffix_ink_top.partition_point(|&edge| edge <= bottom);
        blocks.get(start..end).unwrap_or_default()
    }
}

fn block_ink_y_span(block: &FlowBlock, glyphs: &mut GlyphInkSpan<'_, true>) -> Option<(f32, f32)> {
    let body = &block.body;
    let mut span = rect_span(block.rect(), 0.0)?;
    let text_span = |x: f32, y: f32, (top, bottom): (f32, f32)| {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if (top, bottom) == (f32::INFINITY, f32::NEG_INFINITY) {
            return Some((0.0, 0.0));
        }
        let top = y + top;
        let bottom = y + bottom;
        (top.is_finite() && bottom.is_finite() && top <= bottom).then_some((top, bottom))
    };
    if body.prims.is_empty() {
        if let Some(text) = &body.text {
            let (top, bottom) = text_span(text.x, text.y, text.layout.ink_extent(glyphs))?;
            let top = block.y + top;
            let bottom = block.y + bottom;
            if !top.is_finite() || !bottom.is_finite() {
                return None;
            }
            span = (span.0.min(top), span.1.max(bottom));
        }
        return Some(span);
    }
    for prim in &body.prims {
        let (top, bottom) = match prim {
            Prim::Text { x, y, layout, clip } => match clip {
                Some(rect) => rect_span(*rect, 0.0),
                None => text_span(*x, *y, layout.ink_extent(glyphs)),
            },
            Prim::Rich { x, y, layout, clip } => match clip {
                Some(rect) => rect_span(*rect, 0.0),
                None => text_span(*x, *y, layout.ink_extent(glyphs)),
            },
            Prim::Quad { rect, border, .. } => rect_span(*rect, f32::from(border.is_some())),
            // The rotating chevron and icon sprites stay inside their circumcircle.
            Prim::Chevron { rect, .. } | Prim::Icon { rect, .. } => {
                rect_span(*rect, rect.w.hypot(rect.h) * 0.5)
            }
            Prim::Image { rect, clip, .. } => rect_span(clip.unwrap_or(*rect), 0.0),
            Prim::DotGrid { rect, .. } => rect_span(*rect, 0.0),
            Prim::CodeLine { clip, .. } => rect_span(*clip, 0.0),
            // A nested rotation can enlarge a local mask when the renderer maps it
            // to the axes of the child. Audio also draws from state outside the layout.
            Prim::Surface { .. }
            | Prim::ScaledNote(_)
            | Prim::ScaledEdgelessText(_)
            | Prim::AudioBody(_) => None,
        }?;
        // Text extents are relative to the block, like primitive clips.
        let top = block.y + top;
        let bottom = block.y + bottom;
        if !top.is_finite() || !bottom.is_finite() {
            return None;
        }
        span = (span.0.min(top), span.1.max(bottom));
    }
    Some(span)
}

fn rect_span(rect: FlowRect, margin: f32) -> Option<(f32, f32)> {
    let top = rect.y - margin;
    let bottom = rect.bottom() + margin;
    ([rect.x, rect.right(), top, bottom]
        .into_iter()
        .all(f32::is_finite)
        && rect.w >= 0.0
        && rect.h >= 0.0)
        .then_some((top, bottom))
}

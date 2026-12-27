use std::collections::HashMap;
use std::ops::Range;

use ui::{
    App, BorderStyle, Bounds, ContentMask, Corners, Edges, Pixels, ScaledPixels, TextSystem,
    TransformationMatrix, Window, point, px, size,
};

use crate::block_flow::{AudioPlaybackPaint, BlockPaint, FlowBlock, FlowLayout};
use crate::theme::Palette;

use super::{
    NOTE_CARD_PADDING, NOTE_ORDER_BADGE_GAP, NOTE_ORDER_BADGE_SIZE, PaintNote, WorldRect,
    overlays::EditingOverlay,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_note_item(
    note: &PaintNote,
    cull_world: WorldRect,
    camera_zoom: f32,
    capturing: bool,
    editing_page_note_id: Option<&str>,
    palette: &Palette,
    editing_overlay: Option<&EditingOverlay>,
    active_note_id: Option<&str>,
    active_note_hover: Option<&(String, String, Option<(String, String)>, Range<u64>)>,
    audio_paints: Option<&HashMap<String, AudioPlaybackPaint>>,
    window: &mut Window,
    cx: &mut App,
) {
    let card = note.card_rect(editing_page_note_id == Some(note.id.as_str()));
    if !card.intersects(cull_world) {
        return;
    }
    note.paint_card(card, window);
    // Compact Page reading-order badge, rendered ONLY when this Page Note is selected.
    if !capturing && let Some(ref badge_inline) = note.page_order_badge {
        let inv_zoom = 1.0 / camera_zoom.max(0.1);
        let badge_box = NOTE_ORDER_BADGE_SIZE;
        let header_y = card.y - (badge_box + NOTE_ORDER_BADGE_GAP) * inv_zoom;
        let hdr_xform = TransformationMatrix::unit()
            .translate(point(ScaledPixels(card.x), ScaledPixels(header_y)))
            .scale(size(inv_zoom, inv_zoom))
            .translate(point(ScaledPixels(-card.x), ScaledPixels(-header_y)));
        window.with_paint_transformation(hdr_xform, |window| {
            window.paint_quad(ui::quad(
                Bounds::new(
                    point(px(card.x), px(header_y)),
                    size(px(badge_box), px(badge_box)),
                ),
                Corners::all(px(6.0)),
                palette.panel,
                Edges::all(px(1.0)),
                palette.border,
                BorderStyle::Solid,
            ));
            window.paint_quad(
                ui::fill(
                    Bounds::new(
                        point(px(card.x + 3.0), px(header_y + 3.0)),
                        size(px(18.0), px(18.0)),
                    ),
                    palette.brand.opacity(0.16),
                )
                .corner_radii(px(4.0)),
            );
            badge_inline.paint(point(px(card.x + 3.0), px(header_y + 3.0)), window, cx);
        });
    }

    let scale_transform = TransformationMatrix::unit()
        .translate(point(ScaledPixels(note.rect.x), ScaledPixels(note.rect.y)))
        .scale(size(note.scale, note.scale))
        .translate(point(
            ScaledPixels(-note.rect.x),
            ScaledPixels(-note.rect.y),
        ));
    let inner_bounds = Bounds::new(
        point(
            px(note.rect.x + NOTE_CARD_PADDING),
            px(note.rect.y + NOTE_CARD_PADDING),
        ),
        size(
            px((note.rect.w / note.scale - 2.0 * NOTE_CARD_PADDING).max(0.0)),
            px((note.rect.h / note.scale - 2.0 * NOTE_CARD_PADDING).max(0.0)),
        ),
    );
    window.with_paint_transformation(scale_transform, |window| {
        window.with_local_paint_mask(
            ContentMask {
                bounds: inner_bounds,
            },
            |window| {
                let active_sel = match editing_overlay {
                    Some(EditingOverlay {
                        id,
                        is_note: true,
                        text_selections,
                        ..
                    }) if id == &note.id => Some(text_selections),
                    _ => None,
                };
                let note_hover = active_note_id
                    .filter(|id| *id == note.id)
                    .and(active_note_hover)
                    .filter(|(h_note, _, _, _)| h_note == &note.id);
                let blocks = if capturing {
                    &note.layout.blocks[..]
                } else {
                    visible_blocks(
                        &note.layout,
                        window.content_mask().bounds,
                        inner_bounds,
                        window.paint_transformation(),
                        window.scale_factor(),
                        cx.text_system(),
                    )
                };
                for block in blocks {
                    let origin = point(
                        px(note.rect.x + NOTE_CARD_PADDING + block.x),
                        px(note.rect.y + NOTE_CARD_PADDING + block.y),
                    );
                    let mut bp = BlockPaint::default();
                    bp.audio = audio_paints.and_then(|m| m.get(&block.block_id)).cloned();
                    if let Some(sels) = active_sel {
                        bp.text_selection = sels.get(&block.block_id).cloned();
                    }
                    if let Some((_, h_block, h_cell, h_range)) = note_hover
                        && h_block == &block.block_id
                    {
                        if let Some((row_id, col_id)) = h_cell {
                            bp.hovered_table_cell =
                                Some((row_id.clone(), col_id.clone(), h_range.clone()));
                        } else {
                            bp.hovered_link = Some(h_range.clone());
                        }
                    }
                    block.body.paint(origin, &bp, window, cx);
                }
                if let Some(EditingOverlay {
                    id,
                    is_note: true,
                    sel_rects,
                    caret,
                    ..
                }) = editing_overlay
                    && id == &note.id
                {
                    for sr in sel_rects {
                        let sb = Bounds::new(
                            point(
                                px(note.rect.x + NOTE_CARD_PADDING + sr.x),
                                px(note.rect.y + NOTE_CARD_PADDING + sr.y),
                            ),
                            size(px(sr.w), px(sr.h)),
                        );
                        window.paint_quad(ui::fill(sb, palette.brand.opacity(0.22)));
                    }
                    if let Some(caret) = caret {
                        let cb = Bounds::new(
                            point(
                                px(note.rect.x + NOTE_CARD_PADDING + caret.x),
                                px(note.rect.y + NOTE_CARD_PADDING + caret.y),
                            ),
                            size(px(caret.w.max(2.0)), px(caret.h.max(16.0))),
                        );
                        window.paint_quad(ui::fill(cb, palette.brand));
                    }
                }
            },
        );
    });
}

pub(super) fn visible_blocks<'a>(
    layout: &'a FlowLayout,
    viewport: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    transform: TransformationMatrix,
    device_scale: f32,
    text_system: &TextSystem,
) -> &'a [FlowBlock] {
    // A browser fallback glyph can use a font other than the one that supplies the font box.
    if cfg!(target_family = "wasm") {
        return &layout.blocks;
    }
    match visible_y_range(viewport, inner, transform, device_scale) {
        Some((top, bottom)) => layout.note_blocks_intersecting_y(top, bottom, text_system),
        None => &layout.blocks,
    }
}

fn visible_y_range(
    viewport: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    transform: TransformationMatrix,
    device_scale: f32,
) -> Option<(f32, f32)> {
    let [[sx, skew_x], [skew_y, sy]] = transform.rotation_scale;
    let [tx, ty] = transform.translation;
    let determinant = sx * sy;
    if skew_x != 0.0
        || skew_y != 0.0
        || sx <= 0.0
        || sy <= 0.0
        || !(determinant.is_finite() && determinant > 1e-12)
        || !tx.is_finite()
        || !ty.is_finite()
        || !(device_scale.is_finite() && device_scale > 0.0)
    {
        return None;
    }

    let origin = f32::from(inner.origin.y);
    let height = f32::from(inner.size.height);
    let screen_top = f32::from(viewport.origin.y);
    let screen_bottom = f32::from(viewport.bottom());
    // Include device pixel rounding and rounding in the transform at large coordinates.
    let screen_margin = 2.0 / device_scale
        + 8.0 * f32::EPSILON * (screen_top.abs().max(screen_bottom.abs()) + ty.abs());
    let top = (screen_top - screen_margin - ty) / sy - origin;
    let bottom = (screen_bottom + screen_margin - ty) / sy - origin;
    // The renderer rounds out and pads each glyph tile in raster pixels. At the smallest
    // raster scale (one quarter), two pixels can cover eight local device pixels.
    let paint_margin = 8.0 / device_scale + 8.0 * f32::EPSILON * (origin.abs() + height);
    if ![top, bottom, height, paint_margin]
        .into_iter()
        .all(f32::is_finite)
        || height < 0.0
        || screen_top >= screen_bottom
    {
        return None;
    }
    if height == 0.0 || bottom < 0.0 || top > height {
        return Some((1.0, 0.0));
    }
    let top = top.max(0.0) - paint_margin;
    let bottom = bottom.min(height) + paint_margin;
    (top.is_finite() && bottom.is_finite()).then_some((top, bottom))
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    #[cfg(not(target_family = "wasm"))]
    use ui::ScaledPixels;
    use ui::{point, px, size};

    use super::*;
    use crate::block_flow::BlockBody;
    #[cfg(not(target_family = "wasm"))]
    use crate::edgeless::{EdgelessCamera, NOTE_CARD_PADDING};

    fn visible_blocks(
        layout: &FlowLayout,
        viewport: Bounds<Pixels>,
        inner: Bounds<Pixels>,
        transform: TransformationMatrix,
        device_scale: f32,
    ) -> &[FlowBlock] {
        let text_system = TextSystem::new(Arc::new(ui::NoopTextSystem));
        super::visible_blocks(
            layout,
            viewport,
            inner,
            transform,
            device_scale,
            &text_system,
        )
    }

    fn bounds(y: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(30.0), px(y)), size(px(800.0), px(h)))
    }

    fn layout(count: usize) -> FlowLayout {
        let body = Rc::new(BlockBody::test_paragraph(300.0, 18.0));
        FlowLayout {
            width: 300.0,
            height: count as f32 * 20.0,
            direction: ui::Direction::Ltr,
            stats: Default::default(),
            lookup: Default::default(),
            blocks: (0..count)
                .map(|i| FlowBlock {
                    block_id: i.to_string(),
                    is_title_block: false,
                    x: 0.0,
                    y: i as f32 * 20.0,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: body.clone(),
                })
                .collect(),
        }
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn note_body_slice_matches_visible_blocks_in_draw_order_at_each_scale() {
        let layout = layout(1000);
        let note_y = -60.0;
        let body_y = note_y + NOTE_CARD_PADDING;
        let inner = bounds(body_y, layout.height);
        let view_y = 80.0;
        // The first and last visible blocks are both partly visible.
        let (first_y, last_y) = (4013.0, 4072.0);
        for (note_scale, zoom) in [(1.0, 1.0), (0.5, 4.0), (2.0, 0.25)] {
            let pan = note_y + note_scale * (NOTE_CARD_PADDING + first_y);
            let camera = EdgelessCamera::new(0.0, pan, zoom);
            let note_transform = TransformationMatrix::unit()
                .translate(point(ScaledPixels(0.0), ScaledPixels(note_y)))
                .scale(size(note_scale, note_scale))
                .translate(point(ScaledPixels(0.0), ScaledPixels(-note_y)));
            let transform = camera
                .to_transformation_matrix(point(px(30.0), px(view_y)))
                .compose(note_transform);
            let viewport = bounds(view_y, (last_y - first_y) * note_scale * zoom);
            let blocks = visible_blocks(&layout, viewport, inner, transform, 2.0);
            assert!(blocks.len() < 24, "{} candidates", blocks.len());
            let visible: Vec<_> = blocks
                .iter()
                .filter(|block| block.rect().bottom() >= first_y && block.y <= last_y)
                .map(|block| block.block_id.as_str())
                .collect();
            assert_eq!(visible, ["200", "201", "202", "203"]);
        }
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn note_body_slice_respects_the_inner_mask_and_empty_viewports() {
        let layout = layout(1000);
        let inner = bounds(24.0, 100.0);
        let transform = TransformationMatrix::unit();
        let blocks = visible_blocks(&layout, bounds(-10.0, 780.0), inner, transform, 1.0);
        assert_eq!(blocks.len(), 6);
        for viewport in [bounds(-200.0, 100.0), bounds(200.0, 100.0)] {
            assert!(visible_blocks(&layout, viewport, inner, transform, 1.0).is_empty());
        }
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn note_body_range_preserves_edges_at_large_coordinates_and_rejects_invalid_dpr() {
        let layout = layout(1000);
        let unshifted = TransformationMatrix::unit();
        let inner = bounds(1_000_000.0, layout.height);
        let viewport = bounds(1_004_013.0, 59.0);
        for dpr in [0.0, f32::NAN] {
            assert_eq!(
                visible_blocks(&layout, viewport, inner, unshifted, dpr).len(),
                1000
            );
        }
        let blocks = visible_blocks(&layout, viewport, inner, unshifted, 2.0);
        assert!(blocks.iter().any(|block| block.block_id == "200"));
        assert!(blocks.iter().any(|block| block.block_id == "203"));
        assert!(blocks.len() < 24);
        let empty = bounds(1_004_013.0, 0.0);
        assert!(visible_blocks(&layout, viewport, empty, unshifted, 2.0).is_empty());
    }

    #[test]
    #[cfg(target_family = "wasm")]
    fn note_body_keeps_the_full_layout_on_web() {
        let layout = layout(1000);
        let blocks = visible_blocks(
            &layout,
            bounds(150.0, 20.0),
            bounds(24.0, 100.0),
            TransformationMatrix::unit(),
            1.0,
        );
        assert!(std::ptr::eq(blocks, layout.blocks.as_slice()));
    }

    #[test]
    fn note_body_slice_keeps_the_full_layout_for_degenerate_geometry() {
        let layout = layout(1000);
        let inner = bounds(24.0, layout.height);
        let viewport = bounds(500.0, 100.0);
        for scale in [0.0, -1.0, 1e-9, f32::NAN, f32::INFINITY] {
            let transform = TransformationMatrix::unit().scale(size(scale, scale));
            assert_eq!(
                visible_blocks(&layout, viewport, inner, transform, 1.0).len(),
                1000
            );
        }
        let transform = TransformationMatrix {
            rotation_scale: [[1.0, 0.2], [0.0, 1.0]],
            ..TransformationMatrix::unit()
        };
        assert_eq!(
            visible_blocks(&layout, viewport, inner, transform, 1.0).len(),
            1000
        );
        assert_eq!(
            visible_blocks(
                &layout,
                bounds(f32::NAN, 100.0),
                inner,
                TransformationMatrix::unit(),
                1.0,
            )
            .len(),
            1000,
        );
        let short = self::layout(8);
        assert_eq!(
            visible_blocks(&short, viewport, inner, TransformationMatrix::unit(), 1.0).len(),
            8
        );
    }
}

use ui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, ScaledPixels, TransformationMatrix, Window,
    point, px, size,
};

use std::collections::HashMap;

use crate::block_flow::{AudioPlaybackPaint, BlockPaint};

use super::PaintSurfaceBlock;
use super::{
    EdgelessCanvasState, NOTE_CARD_PADDING, PaintItem, PaintNote, PreparedEdgelessScene, WorldRect,
    world_rect,
};

impl EdgelessCanvasState {
    /// Active Note background padding in unscaled world units.
    pub const ACTIVE_NOTE_EXTRA_PADDING: f32 = 20.0;
}

impl PaintNote {
    pub(super) fn card_rect(&self, active: bool) -> WorldRect {
        if active {
            self.rect
                .dilate(EdgelessCanvasState::ACTIVE_NOTE_EXTRA_PADDING * self.scale)
        } else {
            self.rect
        }
    }

    pub(super) fn paint_card(&self, rect: WorldRect, window: &mut Window) {
        let bounds = Bounds::new(point(px(rect.x), px(rect.y)), size(px(rect.w), px(rect.h)));
        let corners = Corners::all(px(self.border_radius));
        if !self.shadows.is_empty() {
            window.paint_drop_shadows(bounds, corners, &self.shadows);
        }
        let (style, width) = self.border.unwrap_or((BorderStyle::Solid, 0.0));
        window.paint_quad(ui::quad(
            bounds,
            corners,
            self.fill,
            Edges::all(px(width)),
            self.border_color,
            style,
        ));
    }
}

impl PaintSurfaceBlock {
    /// Paint the content top-aligned and clipped to the block frame, rotated about its center,
    /// with the caption below the frame.
    pub(super) fn paint(
        &self,
        audio_paints: Option<&HashMap<String, AudioPlaybackPaint>>,
        window: &mut Window,
        cx: &mut ui::App,
    ) {
        let (x, y) = self.rect.center();
        let transform = TransformationMatrix::unit()
            .translate(point(ScaledPixels(x), ScaledPixels(y)))
            .rotate(ui::radians(self.rotate_deg.to_radians()))
            .translate(point(ScaledPixels(-x), ScaledPixels(-y)))
            .compose(
                TransformationMatrix::unit()
                    .translate(point(ScaledPixels(self.rect.x), ScaledPixels(self.rect.y)))
                    .scale(size(self.scale, self.scale))
                    .translate(point(
                        ScaledPixels(-self.rect.x),
                        ScaledPixels(-self.rect.y),
                    )),
            );
        let clip = Bounds::new(
            point(px(self.rect.x), px(self.rect.y)),
            size(
                px((self.rect.w / self.scale).max(1.0)),
                px((self.rect.h / self.scale).max(1.0)),
            ),
        );
        window.with_paint_transformation(transform, |window| {
            let (inset_x, inset_y) = if let Some(card) = &self.synced_doc {
                window.paint_quad(ui::quad(
                    clip,
                    Corners::all(px(8.0)),
                    card.background,
                    Edges::all(px(1.0)),
                    card.border,
                    BorderStyle::Solid,
                ));
                (
                    super::SyncedDocCard::BODY_PADDING,
                    if card.folded {
                        f32::from(clip.size.height)
                    } else {
                        super::EMBED_SYNCED_HEADER_HEIGHT
                    },
                )
            } else {
                (0.0, 0.0)
            };
            if inset_y < f32::from(clip.size.height) {
                window.with_local_paint_mask(ContentMask { bounds: clip }, |window| {
                    for block in &self.layout.blocks {
                        let mut bp = BlockPaint::default();
                        bp.audio = audio_paints.and_then(|m| m.get(&block.block_id)).cloned();
                        block.body.paint_content(
                            point(
                                px(self.rect.x + inset_x + block.x),
                                px(self.rect.y + inset_y),
                            ),
                            bp,
                            window,
                            cx,
                        );
                    }
                });
            }
            for block in &self.layout.blocks {
                let Some(dy) = super::canvas_caption_shift(block, self.rect.h, self.scale) else {
                    continue;
                };
                block.body.paint_caption(
                    point(px(self.rect.x + block.x), px(self.rect.y + block.y + dy)),
                    BlockPaint::default(),
                    window,
                    cx,
                );
            }
        });
    }
}

impl PreparedEdgelessScene {
    /// Paint the frame contents in scene order under the caller's preview transform and clip.
    pub fn paint_frame_contents(
        &self,
        viewport: Bounds<ui::Pixels>,
        window: &mut Window,
        cx: &mut ui::App,
    ) {
        let visible = world_rect(viewport);
        for item in self.order.iter().copied() {
            let (rect, scale, degrees, layout, padding) = match item {
                PaintItem::Note(i) => {
                    let note = &self.notes[i];
                    if !note.rect.intersects(visible) {
                        continue;
                    }
                    note.paint_card(note.rect, window);
                    (note.rect, note.scale, 0.0, &note.layout, NOTE_CARD_PADDING)
                }
                PaintItem::Text(i) => {
                    let text = &self.texts[i];
                    if !text.world_aabb.intersects(visible) {
                        continue;
                    }
                    (text.rect, text.scale, text.rotate_deg, &text.layout, 0.0)
                }
                PaintItem::Surface(layer, index) => {
                    self.surfaces[layer].paint_item(index, viewport, None, None, None, window, cx);
                    continue;
                }
                PaintItem::SurfaceBlock(i) => {
                    let block = &self.surface_blocks[i];
                    if block.world_aabb.intersects(visible) {
                        block.paint(None, window, cx);
                    }
                    continue;
                }
                PaintItem::Frame(_) => continue,
            };
            let scale_from_origin = TransformationMatrix::unit()
                .translate(point(ScaledPixels(rect.x), ScaledPixels(rect.y)))
                .scale(size(scale, scale))
                .translate(point(ScaledPixels(-rect.x), ScaledPixels(-rect.y)));
            let (x, y) = rect.center();
            let transform = TransformationMatrix::unit()
                .translate(point(ScaledPixels(x), ScaledPixels(y)))
                .rotate(ui::radians(degrees.to_radians()))
                .translate(point(ScaledPixels(-x), ScaledPixels(-y)))
                .compose(scale_from_origin);
            let origin = point(px(rect.x + padding), px(rect.y + padding));
            window.with_paint_transformation(transform, |window| {
                let mut paint = |window: &mut Window| {
                    for block in &layout.blocks {
                        block.body.paint_content(
                            origin + point(px(block.x), px(block.y)),
                            BlockPaint::default(),
                            window,
                            cx,
                        );
                    }
                };
                if padding > 0.0 {
                    let bounds = Bounds::new(
                        origin,
                        size(
                            px((rect.w / scale - 2.0 * padding).max(0.0)),
                            px((rect.h / scale - 2.0 * padding).max(0.0)),
                        ),
                    );
                    window.with_local_paint_mask(ContentMask { bounds }, paint);
                } else {
                    paint(window);
                }
            });
        }
    }
}

pub(super) fn paint_dragged_mindmap_node(
    surfaces: &[crate::surface::SurfaceLayout],
    order: &[PaintItem],
    drag: &super::MindmapDragPaint,
    mut viewport: Bounds<ui::Pixels>,
    window: &mut Window,
    cx: &mut ui::App,
) {
    if let Some((layer, index)) = order.iter().find_map(|item| match *item {
        PaintItem::Surface(layer, index) if surfaces[layer].item_id(index) == drag.source => {
            Some((layer, index))
        }
        _ => None,
    }) {
        let (dx, dy) = drag.delta;
        viewport.origin -= point(px(dx), px(dy));
        let transform =
            TransformationMatrix::unit().translate(point(ScaledPixels(dx), ScaledPixels(dy)));
        window.with_element_opacity(Some(0.3), |window| {
            window.with_paint_transformation(transform, |window| {
                surfaces[layer].paint_item(index, viewport, None, None, None, window, cx);
            });
        });
    }
}

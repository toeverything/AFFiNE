use std::sync::Arc;

use blocksuite_playground_doc::read::RichText;
use ui::{App, Bounds, Corners, Hsla, Pixels, Point, TransformationMatrix, Window, point, px};

use crate::{
    database::frozen_table_area, scroll::snap_device_pixel, surface::paint_surface_transformed,
    theme::IconPaint,
};

use super::{
    BlockBody, BlockPaint, CAPTION_GAP, FlowKind, FlowRect, FlowText, FlowTextLayout, Prim,
    paint_quad,
};

/// Paint a disclosure chevron: `progress` runs from `0.0` (collapsed, pointing right) to
/// `1.0` (expanded, pointing down); in between the collapsed glyph turns.
pub fn paint_chevron(
    bounds: Bounds<Pixels>,
    progress: f32,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    if progress <= 0.0 {
        IconPaint::named("ToggleRightIcon").paint(bounds, color, window, cx);
    } else if progress >= 1.0 {
        IconPaint::named("ToggleDownIcon").paint(bounds, color, window, cx);
    } else {
        IconPaint::named("ToggleRightIcon").paint_rotated(
            bounds,
            color,
            progress * std::f32::consts::FRAC_PI_2,
            window,
            cx,
        );
    }
}

impl BlockBody {
    /// Local box `(x, y, w, h)` of the rendered image card (above any caption) on an
    /// `affine:image` block.
    pub fn image_box(&self) -> Option<FlowRect> {
        if !matches!(self.kind, FlowKind::Image) {
            return None;
        }
        match self.prims.first()? {
            Prim::Image { rect, .. } | Prim::Quad { rect, .. } => Some(*rect),
            _ => None,
        }
    }

    /// True when this `affine:image` block rendered a decoded [`super::ImageSlot::Ready`] bitmap
    /// (as opposed to a `Loading` or `Unavailable` fallback card) and is therefore resizable.
    pub fn is_resizable_image(&self) -> bool {
        matches!(self.kind, FlowKind::Image)
            && matches!(self.prims.first(), Some(Prim::Image { .. }))
    }

    /// The block's own disclosure chevron, as its box relative to the block and whether it
    /// shows the collapsed state. A toggle list always has one, a heading only while it
    /// is collapsed.
    pub fn chevron(&self) -> Option<(FlowRect, bool)> {
        self.prims.iter().find_map(|prim| match prim {
            Prim::Chevron {
                rect, collapsed, ..
            } => Some((*rect, *collapsed)),
            _ => None,
        })
    }

    pub(crate) fn paint(
        &self,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scale = window.scale_factor();
        if let Some(scroll_cfg) = self.code_scroll
            && matches!(self.kind, FlowKind::Table | FlowKind::Database)
        {
            let scroll = snap_device_pixel(state.code_scroll_x.clamp(0.0, scroll_cfg.max_x), scale);
            let shifted = point(origin.x - px(scroll), origin.y);
            let bounds = scroll_cfg.area.bounds(origin);
            if self.kind == FlowKind::Table {
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    self.paint_table(shifted, state, window, cx);
                });
            } else {
                let split_y = scroll_cfg.area.y;
                // Two passes over the prims in place: the fixed ones, then the scrolled ones.
                let sticky = self.sticky_prim_ranges();
                let fixed = |idx: usize, prim: &Prim| {
                    idx == 0
                        || prim_top_y(prim) < split_y
                        || sticky.iter().any(|range| range.contains(&idx))
                };
                let prims = || self.prims.iter().enumerate();
                for (_, prim) in prims().filter(|(idx, prim)| fixed(*idx, prim)) {
                    self.paint_single_prim(prim, origin, state, window, cx);
                }
                if let Some(frozen) = frozen_table_area(scroll_cfg.area) {
                    window.with_local_paint_mask(
                        ui::ContentMask {
                            bounds: frozen.bounds(origin),
                        },
                        |window| {
                            for (_, prim) in prims().filter(|(idx, prim)| !fixed(*idx, prim)) {
                                self.paint_single_prim(prim, origin, state, window, cx);
                            }
                        },
                    );
                }
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    for (_, prim) in prims().filter(|(idx, prim)| !fixed(*idx, prim)) {
                        self.paint_single_prim(prim, shifted, state, window, cx);
                    }
                });
            }
            return;
        }
        if self.kind == FlowKind::Table {
            self.paint_table(origin, state, window, cx);
        } else {
            self.paint_prims(origin, state, window, cx);
        }
    }

    /// Paint the rows of a table that can draw into the content mask, in their order.
    /// Under a paint transformation every row paints, as the renderer's own glyph cull
    /// does, and so it does below one device pixel per pixel, where the device pixel
    /// snapping of boxes and masks can move an edge further than the reach allows for.
    fn paint_table(
        &self,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let band = (window.scale_factor() >= 1.0
            && window.paint_transformation() == TransformationMatrix::unit())
        .then(|| {
            let mask = window.content_mask().bounds;
            let top = f32::from(mask.origin.y - origin.y);
            (top, top + f32::from(mask.size.height))
        });
        self.paint_table_band(band, origin, state, window, cx);
    }

    /// Paint the table rows that [`Self::table_prims`] gives for `band`.
    pub(in crate::block_flow) fn paint_table_band(
        &self,
        band: Option<(f32, f32)>,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((row_id, col_id, range)) = state.hovered_table_cell.as_ref()
            && self.prims.len() == 2 * self.table_cells.len()
        {
            let cells = match band {
                Some((top, bottom)) => self.table_cells.in_band(top, bottom),
                None => 0..self.table_cells.len(),
            };
            for idx in cells {
                let cell = &self.table_cells[idx];
                self.paint_single_prim(&self.prims[2 * idx], origin, state, window, cx);
                let hovered =
                    (*row_id == cell.row_id && *col_id == cell.column_id).then_some(range);
                if let Prim::Rich { x, y, layout, clip } = &self.prims[2 * idx + 1] {
                    let text_origin = point(origin.x + px(*x), origin.y + px(*y));
                    layout.paint_block_at(
                        text_origin,
                        clip.map(|clip| clip.bounds(origin)),
                        hovered,
                        None,
                        state.block_selected,
                        state.focused_comment.as_deref(),
                        window,
                        cx,
                    );
                } else {
                    self.paint_single_prim(&self.prims[2 * idx + 1], origin, state, window, cx);
                }
            }
            return;
        }
        for prim in self.table_prims(band) {
            self.paint_single_prim(prim, origin, state, window, cx);
        }
    }

    /// The prims of the table rows that can draw into the block-local band `top..bottom`:
    /// every prim without a band, or when the prims are not one cell box and one text per
    /// cell (an empty table has only its placeholder box).
    pub(in crate::block_flow) fn table_prims(&self, band: Option<(f32, f32)>) -> &[Prim] {
        match band {
            Some((top, bottom)) if self.prims.len() == 2 * self.table_cells.len() => {
                let cells = self.table_cells.in_band(top, bottom);
                &self.prims[2 * cells.start..2 * cells.end]
            }
            _ => &self.prims,
        }
    }

    /// Paint everything but the caption slot, so a canvas block can clip its content to its
    /// frame and place the caption with [`Self::paint_caption`].
    pub fn paint_content(
        &self,
        origin: Point<Pixels>,
        state: BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.prims.is_empty() {
            if let Some(text) = &self.text {
                self.paint_flow_text(text, origin, &state, window, cx);
            }
            return;
        }
        let content = self
            .prims
            .len()
            .saturating_sub(usize::from(self.caption_slot.is_some()));
        for prim in self.prims.iter().take(content) {
            self.paint_single_prim(prim, origin, &state, window, cx);
        }
    }

    /// Paint only the caption slot text (the last prim `push_caption` adds).
    pub(crate) fn paint_caption(
        &self,
        origin: Point<Pixels>,
        state: BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.caption_slot.is_some()
            && let Some(prim) = self.prims.last()
        {
            self.paint_single_prim(prim, origin, &state, window, cx);
        }
    }

    /// Height of the block content above its caption slot.
    pub fn content_height(&self) -> f32 {
        self.caption_slot
            .as_ref()
            .map_or(self.height, |slot| slot.rect.y - CAPTION_GAP)
    }

    fn paint_prims(
        &self,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.prims.is_empty() {
            if let Some(text) = &self.text {
                self.paint_flow_text(text, origin, state, window, cx);
            }
            return;
        }
        for prim in &self.prims {
            self.paint_single_prim(prim, origin, state, window, cx);
        }
    }

    fn paint_flow_text(
        &self,
        text: &FlowText,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text_origin = point(origin.x + px(text.x), origin.y + px(text.y));
        match &text.layout {
            FlowTextLayout::Rich(layout) => layout.paint_block_at(
                text_origin,
                None,
                state.hovered_link.as_ref(),
                state.text_selection.as_ref(),
                state.block_selected,
                state.focused_comment.as_deref(),
                window,
                cx,
            ),
            FlowTextLayout::Plain(layout) => layout.paint(text_origin, window, cx),
        }
    }

    fn paint_single_prim(
        &self,
        prim: &Prim,
        origin: Point<Pixels>,
        state: &BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        match prim {
            Prim::CodeLine { x, y, layout, clip } => {
                let scale = window.scale_factor();
                let scroll = self.code_scroll.map_or(0.0, |c| {
                    snap_device_pixel(state.code_scroll_x.clamp(0.0, c.max_x), scale)
                });
                let text_origin = point(origin.x + px(*x - scroll), origin.y + px(*y));
                window.with_local_paint_mask(
                    ui::ContentMask {
                        bounds: clip.bounds(origin),
                    },
                    |window| layout.paint(text_origin, window, cx),
                );
            }
            Prim::Chevron {
                rect,
                collapsed,
                color,
            } => paint_chevron(
                rect.bounds(origin),
                state.chevron.unwrap_or(if *collapsed { 0.0 } else { 1.0 }),
                *color,
                window,
                cx,
            ),
            Prim::Quad {
                rect,
                fill,
                border,
                radius,
                dashed,
            } => paint_quad(
                window,
                rect.bounds(origin),
                *radius,
                *fill,
                *border,
                *dashed,
            ),
            Prim::Text { x, y, layout, clip } => {
                let text_origin = point(origin.x + px(*x), origin.y + px(*y));
                match clip {
                    Some(clip) => window.with_local_paint_mask(
                        ui::ContentMask {
                            bounds: clip.bounds(origin),
                        },
                        |window| layout.paint(text_origin, window, cx),
                    ),
                    None => layout.paint(text_origin, window, cx),
                }
            }
            Prim::Rich { x, y, layout, clip } => {
                let text_origin = point(origin.x + px(*x), origin.y + px(*y));
                // The hovered link range counts in the block's own text only.
                let own_text = self.text.as_ref().is_some_and(|text| {
                    matches!(&text.layout, FlowTextLayout::Rich(own) if Arc::ptr_eq(own, layout))
                });
                layout.paint_block_at(
                    text_origin,
                    clip.map(|clip| clip.bounds(origin)),
                    state.hovered_link.as_ref().filter(|_| own_text),
                    state.text_selection.as_ref().filter(|_| own_text),
                    state.block_selected,
                    state.focused_comment.as_deref(),
                    window,
                    cx,
                );
            }
            Prim::Icon { rect, icon, color } => {
                icon.paint(rect.bounds(origin), *color, window, cx);
            }
            Prim::Image { rect, image, clip } => {
                let bounds = rect.bounds(origin);
                let _ = window.paint_image(
                    clip.map_or(bounds, |clip| clip.bounds(origin)),
                    bounds,
                    Corners::all(px(0.0)),
                    image.clone(),
                    0,
                    false,
                );
            }
            Prim::DotGrid {
                rect,
                background,
                dot,
                gap,
                dot_radius,
                radius,
            } => {
                let bounds = rect.bounds(origin);
                window.paint_quad(
                    ui::fill(
                        bounds,
                        ui::Background::dot_grid(*background, *dot, *gap, *dot_radius, 0.0, 0.0),
                    )
                    .corner_radii(px(*radius)),
                );
            }
            Prim::Surface {
                rect,
                layout,
                items,
                world_origin: (wx, wy),
                scale,
            } => {
                let bounds = rect.bounds(origin);
                let matrix = world_to_viewport_matrix(*wx, *wy, *scale, bounds.origin);
                window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                    paint_surface_transformed(
                        layout,
                        Some(items.clone()),
                        matrix,
                        bounds,
                        window,
                        cx,
                    );
                });
            }
            Prim::ScaledNote(note) => {
                let clip_bounds = note.clip.bounds(origin);
                let cam_matrix = world_to_viewport_matrix(
                    note.world_origin.0,
                    note.world_origin.1,
                    note.viewport_scale,
                    clip_bounds.origin,
                );
                let note_bounds = Bounds::new(
                    point(px(note.world_rect.x), px(note.world_rect.y)),
                    ui::size(px(note.world_rect.w), px(note.world_rect.h)),
                );
                let border_w = (1.0 / note.viewport_scale.max(0.1)).min(2.0);
                let pad = crate::edgeless::NOTE_CARD_PADDING;
                let inner_bounds = Bounds::new(
                    point(px(note.world_rect.x + pad), px(note.world_rect.y + pad)),
                    ui::size(
                        px((note.world_rect.w / note.note_scale - 2.0 * pad).max(0.0)),
                        px((note.world_rect.h / note.note_scale - 2.0 * pad).max(0.0)),
                    ),
                );
                let note_scale_xform = TransformationMatrix::unit()
                    .translate(point(
                        ui::ScaledPixels(note.world_rect.x),
                        ui::ScaledPixels(note.world_rect.y),
                    ))
                    .scale(ui::size(note.note_scale, note.note_scale))
                    .translate(point(
                        ui::ScaledPixels(-note.world_rect.x),
                        ui::ScaledPixels(-note.world_rect.y),
                    ));
                window.with_local_paint_mask(
                    ui::ContentMask {
                        bounds: clip_bounds,
                    },
                    |window| {
                        window.with_paint_transformation(cam_matrix, |window| {
                            window.paint_quad(ui::quad(
                                note_bounds,
                                Corners::all(px(4.0)),
                                note.fill,
                                ui::Edges::all(px(border_w)),
                                note.border,
                                ui::BorderStyle::Solid,
                            ));
                            window.with_paint_transformation(note_scale_xform, |window| {
                                window.with_local_paint_mask(
                                    ui::ContentMask {
                                        bounds: inner_bounds,
                                    },
                                    |window| {
                                        let block_state = BlockPaint::default();
                                        for block in &note.layout.blocks {
                                            let block_origin = point(
                                                px(note.world_rect.x + pad + block.x),
                                                px(note.world_rect.y + pad + block.y),
                                            );
                                            block.body.paint(
                                                block_origin,
                                                &block_state,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                );
                            });
                        });
                    },
                );
            }
            Prim::ScaledEdgelessText(text) => {
                let bounds = text.clip.bounds(origin);
                let (wx, wy) = text.world_origin;
                let camera = world_to_viewport_matrix(wx, wy, text.viewport_scale, bounds.origin);
                let g = text.geometry;
                let transform =
                    crate::edgeless::EdgelessTextGeometry::transform(g.rect, g.scale, g.rotate_deg);
                // Keep the clip in screen space when the text rotates.
                let screen_bounds = window.paint_transformation().map_bounds_pixels(bounds);
                window.with_content_mask(
                    Some(ui::ContentMask {
                        bounds: screen_bounds,
                    }),
                    |window| {
                        window.with_paint_transformation(camera.compose(transform), |window| {
                            crate::edgeless::paint_edgeless_text_blocks(
                                g.rect,
                                &text.layout,
                                window,
                                cx,
                            );
                        });
                    },
                );
            }
            Prim::AudioBody(prim) => {
                super::paint_audio_body(prim, origin, state.audio.as_ref(), window, cx);
            }
        }
    }
}

/// World-to-viewport transform without interactive camera zoom clamping, so small or large
/// `SurfaceRef` targets project accurately at any fitted scale.
fn world_to_viewport_matrix(
    wx: f32,
    wy: f32,
    scale: f32,
    viewport_origin: Point<Pixels>,
) -> TransformationMatrix {
    TransformationMatrix {
        rotation_scale: [[scale, 0.0], [0.0, scale]],
        translation: [
            f32::from(viewport_origin.x) - wx * scale,
            f32::from(viewport_origin.y) - wy * scale,
        ],
    }
}

fn prim_top_y(prim: &Prim) -> f32 {
    match prim {
        Prim::Quad { rect, .. }
        | Prim::DotGrid { rect, .. }
        | Prim::Chevron { rect, .. }
        | Prim::Icon { rect, .. }
        | Prim::Image { rect, .. }
        | Prim::Surface { rect, .. } => rect.y,
        Prim::ScaledNote(note) => note.clip.y,
        Prim::ScaledEdgelessText(text) => text.clip.y,
        Prim::AudioBody(prim) => prim.controls.card_rect.y,
        Prim::Text { y, .. } | Prim::CodeLine { y, .. } | Prim::Rich { y, .. } => *y,
    }
}

/// Applies an in-flight committed equation draft to a single inline latex unit at `utf16_offset`
/// without mutating the CRDT document.
pub(crate) fn patch_inline_latex_draft(
    text: &RichText,
    target_utf16: u64,
    draft: &str,
) -> RichText {
    let mut patched = Vec::with_capacity(text.delta.len() + 2);
    let mut pos = 0u64;
    for op in &text.delta {
        match op {
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s),
                format,
            } => {
                let len = s.encode_utf16().count() as u64;
                if target_utf16 >= pos
                    && target_utf16 < pos + len
                    && format.as_ref().is_some_and(|f| f.contains_key("latex"))
                {
                    let rel = (target_utf16 - pos) as usize;
                    let mut u16_cursor = 0usize;
                    let mut byte_start = 0usize;
                    let mut byte_end = s.len();
                    for (b, ch) in s.char_indices() {
                        if u16_cursor == rel {
                            byte_start = b;
                            byte_end = b + ch.len_utf8();
                            break;
                        }
                        u16_cursor += ch.len_utf16();
                    }
                    if let Some(prefix) = s.get(..byte_start)
                        && !prefix.is_empty()
                    {
                        patched.push(y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(prefix.to_string()),
                            format: format.clone(),
                        });
                    }
                    let mut new_fmt = format.clone().unwrap_or_default();
                    new_fmt.insert("latex".into(), y_octo::Any::String(draft.into()));
                    if let Some(mid) = s.get(byte_start..byte_end) {
                        patched.push(y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(mid.to_string()),
                            format: Some(new_fmt),
                        });
                    }
                    if let Some(suffix) = s.get(byte_end..)
                        && !suffix.is_empty()
                    {
                        patched.push(y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(suffix.to_string()),
                            format: format.clone(),
                        });
                    }
                } else {
                    patched.push(op.clone());
                }
                pos += len;
            }
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Embed(v),
                ..
            } => {
                patched.push(op.clone());
                pos += v.len() as u64;
            }
            _ => patched.push(op.clone()),
        }
    }
    RichText {
        plain: text.plain.clone(),
        delta: patched,
    }
}

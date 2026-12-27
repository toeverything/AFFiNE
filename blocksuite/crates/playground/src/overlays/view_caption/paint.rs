//! Caret, selection, hit-testing, and IME geometry of the in-place caption editor: Page-mode
//! elements in the page layer, and screen-space elements plus pointer presses for canvas captions
//! in Edgeless.

use std::ops::Range;

use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect, PAGE_SURFACE_ID, PageViewport},
    edgeless::SpatialItemKind,
};
use ui::{
    AnyElement, Bounds, Context, MouseDownEvent, Pixels, Point, Window, div, point, prelude::*, px,
    size,
};

use crate::{PlaygroundView, overlays::InlineTargetEnd, theme::Palette};

impl PlaygroundView {
    /// Map a screen-space pointer location to a UTF-16 offset inside the focused caption slot.
    pub(crate) fn caption_character_index_for_point(
        &self,
        p: Point<Pixels>,
        w: &Window,
    ) -> Option<usize> {
        let ed = self.caption_editor.as_ref()?;
        self.hit_caption_screen_point(
            &ed.block_id,
            f32::from(p.x),
            f32::from(p.y),
            &ed.input.text,
            w,
        )
    }

    /// Screen-space bounds for a UTF-16 range inside the focused caption slot (IME / selection).
    pub(crate) fn caption_selection_bounds(
        &self,
        r: Range<usize>,
        w: &Window,
    ) -> Vec<Bounds<Pixels>> {
        let Some(ed) = self.caption_editor.as_ref() else {
            return Vec::new();
        };
        let Some((layout, transform)) = self.caption_slot_screen_transform(&ed.block_id, w) else {
            return Vec::new();
        };
        let Some(block) = layout.block(&ed.block_id) else {
            return Vec::new();
        };
        let Some(slot) = block.body.caption_slot.as_ref() else {
            return Vec::new();
        };
        let origin_x = block.x + slot.text_origin.0;
        let origin_y = block.y + slot.text_origin.1;
        let lh = slot.layout.line_height.max(22.0);
        let to_bounds = |local: FlowRect| {
            let s = transform.rect_to_screen(&local);
            Bounds::new(point(px(s.x), px(s.y)), size(px(s.w), px(s.h)))
        };
        if slot.is_placeholder || r.start == r.end {
            let (cx, line) = if slot.is_placeholder {
                slot.layout.caret(0)
            } else {
                slot.layout.caret(r.start)
            };
            return vec![to_bounds(FlowRect::new(
                origin_x + cx,
                origin_y + line as f32 * lh,
                1.5,
                lh,
            ))];
        }
        slot.layout
            .selection_spans(r.start, r.end)
            .into_iter()
            .map(|(line, x0, x1)| {
                to_bounds(FlowRect::new(
                    origin_x + x0,
                    origin_y + line as f32 * lh,
                    (x1 - x0).max(1.0),
                    lh,
                ))
            })
            .collect()
    }

    /// Paint the focused caption slot's selection highlight, IME preedit underline, and blinking caret.
    pub(crate) fn caption_selection_elements(
        &self,
        layout: &FlowLayout,
        viewport: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<AnyElement> {
        let Some(ed) = self.caption_editor.as_ref() else {
            return Vec::new();
        };
        let Some(block) = layout.block(&ed.block_id) else {
            return Vec::new();
        };
        let Some(slot) = block.body.caption_slot.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let slot_world = slot.rect.translated(block.x, block.y);
        if !viewport.intersects(&slot_world) {
            return out;
        }
        let placed = |r: &FlowRect| {
            let loc = viewport.to_local(r);
            div()
                .absolute()
                .left(px(loc.x))
                .top(px(loc.y))
                .w(px(loc.w))
                .h(px(loc.h))
        };
        out.push(
            placed(&slot_world)
                .snapshot(
                    ui::snap_id!("page.caption_focus"),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_focused(true)
                .snapshot_text(ed.input.display_text())
                .into_any_element(),
        );

        let (sel, _) = ed.input.shown_selection();
        let lh = slot.layout.line_height.max(22.0);
        let text_world_x = block.x + slot.text_origin.0;
        let text_world_y = block.y + slot.text_origin.1;

        if !slot.is_placeholder && sel.start < sel.end {
            for (line, x0, x1) in slot.layout.selection_spans(sel.start, sel.end) {
                let r = FlowRect::new(
                    text_world_x + x0,
                    text_world_y + line as f32 * lh,
                    (x1 - x0).max(1.0),
                    lh,
                );
                if viewport.intersects(&r) {
                    out.push(
                        placed(&r)
                            .bg(palette.brand.opacity(0.22))
                            .into_any_element(),
                    );
                }
            }
        }

        if let Some(marked) = ed.input.marked_range()
            && !slot.is_placeholder
        {
            for (line, x0, x1) in slot.layout.selection_spans(marked.start, marked.end) {
                let r = FlowRect::new(
                    text_world_x + x0,
                    text_world_y + (line + 1) as f32 * lh - 2.0,
                    (x1 - x0).max(1.0),
                    1.5,
                );
                if viewport.intersects(&r) {
                    out.push(placed(&r).bg(palette.brand).into_any_element());
                }
            }
        }

        if sel.start == sel.end && caret_alpha > 0.01 {
            let (cx, line) = if slot.is_placeholder {
                slot.layout.caret(0)
            } else {
                slot.layout.caret(sel.end)
            };
            let caret_h = 16.0_f32.min(lh);
            let caret_world = FlowRect::new(
                text_world_x + cx,
                text_world_y + line as f32 * lh + (lh - caret_h) * 0.5,
                1.5,
                caret_h,
            );
            if viewport.intersects(&caret_world) {
                out.push(
                    placed(&caret_world)
                        .bg(palette.brand.opacity(caret_alpha))
                        .snapshot(
                            ui::snap_id!("page.caption_caret"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .into_any_element(),
                );
            }
        }

        out
    }

    /// Screen-space focus box, selection highlight, and blinking caret of a caption edited on
    /// the Edgeless canvas, placed in the canvas layer relative to its `canvas_rect` origin.
    pub(crate) fn edgeless_caption_elements(
        &self,
        window: &Window,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<AnyElement> {
        let Some(ed) = self.caption_editor.as_ref() else {
            return Vec::new();
        };
        let Some((layout, transform)) = self.caption_slot_screen_transform(&ed.block_id, window)
        else {
            return Vec::new();
        };
        let Some(block) = layout.block(&ed.block_id) else {
            return Vec::new();
        };
        let Some(slot) = block.body.caption_slot.as_ref() else {
            return Vec::new();
        };
        let (vp_origin, _) = self.canvas_rect(window);
        let placed = |r: Bounds<Pixels>| {
            div()
                .absolute()
                .left(r.origin.x - vp_origin.x)
                .top(r.origin.y - vp_origin.y)
                .w(r.size.width)
                .h(r.size.height)
        };
        let slot_rect = transform.rect_to_screen(&slot.rect.translated(block.x, block.y));
        let mut out = vec![
            placed(Bounds::new(
                point(px(slot_rect.x), px(slot_rect.y)),
                size(px(slot_rect.w), px(slot_rect.h)),
            ))
            .snapshot(
                ui::snap_id!("edgeless.caption_focus"),
                Some(ui::snap_id!(
                    "{}",
                    blocksuite_editor::edgeless::EDGELESS_VIEWPORT_ID
                )),
            )
            .snapshot_focused(true)
            .snapshot_text(ed.input.display_text())
            .into_any_element(),
        ];
        let (sel, _) = ed.input.shown_selection();
        let collapsed = sel.start == sel.end;
        for r in self.caption_selection_bounds(sel, window) {
            if collapsed {
                if caret_alpha > 0.01 {
                    out.push(
                        placed(r)
                            .bg(palette.brand.opacity(caret_alpha))
                            .snapshot(
                                ui::snap_id!("edgeless.caption_caret"),
                                Some(ui::snap_id!(
                                    "{}",
                                    blocksuite_editor::edgeless::EDGELESS_VIEWPORT_ID
                                )),
                            )
                            .into_any_element(),
                    );
                }
            } else {
                out.push(placed(r).bg(palette.brand.opacity(0.22)).into_any_element());
            }
        }
        out
    }

    /// Route a primary press on the Edgeless canvas to a canvas block's caption slot: a press
    /// on a shown caption places the caret there, and any other press first closes an open
    /// caption editor. Returns `true` when the press belonged to a caption.
    pub(crate) fn edgeless_caption_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (sx, sy) = (f32::from(event.position.x), f32::from(event.position.y));
        let active_note_hit =
            self.edgeless
                .authoring
                .editing_spatial_block()
                .and_then(|(editing_id, is_note)| {
                    let layout = self.edgeless.cached_block_layout(editing_id, is_note)?;
                    layout.blocks.iter().find_map(|block| {
                        (block.body.caption_slot.is_some()
                            && self.caption_slot_contains(&block.block_id, sx, sy, window))
                        .then(|| block.block_id.clone())
                    })
                });
        let hit = active_note_hit.or_else(|| {
            self.edgeless
                .authoring
                .painted_items
                .iter()
                .rev()
                .filter(|item| item.kind == SpatialItemKind::SurfaceBlock && !item.locked)
                .find(|item| self.caption_slot_contains(&item.id, sx, sy, window))
                .map(|item| item.id.clone())
        });
        match hit {
            Some(block_id) if !self.edgeless_readonly => {
                self.focus_caption(
                    block_id,
                    Some((sx, sy)),
                    event.click_count,
                    event.modifiers.shift,
                    window,
                    cx,
                );
                true
            }
            _ => {
                if self.finish_caption_editor(InlineTargetEnd::CommitPreedit, Some(cx)) {
                    cx.notify();
                }
                false
            }
        }
    }

    fn caption_slot_contains(&self, block_id: &str, sx: f32, sy: f32, window: &Window) -> bool {
        let Some((layout, transform)) = self.caption_slot_screen_transform(block_id, window) else {
            return false;
        };
        let (lx, ly) = transform.screen_to_local(sx, sy);
        layout.block(block_id).is_some_and(|block| {
            block.body.caption_slot.as_ref().is_some_and(|slot| {
                let r = slot.rect.translated(block.x, block.y);
                lx >= r.x && lx <= r.right() && ly >= r.y && ly <= r.bottom()
            })
        })
    }
}

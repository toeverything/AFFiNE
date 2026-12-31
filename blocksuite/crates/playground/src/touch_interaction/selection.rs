//! Screen-space selection endpoint rects and touch selection action capsule.

use blocksuite_editor::i18n::Key;
use ui::{
    AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, Window, div, point, prelude::*,
    px,
};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowLayout, FlowRect, FlowTextLayout, PAGE_SURFACE_ID},
    edgeless::{NOTE_CARD_PADDING, rotate_point_around},
    rich_text::{DecorationKind, InlineReference},
    theme::Palette,
};

impl PlaygroundView {
    /// Screen-space bounding rectangles `(start_rect, end_rect)` of the active text selection
    /// endpoints for native iOS/Android selection-handle overlays (`J2`).
    pub fn selection_endpoint_rects(
        &self,
        window: &Window,
    ) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        if self.mode == PlaygroundMode::Edgeless {
            let (spatial_id, is_note) = self
                .edgeless
                .authoring
                .editing_spatial_block()
                .map(|(id, n)| (id.to_string(), n))
                .or_else(|| self.edgeless_readonly_selection_target.clone())?;
            let sel = self.editor.selection.as_ref()?;
            let layout = self.edgeless.cached_block_layout(&spatial_id, is_note)?;
            let item = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == spatial_id)?;
            let (start, end, _, _, _) = sel.ordered(&layout)?;
            let sr = layout.block(&start.block_id)?.caret_rect(start.caret)?;
            let er = layout.block(&end.block_id)?.caret_rect(end.caret)?;
            let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
            let (vp, _) = self.canvas_rect(window);
            let to_screen = |r: FlowRect| {
                let lx = item.rect.x + (r.x + pad) * item.scale;
                let ly = item.rect.y + (r.y + pad) * item.scale;
                let (cx_w, cy_w) = item.rect.center();
                let (wx, wy) = rotate_point_around(lx, ly, cx_w, cy_w, item.rotate_deg);
                let p = self
                    .edgeless
                    .camera
                    .world_to_screen(point(px(wx), px(wy)), vp);
                let z = self.edgeless.camera.zoom * item.scale;
                Bounds::new(p, ui::size(px((r.w * z).max(1.0)), px((r.h * z).max(1.0))))
            };
            return Some((to_screen(sr), to_screen(er)));
        }
        if let Some(cell) = self.table_cell.as_ref() {
            let layout = self.flow_layout()?;
            let s = cell.input.selection.start;
            let e = cell.input.selection.end;
            let start_b = self
                .table_cell_selection_bounds(s..s, &layout, window)
                .into_iter()
                .next()?;
            let end_b = self
                .table_cell_selection_bounds(e..e, &layout, window)
                .into_iter()
                .next()?;
            return Some((start_b, end_b));
        }
        let sel = self.editor.selection.as_ref()?;
        let layout = self.flow_layout()?;
        let (start, end, _, _, _) = sel.ordered(&layout)?;
        let sr = layout.block(&start.block_id)?.caret_rect(start.caret)?;
        let er = layout.block(&end.block_id)?.caret_rect(end.caret)?;
        Some((self.screen_rect(sr, window), self.screen_rect(er, window)))
    }

    /// Compact touch selection action capsule (`Copy` / `Cut` / `Paste` / `Select All`) shown
    /// after touch long-press selection when no native host menu takes over (`J2`).
    pub(crate) fn render_touch_selection_menu(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.native_selection_ui || !self.touch_selection_menu_open {
            return None;
        }
        let (start_b, end_b) = self.selection_endpoint_rects(window)?;
        let (origin, _) = self.canvas_rect(window);
        let mid_x =
            (f32::from(start_b.origin.x) + f32::from(end_b.origin.x)) * 0.5 - f32::from(origin.x);
        let top_y = (f32::from(start_b.origin.y) - f32::from(origin.y) + self.topbar_height()
            - 48.0)
            .max(self.topbar_height() + 6.0);
        let readonly = self.active_mode_readonly()
            || (self.mode == PlaygroundMode::Edgeless
                && self.edgeless_readonly_selection_target.is_some());
        let menu_w = if readonly { 140.0 } else { 228.0 };
        let left = (mid_x - menu_w * 0.5)
            .clamp(8.0, (self.window_size.0 - menu_w - 8.0).max(8.0))
            .round();
        let mut bar = div()
            .absolute()
            .left(px(left))
            .top(px(top_y.round()))
            .h(px(40.0))
            .px(px(6.0))
            .rounded(px(8.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .gap(px(4.0))
            .occlude()
            .snapshot(
                ui::snap_id!("overlay.touch_selection_menu"),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            );
        let locale = self.locale;
        let btn = |id: &'static str, snap: ui::SnapshotId, label: Key| {
            let label = label.t(locale);
            div()
                .id(id)
                .px(px(8.0))
                .h(px(36.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot(snap, Some(ui::snap_id!("{PAGE_SURFACE_ID}")))
                .child(label)
        };
        bar = bar.child(
            btn(
                "touch-sel-copy",
                ui::snap_id!("overlay.touch_selection_menu.copy"),
                Key::EditorCommonCopy,
            )
            .on_click(cx.listener(|this, _, w, cx| {
                this.run_selection_copy(None, w, cx);
                this.touch_selection_menu_open = false;
                cx.notify();
            })),
        );
        if !readonly {
            bar = bar
                .child(
                    btn(
                        "touch-sel-cut",
                        ui::snap_id!("overlay.touch_selection_menu.cut"),
                        Key::EditorCommonCut,
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.run_selection_cut(None, w, cx);
                        this.touch_selection_menu_open = false;
                        cx.notify();
                    })),
                )
                .child(
                    btn(
                        "touch-sel-paste",
                        ui::snap_id!("overlay.touch_selection_menu.paste"),
                        Key::EditorCommonPaste,
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.run_selection_paste(None, w, cx);
                        this.touch_selection_menu_open = false;
                        cx.notify();
                    })),
                );
        }
        bar = bar.child(
            btn(
                "touch-sel-all",
                ui::snap_id!("overlay.touch_selection_menu.select_all"),
                Key::EditorTouchSelectionSelectAll,
            )
            .on_click(cx.listener(|this, _, w, cx| {
                this.run_selection_select_all(None, w, cx);
                this.touch_selection_menu_open = false;
                cx.notify();
            })),
        );
        Some(bar.into_any_element())
    }

    /// Pure read-only `44×44` corner-handle hit-test for a single selected Page `affine:image`.
    pub(crate) fn hits_touch_image_resize_handle(
        &self,
        screen_x: f32,
        screen_y: f32,
        window: &Window,
    ) -> Option<(String, crate::overlays::ImageResizeSide)> {
        use crate::overlays::ImageResizeSide;
        use blocksuite_playground_doc::read::{BlockContent, TextAlign};

        if self.mode != PlaygroundMode::Page
            || self.page_readonly
            || self.editor.block_selection.len() != 1
        {
            return None;
        }
        let block_id = self.editor.block_selection[0].clone();
        let layout = self.flow_layout()?;
        let flow_block = layout
            .block(&block_id)
            .filter(|b| b.body.is_resizable_image())?;
        let img_local = flow_block.body.image_box()?;
        let (_, canvas_size) = self.canvas_rect(window);
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let (wx, wy) = self.window_to_page_world(point(px(screen_x), px(screen_y)), geom.column_x);
        let img_world = FlowRect::new(
            flow_block.x + img_local.x,
            flow_block.y + img_local.y,
            img_local.w,
            img_local.h,
        );
        let align = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(&block_id))
            .and_then(|n| match &n.content {
                BlockContent::Image { text_align, .. } => *text_align,
                _ => None,
            })
            .unwrap_or(TextAlign::Center);
        let half = super::TOUCH_CONTROL_HIT_SIZE * 0.5;
        let mut best: Option<(f32, ImageResizeSide)> = None;
        for (cx_w, cy_w, side) in [
            (img_world.x, img_world.y, ImageResizeSide::Left),
            (img_world.right(), img_world.y, ImageResizeSide::Right),
            (img_world.x, img_world.bottom(), ImageResizeSide::Left),
            (
                img_world.right(),
                img_world.bottom(),
                ImageResizeSide::Right,
            ),
        ] {
            if (align == TextAlign::Left && side == ImageResizeSide::Left)
                || (align == TextAlign::Right && side == ImageResizeSide::Right)
            {
                continue;
            }
            let (dx, dy) = ((wx - cx_w).abs(), (wy - cy_w).abs());
            if dx <= half && dy <= half {
                let d2 = dx * dx + dy * dy;
                if best.is_none_or(|(prev, _)| d2 < prev) {
                    best = Some((d2, side));
                }
            }
        }
        best.map(|(_, side)| (block_id, side))
    }

    /// Starts a touch-owned `ImageResizeDrag` when `screen_x, screen_y` hits a `44×44` corner halo.
    pub(crate) fn try_start_touch_image_resize(
        &mut self,
        screen_x: f32,
        screen_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((block_id, side)) =
            self.hits_touch_image_resize_handle(screen_x, screen_y, window)
        else {
            return false;
        };
        self.dispatch_overlay(
            crate::overlays::OverlayEvent::ImageResizeStart {
                block_id,
                side,
                start_x: screen_x,
            },
            window,
            cx,
        );
        if let Some(drag) = self.image_resize_drag.as_mut() {
            drag.via_touch = true;
            true
        } else {
            false
        }
    }

    pub(super) fn hit_inline_reference_in_layout(
        layout: &FlowLayout,
        wx: f32,
        wy: f32,
    ) -> Option<InlineReference> {
        for block in &layout.blocks {
            if !block.rect().contains(wx, wy) {
                continue;
            }
            let Some(text) = &block.body.text else {
                continue;
            };
            let FlowTextLayout::Rich(rich) = &text.layout else {
                continue;
            };
            let pt = point(px(wx - block.x - text.x), px(wy - block.y - text.y));
            if let Some(reference) = rich
                .inline_decorations()
                .iter()
                .find_map(|d| match &d.kind {
                    DecorationKind::ReferenceChip(r)
                        if !r.page_id.is_empty() && d.bounds.contains(&pt) =>
                    {
                        Some(r.clone())
                    }
                    _ => None,
                })
            {
                return Some(reference);
            }
        }
        None
    }

    pub(crate) fn hit_inline_reference_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<InlineReference> {
        let layout = self.flow_layout()?;
        let (_, canvas_size) = self.canvas_rect(window);
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let (wx, wy) = self.window_to_page_world(point(px(x), px(y)), geom.column_x);
        Self::hit_inline_reference_in_layout(&layout, wx, wy)
    }
}

use crate::PlaygroundView;
use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect},
    database::{self, DatabasePopoverOverlay, DatabasePrim, layout_database_popover_overlay},
};
use blocksuite_playground_doc::read::BlockContent;
use ui::{Pixels, Point, Window, point, px};

impl PlaygroundView {
    pub(crate) fn point_in_view(&self, window_pt: Point<Pixels>) -> (f32, f32) {
        let (x, y) = self.view_window_offset();
        (f32::from(window_pt.x) - x, f32::from(window_pt.y) - y)
    }

    /// Compute the active window-space [`DatabasePopoverOverlay`] (`ColumnMenu`, `SelectPicker`,
    /// or `ToolbarPanel`) if any writable database block currently has one open.
    pub(crate) fn database_popover_overlay(
        &self,
        layout: &FlowLayout,
        window: &Window,
    ) -> Option<(String, DatabasePopoverOverlay)> {
        let block_id = self.active_database_authoring_block()?;
        let ui_state = self.flow.database_state.state_for(&block_id);
        // In an Edgeless Active Note the database lives in the Note flow, mapped by the camera.
        let note = (self.mode == crate::PlaygroundMode::Edgeless)
            .then(|| self.active_overlay_target())
            .flatten()
            .and_then(|(_, note_layout, t)| Some((note_layout, t?)));
        let block = match &note {
            Some((note_layout, _)) => note_layout.block(&block_id)?,
            None => layout.block(&block_id)?,
        };
        let data =
            self.snapshot
                .as_ref()
                .and_then(|snap| match &snap.block(&block_id)?.content {
                    BlockContent::Database(db) => Some(db),
                    _ => None,
                })?;
        let (_, canvas_size) = self.canvas_rect(window);
        let topbar = self.topbar_height();
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let paint_scroll_y =
            blocksuite_editor::scroll::snap_device_pixel(self.scroll_y, window.scale_factor());
        let scale = note.as_ref().map_or(1.0, |(_, t)| t.scale);
        let block_screen_origin = match &note {
            Some((_, t)) => {
                let s = t.rect_to_screen(&block.rect());
                self.point_in_view(point(px(s.x), px(s.y)))
            }
            None => (geom.column_x + block.x, topbar + block.y - paint_scroll_y),
        };
        let scroll_x = block
            .body
            .code_scroll
            .map_or(0.0, |cs| self.overlays.code_scroll_x_for(&block_id, cs))
            * scale;
        let record_anchor = self.database_record_sheet.as_ref().and_then(|sheet| {
            if sheet.block_id != block_id {
                return None;
            }
            let slot = if ui_state.authoring.toolbar_panel
                == Some(database::ActiveToolbarPanel::NewProperty)
            {
                super::RecordSlot::AddProperty
            } else {
                let ed = ui_state.authoring.active_cell.as_ref()?;
                if ed.row_id != sheet.row_id {
                    return None;
                }
                super::RecordSlot::Field(&ed.column_id)
            };
            let rect = self.record_value_rect(slot, window)?;
            Some(database::DatabasePopoverAnchor {
                rect: rect.translated(-block_screen_origin.0, -block_screen_origin.1),
                scrolls_x: false,
            })
        });
        let anchor = record_anchor.or_else(|| {
            let mut anchor = self.flow.database_popover_anchor(&block_id)?;
            anchor.rect = FlowRect::new(
                anchor.rect.x * scale,
                anchor.rect.y * scale,
                anchor.rect.w * scale,
                anchor.rect.h * scale,
            );
            Some(anchor)
        });
        let overflow_tabs = self.flow.database_overflow_tabs(&block_id);
        let offset_at = self.utc_offset_resolver();
        let (px_view, py_view) = self.point_in_view(window.mouse_position());
        let mut overlay = layout_database_popover_overlay(
            data,
            &ui_state,
            block_screen_origin,
            block.body.width * scale,
            scroll_x,
            anchor,
            overflow_tabs,
            self.window_size,
            topbar,
            self.theme,
            window.layout_direction(),
            self.locale,
            self.form_factor,
            self.is_database_write_readonly(),
            self.flow.database_state.clock_ms,
            &offset_at,
            &self.page_titles,
            point(px(px_view), px(py_view)),
            window,
        )?;
        // Clamp placement within the view, then put every hit and paint primitive in the
        // same window coordinates as GPUI mouse events, touch gestures, and IME bounds.
        let (dx, dy) = self.view_window_offset();
        if (dx, dy) != (0.0, 0.0) {
            let to_window = |rect: FlowRect| rect.translated(dx, dy);
            overlay.bounds = to_window(overlay.bounds);
            overlay.submenu_bounds = overlay.submenu_bounds.map(to_window);
            overlay.text_input_rect = overlay.text_input_rect.map(to_window);
            for hit in &mut overlay.hits {
                hit.rect = to_window(hit.rect);
            }
            for prim in &mut overlay.prims {
                match prim {
                    DatabasePrim::Quad { rect, .. }
                    | DatabasePrim::Icon { rect, .. }
                    | DatabasePrim::Chevron { rect, .. } => *rect = to_window(*rect),
                    DatabasePrim::Text { x, y, clip, .. }
                    | DatabasePrim::Rich { x, y, clip, .. } => {
                        *x += dx;
                        *y += dy;
                        *clip = clip.map(to_window);
                    }
                }
            }
        }
        Some((block_id, overlay))
    }
}

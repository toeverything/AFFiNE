use crate::PlaygroundView;
use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect},
    database::{
        self, DatabasePopoverGeometry, DatabasePopoverOverlay, DatabasePrim,
        layout_database_popover_overlay,
    },
};
use ui::{Pixels, Point, Window, point, px};

impl PlaygroundView {
    pub(crate) fn point_in_view(&self, window_pt: Point<Pixels>) -> (f32, f32) {
        let (x, y) = self.view_window_offset();
        (f32::from(window_pt.x) - x, f32::from(window_pt.y) - y)
    }

    fn database_popover_geometry(
        &self,
        layout: &FlowLayout,
        block_id: &str,
        window: &Window,
    ) -> Option<(f32, DatabasePopoverGeometry)> {
        // In an Edgeless Active Note the database lives in the Note flow, mapped by the camera.
        let note = (self.mode == crate::PlaygroundMode::Edgeless)
            .then(|| self.active_overlay_target())
            .flatten()
            .and_then(|(_, note_layout, t)| Some((note_layout, t?)));
        let block = match &note {
            Some((note_layout, _)) => note_layout.block(block_id)?,
            None => layout.block(block_id)?,
        };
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
        let scroll_x = self.database_block_scroll_x(block_id, block.body.code_scroll) * scale;
        let record_anchor = self.database_record_sheet.as_ref().and_then(|sheet| {
            if sheet.block_id != block_id {
                return None;
            }
            let ui_state = self.flow.database_state.state_for(block_id);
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
            self.record_value_rect(slot, window)
        });
        let anchor = record_anchor
            .or_else(|| {
                let a = self.flow.database_popover_anchor(block_id)?;
                Some(FlowRect::new(
                    block_screen_origin.0 + a.rect.x * scale
                        - if a.scrolls_x { scroll_x } else { 0.0 },
                    block_screen_origin.1 + a.rect.y * scale,
                    a.rect.w * scale,
                    a.rect.h * scale,
                ))
            })
            .unwrap_or_else(|| {
                FlowRect::new(
                    block_screen_origin.0 + 16.0,
                    block_screen_origin.1 + 72.0,
                    120.0,
                    28.0,
                )
            });
        let (width, height) = self.window_size;
        let avoid_keyboard =
            self.ime_insets.last_keyboard > 0.0 && self.database_record_sheet.is_none();
        let bottom_occlusion = if !avoid_keyboard {
            0.0
        } else if self.mode == crate::PlaygroundMode::Page {
            self.page_bottom_occlusion(layout, width)
        } else {
            self.ime_insets.last_bottom
        };
        let mut viewport = FlowRect::new(
            0.0,
            topbar,
            width.max(1.0),
            (height - topbar - bottom_occlusion).max(1.0),
        );
        // Keep in-place Select/Multi-select popovers inside the visible horizontal scroll
        // container of a wide Database block (Table/Kanban) so they never overhang into the
        // empty page margin.
        if record_anchor.is_none()
            && self.mode == crate::PlaygroundMode::Page
            && block.body.code_scroll.is_some()
            && self
                .flow
                .database_state
                .state_for(block_id)
                .authoring
                .active_cell
                .as_ref()
                .is_some_and(|ed| matches!(ed.col_type.as_str(), "select" | "multi-select"))
        {
            let container_left = block_screen_origin.0.max(0.0);
            let container_right = (block_screen_origin.0 + block.body.width * scale).min(width);
            if container_right - container_left > 160.0 {
                viewport.x = container_left;
                viewport.w = container_right - container_left;
            }
        }
        Some((
            block.body.width * scale,
            DatabasePopoverGeometry {
                anchor,
                viewport,
                avoid_keyboard,
                fit_option_menu_to_viewport: avoid_keyboard
                    && self.mode == crate::PlaygroundMode::Page,
                show_copy_link: self.mode == crate::PlaygroundMode::Page,
            },
        ))
    }

    /// Scroll limit for the same picker and visible region that the overlay paints.
    pub(crate) fn database_select_popover_scroll_limit(
        &self,
        block_id: &str,
        window: &Window,
    ) -> Option<f32> {
        let ui_state = self.flow.database_state.state_for(block_id);
        let auth = &ui_state.authoring;
        let _ = auth
            .active_cell
            .as_ref()
            .filter(|ed| matches!(ed.col_type.as_str(), "select" | "multi-select"))?;
        let layout = self.flow_layout()?;
        self.database_popover_overlay(&layout, window)
            .filter(|(bid, _)| bid == block_id)
            .map(|(_, ov)| ov.select_scroll_limit)
    }

    /// Lay out the active database popover in window coordinates.
    pub(crate) fn database_popover_overlay(
        &self,
        layout: &FlowLayout,
        window: &Window,
    ) -> Option<(String, DatabasePopoverOverlay)> {
        let block_id = self.active_database_authoring_block()?;
        let ui_state = self.flow.database_state.state_for(&block_id);
        let data = self.database_data(&block_id)?;
        let (width, geometry) = self.database_popover_geometry(layout, &block_id, window)?;
        let overflow_tabs = self.flow.database_overflow_tabs(&block_id);
        let offset_at = self.utc_offset_resolver();
        let (px_view, py_view) = self.point_in_view(window.mouse_position());
        let mut overlay = layout_database_popover_overlay(
            data,
            &ui_state,
            width,
            geometry,
            overflow_tabs,
            self.theme,
            window.layout_direction(),
            self.locale,
            self.form_factor,
            self.is_database_block_write_readonly(&block_id),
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
            for snap in &mut overlay.snapshots {
                snap.rect = to_window(snap.rect);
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

    pub(super) fn option_menu_visible_actions(
        &self,
        block_id: &str,
        window: &Window,
    ) -> (bool, bool) {
        let Some(layout) = self.flow_layout() else {
            return (false, false);
        };
        let Some((bid, ov)) = self.database_popover_overlay(&layout, window) else {
            return (false, false);
        };
        if bid != block_id {
            return (false, false);
        }
        let has_delete = ov.hits.iter().any(|h| {
            matches!(
                h.kind,
                database::DatabaseAuthoringHitKind::SelectDeleteOption { .. }
            )
        });
        let has_colors = ov.hits.iter().any(|h| {
            matches!(
                h.kind,
                database::DatabaseAuthoringHitKind::SelectSaveOption { color: Some(_) }
            )
        });
        (has_delete, has_colors)
    }

    pub(super) fn option_menu_action_visible(
        &self,
        block_id: &str,
        idx: usize,
        window: &Window,
    ) -> bool {
        let Some(layout) = self.flow_layout() else {
            return false;
        };
        let Some((bid, ov)) = self.database_popover_overlay(&layout, window) else {
            return false;
        };
        if bid != block_id {
            return false;
        }
        if idx == 0 {
            ov.hits.iter().any(|h| {
                matches!(
                    h.kind,
                    database::DatabaseAuthoringHitKind::SelectDeleteOption { .. }
                )
            })
        } else {
            database::option_menu_color_at(idx - 1).is_some_and(|color| {
                ov.hits.iter().any(|h| {
                    matches!(
                        &h.kind,
                        database::DatabaseAuthoringHitKind::SelectSaveOption { color: Some(c) }
                            if c == color
                    )
                })
            })
        }
    }

    pub(super) fn keep_select_popover_active_visible(&mut self, block_id: &str, window: &Window) {
        let Some(layout) = self.flow_layout() else {
            return;
        };
        let Some((bid, ov)) = self.database_popover_overlay(&layout, window) else {
            return;
        };
        if bid != block_id || ov.select_scroll_limit <= 0.0 {
            return;
        }
        let state = self.flow.database_state.state_for(block_id);
        let scroll_y = state.authoring.select_scroll_y;
        let next = if state.authoring.option_menu.is_some() {
            match state.authoring.option_menu_active_index {
                Some(idx) if idx >= 1 => database::keep_option_menu_row_visible(
                    idx - 1,
                    ov.select_list_h,
                    ov.select_scroll_limit,
                    scroll_y,
                ),
                _ => scroll_y.clamp(0.0, ov.select_scroll_limit),
            }
        } else {
            database::keep_select_active_row_visible(
                state.authoring.select_active_index,
                ov.select_filtered_len,
                ov.select_list_h,
                ov.select_scroll_limit,
                scroll_y,
            )
        };
        self.flow
            .database_state
            .authoring_mut(block_id)
            .select_scroll_y = next;
    }
}

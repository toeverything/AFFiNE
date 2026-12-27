//! Page-mode wheel, trackpad, and touch scroll routing for [`PlaygroundView`].
//!
//! Keeps world-anchored input popovers (`code_lang_picker`, Database `Select` / `Multi-select`,
//! `bookmark_prompt`, `equation_editor`, `link_field`) from scrolling out of view when the wheel
//! turns over the page, while routing contained touch/pointer scrolls inside scrollable popovers
//! with zero page penetration.

use ui::{Context, ScrollEvent, Window, px};

use crate::{PlaygroundView, SCROLL_LINE};

impl PlaygroundView {
    /// Whether any writable database block currently has a `Select` / `Multi-select` popover open.
    pub(crate) fn has_open_select_popover(&self) -> bool {
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let state = self.flow.database_state.state_for(&block_id);
        state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|e| matches!(e.col_type.as_str(), "select" | "multi-select"))
    }

    /// Apply a signed vertical scroll delta (logical px) to the currently open Database
    /// `Select` / `Multi-select` popover, if any.
    pub(crate) fn scroll_open_select_popover(
        &mut self,
        dy: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if dy == 0.0 {
            return false;
        }
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let Some(max_scroll) = self.database_select_popover_scroll_limit(&block_id, window) else {
            return false;
        };
        let auth = self.flow.database_state.authoring_mut(&block_id);
        let mut axis = blocksuite_editor::scroll::ScrollAxis::new(auth.select_scroll_y, max_scroll);
        if axis.apply(dy) {
            auth.select_scroll_y = axis.offset;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Scroll an open Database `Select` / `Multi-select` dropdown popover when the pointer is
    /// inside its bounds (contained scroll, never leaking to the page behind it).
    pub(crate) fn try_scroll_database_popover(
        &mut self,
        event: &ScrollEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, layout, _)) = self.active_overlay_target() else {
            return false;
        };
        let Some((_block_id, overlay)) = self.database_popover_overlay(&layout, window) else {
            return false;
        };
        let (sx, sy) = (f32::from(event.position.x), f32::from(event.position.y));
        if let Some(sub_rect) = overlay.submenu_bounds
            && sub_rect.contains(sx, sy)
        {
            let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, sub_rect.h);
            let _ = self.scroll_database_submenu(dy, overlay.submenu_scroll_limit, cx);
            return true;
        }
        if !overlay.bounds.contains(sx, sy) {
            return false;
        }
        let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, overlay.bounds.h);
        let _ = self.scroll_database_panel(dy, overlay.bounds.h, window, cx);
        true
    }

    fn has_scroll_blocking_input_popover(&self) -> bool {
        self.overlays.code_lang_picker().is_some()
            || self.overlays.linked_doc_date_picker().is_some()
            || self.overlays.bookmark_prompt().is_some()
            || self.overlays.equation_editor().is_some()
            || self.overlays.link_field().is_some()
            || self.has_open_select_popover()
    }

    fn try_scroll_code_lang_picker(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let Some(rect) = self.overlays.code_lang_picker().and_then(|p| p.rect) else {
            return false;
        };
        let (sx, sy) = (f32::from(event.position.x), f32::from(event.position.y));
        if !rect.contains(sx, sy) {
            return false;
        }
        let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, rect.h);
        if dy != 0.0
            && let Some(picker) = self.overlays.code_lang_picker_mut()
            && picker.scroll_by_px(dy)
        {
            cx.notify();
        }
        true
    }

    pub(crate) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.source == ui::ScrollSource::Touch
            && self.capture_table_axis_touch_scroll(window, cx)
        {
            return;
        }
        self.page_scroll_fling = None;
        self.cancel_find_scroll();
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        if event.source == ui::ScrollSource::Touch {
            if event.touch_phase == ui::TouchPhase::Started
                || self.active_touch_owner == crate::TouchStrokeOwner::None
            {
                if self.has_live_modal_touch_overlay(window, cx) {
                    self.active_touch_owner = crate::TouchStrokeOwner::ModalOverlay;
                    let d = event.delta.pixel_delta(px(SCROLL_LINE));
                    let x0 = f32::from(event.position.x) - f32::from(d.x);
                    let y0 = f32::from(event.position.y) - f32::from(d.y);
                    if let Some((sheet_left, sheet_top, sheet_w, _, _)) =
                        self.record_sheet_geometry(window)
                        && let Some(s) = self.database_record_sheet.as_mut()
                    {
                        let in_sheet_x = x0 >= sheet_left && x0 <= sheet_left + sheet_w;
                        if in_sheet_x && y0 >= sheet_top && y0 <= sheet_top + 68.0 {
                            s.grabber_drag_start_y.get_or_insert(y0);
                            s.touch_body_drag = false;
                        }
                    } else {
                        self.latch_modal_touch_target(x0, y0, window);
                    }
                } else {
                    let d = event.delta.pixel_delta(px(SCROLL_LINE));
                    let x0 = f32::from(event.position.x) - f32::from(d.x);
                    let y0 = f32::from(event.position.y) - f32::from(d.y);
                    if self.touch_strokes.current() != crate::TouchStart::Content {
                        self.active_touch_owner = crate::TouchStrokeOwner::Page;
                    } else if self
                        .hits_touch_image_resize_handle(x0, y0, window)
                        .is_some()
                    {
                        self.active_touch_owner = crate::TouchStrokeOwner::ImageResize;
                    } else if self.hits_ready_audio_waveform(x0, y0).is_some() {
                        self.active_touch_owner = crate::TouchStrokeOwner::AudioScrub;
                    } else {
                        self.active_touch_owner = crate::TouchStrokeOwner::Page;
                    }
                }
            }
            if matches!(
                self.active_touch_owner,
                crate::TouchStrokeOwner::ImageResize | crate::TouchStrokeOwner::AudioScrub
            ) {
                return;
            }
            if self.active_touch_owner == crate::TouchStrokeOwner::ModalOverlay {
                if let Some((_, _, _, _, max_scroll)) = self.record_sheet_geometry(window) {
                    let drag_in_header = self
                        .database_record_sheet
                        .as_ref()
                        .is_some_and(|s| s.grabber_drag_start_y.is_some());
                    if !drag_in_header {
                        let (_, dy) =
                            blocksuite_editor::scroll::wheel_delta(event, self.window_size.1);
                        if let Some(s) = self.database_record_sheet.as_mut() {
                            s.scroll_fling = None;
                            let mut axis =
                                blocksuite_editor::scroll::ScrollAxis::new(s.scroll_y, max_scroll);
                            if axis.apply(dy) {
                                s.scroll_y = axis.offset;
                                cx.notify();
                            }
                        }
                    }
                } else {
                    let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, self.window_size.1);
                    match self.modal_touch_target {
                        crate::touch_interaction::ModalTouchTarget::CodeLangPicker => {
                            if dy != 0.0
                                && let Some(picker) = self.overlays.code_lang_picker_mut()
                                && picker.scroll_by_px(dy)
                            {
                                cx.notify();
                            }
                        }
                        crate::touch_interaction::ModalTouchTarget::SelectPopover => {
                            let _ = self.scroll_open_select_popover(dy, window, cx);
                        }
                        crate::touch_interaction::ModalTouchTarget::None => {
                            if !self.try_scroll_code_lang_picker(event, cx) {
                                let _ = self.try_scroll_database_popover(event, window, cx);
                            }
                        }
                    }
                }
                return;
            }
        }
        if self.database_record_sheet.is_some() {
            if let Some((_, _, _, _, max_scroll)) = self.record_sheet_geometry(window) {
                let drag_in_header = self
                    .database_record_sheet
                    .as_ref()
                    .is_some_and(|s| s.grabber_drag_start_y.is_some());
                if !drag_in_header {
                    let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, self.window_size.1);
                    if let Some(s) = self.database_record_sheet.as_mut() {
                        s.scroll_fling = None;
                        let mut axis =
                            blocksuite_editor::scroll::ScrollAxis::new(s.scroll_y, max_scroll);
                        if axis.apply(dy) {
                            s.scroll_y = axis.offset;
                            cx.notify();
                        }
                    }
                }
                return;
            }
            self.database_record_sheet = None;
            cx.notify();
        }
        if self.try_scroll_database_popover(event, window, cx)
            || self.try_scroll_code_lang_picker(event, cx)
        {
            return;
        }
        let from_touch = event.source == ui::ScrollSource::Touch;
        if self.has_scroll_blocking_input_popover()
            || (from_touch && self.touch_strokes.current() == crate::TouchStart::Blocked)
        {
            return;
        }
        if self.touch_selection_menu_open {
            self.touch_selection_menu_open = false;
            cx.notify();
        }
        let (raw_dx, raw_dy) = blocksuite_editor::scroll::wheel_delta(event, self.window_size.1);
        let (mut dx, mut dy) = (raw_dx, raw_dy);
        // On Windows/Linux, Shift+wheel delivers a vertical delta with `modifiers.shift`:
        // convert it to horizontal scroll for wide tables, code blocks, and databases.
        let shift_horizontal = event.source != ui::ScrollSource::Touch
            && event.modifiers.shift
            && dx.abs() < f32::EPSILON
            && dy.abs() > f32::EPSILON;
        if shift_horizontal {
            dx = dy;
            dy = 0.0;
        }
        // Single-source axis latch shared by Touch and precise Magic Trackpad gestures
        // (scheduler-clocked, 160 ms idle reset). Discrete wheel notches bypass latching.
        let now_ms = self.now_ms(cx);
        let (latched_dx, latched_dy) = self.scroll_axis_latch.filter(event, dx, dy, now_ms);
        let covered = from_touch && self.touch_strokes.current() == crate::TouchStart::Covered;
        dx = if covered { 0.0 } else { latched_dx };
        dy = latched_dy;
        // Horizontal scroll over a touch database view tab strip scrolls the tab strip.
        let mut changed = false;
        let mut horizontal_consumed = false;
        if dx != 0.0
            && self.form_factor.is_touch_form_factor()
            && let Some(layout) = self.flow_layout()
        {
            let geom = self.current_page_geometry(self.window_size.0);
            let (wx, wy) = self.window_to_page_world(event.position, geom.column_x);
            if let Some(block) = layout.blocks.iter().find(|b| {
                b.body.kind == crate::block_flow::FlowKind::Database
                    && b.rect().contains(wx, wy)
                    && (wy - b.y) >= 34.0
                    && (wy - b.y) <= 82.0
            }) {
                let block_id = block.block_id.clone();
                let (cur_px, max_px) = self.flow.database_view_tabs_metrics(&block_id);
                let logical_dx = if window.layout_direction().is_rtl() {
                    -dx
                } else {
                    dx
                };
                if max_px > 0.0
                    && self
                        .flow
                        .database_state
                        .scroll_view_tabs_from(&block_id, cur_px, logical_dx, max_px)
                {
                    changed = true;
                    horizontal_consumed = true;
                }
            }
        }
        // Split-axis routing: dx scrolls unwrapped code/table/database blocks without swallowing dy.
        let mut vertical_consumed = false;
        if !horizontal_consumed
            && let Some((snapshot, layout)) = self.snapshot.clone().zip(self.flow_layout())
        {
            let scene = self.overlay_scene(
                &snapshot,
                &layout,
                window.layout_direction(),
                None,
                &self.flow.local_collapsed,
            );
            let outcome = self.overlays.scroll_code_split(
                &scene,
                f32::from(event.position.x),
                f32::from(event.position.y),
                dx,
                dy,
            );
            if outcome.changed {
                changed = true;
            }
            horizontal_consumed = outcome.consumed_x;
            vertical_consumed = outcome.consumed_y;
        }
        // When a non-touch horizontal gesture hits the horizontal edge (not consumed), chain
        // the original vertical component to the page (overscroll-behavior: auto).
        if !vertical_consumed
            && !horizontal_consumed
            && event.source != ui::ScrollSource::Touch
            && !shift_horizontal
            && dy == 0.0
            && raw_dy != 0.0
        {
            dy = raw_dy;
        }
        if !vertical_consumed && dy != 0.0 {
            let mut page_axis =
                blocksuite_editor::scroll::ScrollAxis::new(self.scroll_y, self.max_scroll);
            if page_axis.apply(dy) {
                self.scroll_y = page_axis.offset;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }
}

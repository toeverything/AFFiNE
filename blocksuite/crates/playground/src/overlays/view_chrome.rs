use blocksuite_playground_doc::read::PageSnapshot;
use ui::{AnyElement, Context, Window};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowLayout, PagePaint},
    directory::linked_surface_ref_owner,
    theme::Palette,
};

use super::{OverlayScene, OverlayScreenTransform, SelectionFormat, ToolbarSubmenu};

impl PlaygroundView {
    pub(crate) fn overlay_scene<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        layout: &'a std::rc::Rc<FlowLayout>,
        direction: ui::Direction,
        selection: Option<&'a SelectionFormat>,
        local_collapsed: &'a std::collections::BTreeSet<String>,
    ) -> OverlayScene<'a> {
        self.overlay_scene_with_transform(
            snapshot,
            layout,
            direction,
            selection,
            None,
            local_collapsed,
        )
    }

    pub(crate) fn overlay_scene_with_transform<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        layout: &'a std::rc::Rc<FlowLayout>,
        direction: ui::Direction,
        selection: Option<&'a SelectionFormat>,
        screen_transform: Option<OverlayScreenTransform>,
        local_collapsed: &'a std::collections::BTreeSet<String>,
    ) -> OverlayScene<'a> {
        let focused_code_block = self.focused_code_block_id(layout);
        let selected_code_block = self.selected_code_block_id(layout);
        let selected_image_block = self.selected_image_block_id(layout);
        let selected_attachment_block = self.selected_attachment_block_id(layout);
        let selected_bookmark_block = self.selected_bookmark_block_id(layout);
        let selected_embed_block = self.selected_embed_block_id(layout).or_else(|| {
            self.shown_surface_ref_block_id(layout)
                .filter(|_| screen_transform.is_none())
        });
        let selected_callout_block = self.selected_callout_block_id(layout);
        let selected_latex_block = self.selected_latex_block_id(layout);
        let topbar_height = self.topbar_height();
        let bottom_toolbar_inset = self.overlays.keyboard_toolbar_extra_inset(
            self.window_size.1,
            topbar_height,
            self.ime_insets.last_bottom,
        );
        let (dx, dy) = self.view_window_offset();
        let screen_transform = screen_transform.map(|t| OverlayScreenTransform {
            origin: (t.origin.0 - dx, t.origin.1 - dy),
            pivot: (t.pivot.0 - dx, t.pivot.1 - dy),
            ..t
        });
        let surface_ref_owner = selected_embed_block
            .and_then(|id| linked_surface_ref_owner(snapshot, self.doc_directory(), id));
        OverlayScene {
            snapshot,
            surface_ref_owner,
            layout,
            geometry: self.current_page_geometry(self.window_size.0),
            window: self.window_size,
            pane_origin: self.pane_origin(),
            bottom_inset: self.ime_insets.last_bottom,
            bottom_toolbar_inset,
            scroll_y: blocksuite_editor::scroll::snap_device_pixel(
                self.scroll_y,
                self.last_scale_factor,
            ),
            direction,
            locale: self.locale,
            form_factor: self.form_factor,
            default_code_line_numbers: self.default_code_line_numbers,
            is_touch: self.is_touch_host(),
            focused_code_block,
            selected_code_block,
            selected_image_block,
            can_download_blobs: self
                .toolbar_can_download(selected_attachment_block.and_then(|id| snapshot.block(id))),
            can_reload_attachment: selected_attachment_block
                .is_some_and(|id| self.can_reload_attachment(id)),
            selected_attachment_block,
            selected_bookmark_block,
            selected_embed_block,
            selected_callout_block,
            selected_latex_block,
            selection,
            selection_inside_callout: self.overlays.toolbar_submenu()
                == Some(ToolbarSubmenu::TurnInto)
                && self.format_selection_inside_callout(snapshot, layout),
            screen_transform,
            suppress_floating_format_buttons: self.native_selection_ui,
            page_readonly: self.mode == PlaygroundMode::Page && self.page_readonly,
            local_collapsed,
            topbar_height,
            audio_ui: self.audio.ui_state(),
        }
    }

    /// Resolve the active Page-mode selection format when popovers/toolbars may show.
    pub(super) fn page_overlay_selection_format(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<SelectionFormat> {
        // The toolbar waits for a plain selection drag to finish.
        let drag_hides_toolbar = self.editor.dragging
            && (self.editor.drag_mode == crate::editor_session::DragSelectionMode::Character
                || self.editor.drag_moved);
        (!self.page_readonly && !drag_hides_toolbar && !self.page_find_has_focus(window, cx))
            .then(|| {
                self.selection_format(layout)
                    .or_else(|| self.standalone_link_selection_format(layout))
                    .or_else(|| self.table_cell_selection_format(layout))
            })
            .flatten()
    }

    /// Build what the overlays draw inside the page viewport for this frame, and the
    /// per-block paint state.
    pub(crate) fn overlay_page_layer(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (PagePaint, Vec<AnyElement>) {
        let Some(snapshot) = self.snapshot.clone() else {
            self.page_frame_selection_format = None;
            return Default::default();
        };
        let now_ms = self.now_ms(cx);
        let selection = self.page_overlay_selection_format(layout, window, cx);
        self.page_frame_selection_format = Some(selection.clone());
        if !self.page_readonly {
            self.sync_link_popup_for_caret(layout, now_ms);
        }
        // This also confirms a popup that the caret just opened, because no other frame may follow.
        self.sync_hover_link_popup(now_ms);
        self.overlays.set_database_readonly(self.database_readonly);
        self.overlays
            .set_comment_enabled(self.can_comment_selection());
        let local_collapsed = self.flow.local_collapsed.clone();
        let viewport = crate::block_flow::PageViewport {
            column_x: self.current_page_geometry(self.window_size.0).column_x,
            height: self.window_size.1,
            scroll_y: blocksuite_editor::scroll::snap_device_pixel(
                self.scroll_y,
                self.last_scale_factor,
            ),
        };
        self.sync_audio_for_page(&snapshot, layout, viewport, cx);
        let scene = self.overlay_scene(
            &snapshot,
            layout,
            window.layout_direction(),
            selection.as_ref(),
            &local_collapsed,
        );
        let input = self.link_input_state();
        let mut layer = self
            .overlays
            .page_layer(&scene, palette, now_ms, window, cx);
        // The toolbar, and its link field with it, goes when the selection does.
        self.notify_link_input_change(input.as_ref(), self.link_input_state().as_ref(), window);
        if self.overlays.slash_menu().is_none() {
            self.editor.slash_trigger = None;
            self.slash_preview_timer = None;
        }
        if self.overlays.linked_doc_menu().is_none()
            && self.overlays.linked_doc_date_picker().is_none()
        {
            self.editor.linked_doc_trigger = None;
        }
        layer
            .0
            .focused_comment
            .clone_from(&self.comment_hooks.focused);
        self.apply_selection_highlights(layout, &mut layer.0);
        self.paint_link_underline(&mut layer.0);
        self.apply_audio_page_paint(&mut layer.0);
        layer
    }

    pub(crate) fn apply_selection_highlights(
        &self,
        layout: &FlowLayout,
        paint: &mut crate::block_flow::PagePaint,
    ) {
        for block_id in &self.editor.block_selection {
            paint
                .blocks
                .entry(block_id.clone())
                .or_default()
                .block_selected = true;
        }
        let Some(sel) = self.editor.selection.as_ref().filter(|s| !s.empty()) else {
            return;
        };
        let Some((start, end, start_idx, end_idx, _)) = sel.ordered(layout) else {
            return;
        };
        if start_idx == end_idx {
            if start.offset() < end.offset() {
                paint
                    .blocks
                    .entry(start.block_id.clone())
                    .or_default()
                    .text_selection = Some(start.offset()..end.offset());
            }
            return;
        }
        paint
            .blocks
            .entry(start.block_id.clone())
            .or_default()
            .text_selection = Some(start.offset()..u64::MAX);
        for block in &layout.blocks[start_idx + 1..end_idx] {
            paint
                .blocks
                .entry(block.block_id.clone())
                .or_default()
                .text_selection = Some(0..u64::MAX);
        }
        if end.offset() > 0 {
            paint
                .blocks
                .entry(end.block_id.clone())
                .or_default()
                .text_selection = Some(0..end.offset());
        }
    }
}

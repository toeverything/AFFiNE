use std::{ops::Range, time::Duration};

use blocksuite_playground_doc::read::PageSnapshot;
use ui::{AnyElement, ClipboardItem, Context, KeyDownEvent, MouseDownEvent, Window};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout, PagePaint},
    directory::linked_surface_ref_owner,
    editor_session::{DocPoint, DocumentSelection},
    theme::Palette,
};

use super::*;

/// Glue between the overlays and the view: input in, edits out through the editor's
/// document session.
impl PlaygroundView {
    /// Popovers, hover and block-control state of the Page view.
    pub fn overlays(&self) -> &Overlays {
        &self.overlays
    }

    pub(crate) fn overlay_scene<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        layout: &'a FlowLayout,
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
        layout: &'a FlowLayout,
        direction: ui::Direction,
        selection: Option<&'a SelectionFormat>,
        screen_transform: Option<OverlayScreenTransform>,
        local_collapsed: &'a std::collections::BTreeSet<String>,
    ) -> OverlayScene<'a> {
        let focused_code_block = self.focused_code_block_id(layout);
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
        let avail_win_h = (self.window_size.1 - self.ime_insets.last_bottom).max(topbar_height);
        let bottom_toolbar_inset = self.overlays.keyboard_toolbar_reserved_height(avail_win_h);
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
            form_factor: self.form_factor,
            is_touch: self.is_touch_host(),
            focused_code_block,
            selected_image_block,
            can_download_blobs: self
                .toolbar_can_download(selected_attachment_block.and_then(|id| snapshot.block(id))),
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
        }
    }

    /// Feed one event to the overlays and carry out what it asks for: document edits
    /// (each one undo step, sent to the live room), the clipboard, timers. Pointer
    /// listeners route through here, and so do hosts and tests that open the slash menu
    /// or set the selection.
    pub fn dispatch_overlay(
        &mut self,
        event: OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.link_input_state();
        self.dispatch_overlay_event(event, window, cx);
        self.sync_link_input(input, window, cx);
    }

    /// What the platform's text input sees of the link field: nothing while it is closed.
    pub(crate) fn link_input_state(
        &self,
    ) -> Option<(String, Range<usize>, bool, Option<Range<usize>>)> {
        let field = self.overlays.active_text_field()?;
        let (selection, reversed) = field.shown_selection();
        Some((field.text(), selection, reversed, field.marked_range()))
    }

    /// Tell the platform's text input (AppKit, the browser's mirror element) that the
    /// link field opened, closed, or changed its text, selection or composition since
    /// `before`: the field and the document take turns being the view's text input.
    pub(crate) fn sync_link_input(
        &mut self,
        before: Option<(String, Range<usize>, bool, Option<Range<usize>>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let after = self.link_input_state();
        if before != after {
            if after.is_some() {
                self.context_paste_task = None;
                self.context_menu_target = None;
                if before.is_none() {
                    self.keyboard_toolbar_dismissed = false;
                    window.request_virtual_keyboard();
                }
            }
            if before.is_some() && after.is_none() {
                self.reset_caret_blink(cx);
            }
            window.notify_text_input_changed(&self.editor_focus);
            window.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(super) fn dispatch_overlay_event(
        &mut self,
        event: OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.closes_block_submenu() && self.overlays.close_block_submenu() {
            cx.notify();
        }
        match &event {
            OverlayEvent::OpenImageLightbox(_) => {
                self.dismiss_all_database_authoring(None, cx);
                // The modal lightbox ends any caption or cell edit under it.
                self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
            }
            OverlayEvent::SetSelection(selection) => {
                self.editor.dragging = false;
                self.pending_media_pick = None;
                self.cancel_image_resize_drag();
                self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
                let now_ms = self.now_ms(cx);
                self.overlays.close_link_field();
                self.overlays.close_equation_editor_at(now_ms);
                self.overlays.close_bookmark_prompt_at(now_ms);
                self.equation_snapshot = None;
                self.last_link_popup_caret = None;
                match selection {
                    Some(selection) => {
                        self.keyboard_toolbar_dismissed = false;
                        self.select_document_range(
                            DocumentSelection {
                                anchor: DocPoint::new(
                                    &selection.block_id,
                                    selection.start_utf16 as u64,
                                ),
                                focus: DocPoint::new(
                                    &selection.block_id,
                                    selection.end_utf16 as u64,
                                ),
                            },
                            window,
                            cx,
                        );
                    }
                    None => {
                        // Peers stop showing the caret, and a typed slash menu has no
                        // caret left to filter by.
                        self.editor.selection = None;
                        self.clear_block_selection_fields();
                        self.overlays.set_keyboard_toolbar_visible(false);
                        self.announce_selection(cx);
                        self.sync_slash_trigger(cx);
                        self.sync_linked_doc_trigger(cx);
                        window.notify_text_selection_changed(&self.editor_focus);
                        cx.notify();
                    }
                }
                return;
            }
            OverlayEvent::DragStart(block_id) => {
                if self.mode == PlaygroundMode::Page && self.page_readonly {
                    return;
                }
                self.editor.dragging = false;
                let now_ms = self.now_ms(cx);
                let dragged_ids = self.resolve_multi_drag_ids(block_id);
                self.overlays
                    .start_drag(block_id.clone(), dragged_ids, now_ms);
                cx.notify();
                return;
            }
            OverlayEvent::DragHandlePress { block_id, anchor } => {
                if self.mode == PlaygroundMode::Page && self.page_readonly {
                    return;
                }
                self.editor.dragging = false;
                let now_ms = self.now_ms(cx);
                let dragged_ids = self.resolve_multi_drag_ids(block_id);
                // Use the canvas coordinates of the pointer moves, not window coordinates.
                let (x, y) =
                    self.window_to_canvas_local(ui::point(ui::px(anchor.0), ui::px(anchor.1)));
                let anchor = (x, y + self.topbar_height());
                self.overlays.start_drag_with_anchor(
                    block_id.clone(),
                    dragged_ids,
                    Some(anchor),
                    now_ms,
                );
                cx.notify();
                return;
            }
            OverlayEvent::TableCellMouseDown {
                block_id,
                row_id,
                column_id,
                screen_pos,
                click_count,
                shift,
            } => {
                self.focus_table_cell_pointer(
                    block_id.clone(),
                    row_id.clone(),
                    column_id.clone(),
                    Some(*screen_pos),
                    *click_count,
                    *shift,
                    window,
                    cx,
                );
                return;
            }
            OverlayEvent::EditCaption { block_id } => {
                self.focus_caption(block_id.clone(), None, 1, false, window, cx);
                return;
            }
            OverlayEvent::CaptionMouseDown {
                block_id,
                screen_pos,
                click_count,
                shift,
            } => {
                self.focus_caption(
                    block_id.clone(),
                    Some(*screen_pos),
                    *click_count,
                    *shift,
                    window,
                    cx,
                );
                return;
            }
            OverlayEvent::CodeMoreAction { block_id, action } => {
                self.handle_code_more_action(block_id.clone(), action.clone(), window, cx);
                return;
            }
            _ if self.handle_embed_and_code_event(&event, window, cx) => return,
            _ if self.handle_attachment_and_pdf_viewer_event(&event, window, cx) => return,
            _ if self.handle_bookmark_and_callout_event(&event, window, cx) => return,
            _ if self.handle_context_menu_event(&event, window, cx) => return,
            _ if self.handle_linked_doc_event(&event, window, cx) => return,
            _ if self.handle_link_popup_event(&event, window, cx) => return,
            _ if self.handle_mobile_and_rich_event(&event, window, cx) => return,
            _ => {}
        }
        let now_ms = self.now_ms(cx);
        let target = self.active_overlay_target();
        let direction = window.layout_direction();
        let capture_equation = matches!(
            event,
            OverlayEvent::OpenEquationEditor { .. }
                | OverlayEvent::CloseEquationEditor
                | OverlayEvent::EquationApply
        );
        let effects = match &target {
            Some((snapshot, layout, transform)) => {
                let local_collapsed = self.flow.local_collapsed.clone();
                let scene = self.overlay_scene_with_transform(
                    snapshot,
                    layout,
                    direction,
                    None,
                    *transform,
                    &local_collapsed,
                );
                self.overlays.handle(event, Some(&scene), now_ms)
            }
            None => self.overlays.handle(event, None, now_ms),
        };
        if capture_equation {
            self.capture_equation_snapshot();
        }
        self.apply_overlay_effects(effects, window, cx);
    }

    /// Schedule a one-shot 800 ms scheduler wakeup so the Slash preview card appears
    /// automatically on desktop without requiring an extra pointer move.
    pub(crate) fn schedule_slash_preview_timer(&mut self, cx: &mut Context<Self>) {
        if self.is_touch_host() {
            self.slash_preview_timer = None;
            return;
        }
        let delay = Duration::from_millis(SLASH_PREVIEW_DELAY_MS as u64);
        self.slash_preview_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if this.overlays.slash_menu().is_some() {
                    cx.notify();
                }
            });
        }));
    }

    /// Carry out the effects of an event or key. Returns whether a key was consumed.
    pub(super) fn apply_overlay_effects(
        &mut self,
        effects: OverlayEffects,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        for edit in effects.edits {
            let res = match edit {
                DocEdit::Slash {
                    block_id,
                    command,
                    typed,
                } if command.is_extended() => {
                    self.run_extended_slash_command(&block_id, command, typed, window, cx)
                }
                DocEdit::TurnInto(command)
                    if !self.editor.block_selection.is_empty()
                        && !matches!(command, SlashCommand::Equation | SlashCommand::Callout) =>
                {
                    self.convert_selected_blocks(command, window, cx)
                        .map(|_| ())
                }
                other => self.run_overlay_edit(other, window, cx),
            };
            if let Err(error) = res {
                eprintln!("overlay edit: {error}");
            }
        }
        if let Some((block_id, kind, url, remove_empty_block)) = effects.embed_insert
            && let Err(error) =
                self.insert_embed_after_block(&block_id, kind, url, remove_empty_block, window, cx)
        {
            eprintln!("overlay embed insert: {error}");
        }
        if let Some(text) = effects.clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if let Some(generation) = effects.copied_timer {
            self.show_timed_context_toast("Copied to clipboard", cx);
            self.copied_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(COPIED_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.overlays.copied_expired(generation) {
                        cx.notify();
                    }
                });
            }));
        }
        let mut handled = effects.handled;
        if effects.paste {
            match cx.read_from_clipboard() {
                Some(item) => {
                    if let Some(text) = item.text() {
                        self.overlays.link_insert(&text);
                    }
                }
                // A browser hands a paste over as an event of its own, and only when the
                // key keeps its default action; that event reaches the link field through
                // the input handler.
                None => handled = false,
            }
        }
        if let Some(action) = effects.context_menu_action {
            let menu_target = self.context_menu_target.take();
            self.execute_context_menu_action(action, menu_target, window, cx);
        }
        if let Some(block_id) = effects.select_block {
            self.select_from_drag_handle(block_id, window, cx);
        }
        if let Some(ids) = effects.set_block_selection {
            self.set_block_selection(ids, false, window, cx);
        }
        if let Some(block_id) = effects.toggle_local_collapse {
            self.toggle_local_collapse_state(block_id.clone(), cx);
            self.rehome_caret_if_hidden_by_collapse(&block_id, window, cx);
        }
        if effects.slash_preview_timer {
            self.schedule_slash_preview_timer(cx);
        }
        if self.overlays.slash_menu().is_none() {
            self.editor.slash_trigger = None;
            self.slash_preview_timer = None;
        }
        if self.overlays.linked_doc_menu().is_none() {
            self.editor.linked_doc_trigger = None;
        }
        if effects.redraw {
            cx.notify();
        }
        handled
    }

    /// The primary button went down on the page: popovers that a click elsewhere
    /// dismisses go away, and the editor places the caret or starts a selection.
    pub(crate) fn page_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.doc_panel_tab.is_some() {
            self.doc_panel_tab = None;
            cx.notify();
        }
        let now_ms = self.now_ms(cx);
        let input = self.link_input_state();
        if self.overlays.equation_editor().is_some() {
            self.dispatch_overlay_event(OverlayEvent::EquationApply, window, cx);
        }
        if self.try_click_database_popover(
            f32::from(event.position.x),
            f32::from(event.position.y),
            window,
            cx,
        ) {
            return;
        }
        if self
            .database_input
            .as_ref()
            .is_some_and(|s| !s.target.is_popover_field())
            && let Some(off) =
                self.database_inline_character_index_for_point(event.position, window)
        {
            if self
                .database_input
                .as_ref()
                .is_some_and(|s| s.anchored.input.composing())
            {
                let _ = self.database_authoring_input_edit(window, cx, |a| a.input.unmark());
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            let _ = self.database_authoring_input_edit(window, cx, |a| {
                a.input.select(off..off);
                None
            });
            self.editor_focus.focus(window, cx);
            return;
        }
        let dismissed_calendar_block = self.database_input.as_ref().and_then(|s| {
            let block_id = s.target.block_id();
            (!s.target.is_popover_field()
                && self
                    .flow
                    .database_state
                    .state_for(block_id)
                    .authoring
                    .active_cell
                    .as_ref()
                    .is_some_and(|ed| ed.calendar_day_index.is_some()))
            .then(|| block_id.to_string())
        });
        self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
        self.overlays.pointer_pressed(now_ms);
        if self.overlays.equation_editor().is_none() {
            self.equation_snapshot = None;
        }
        self.sync_link_input(input, window, cx);
        self.pending_media_pick = None;
        self.cancel_image_resize_drag();
        self.editor.slash_trigger = None;
        self.editor.linked_doc_trigger = None;
        self.clear_block_selection_fields();
        if self.is_touch_host()
            && self
                .hit_expanded_control_halo(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    window,
                )
                .is_some()
        {
            return;
        }
        let mut in_page_margin = false;
        if let Some(layout) = self.flow_layout() {
            let (_, canvas_size) = self.canvas_rect(window);
            let geometry = self.current_page_geometry(f32::from(canvas_size.width));
            let (world_x, world_y) = self.window_to_page_world(event.position, geometry.column_x);
            if let Some((block_id, local_x, local_y)) = layout.blocks.iter().find_map(|block| {
                let r = block.rect();
                (block.body.kind == FlowKind::Database
                    && world_y >= r.y
                    && world_y <= r.bottom()
                    && world_x >= r.x - 20.0
                    && world_x <= r.right())
                .then(|| (block.block_id.clone(), world_x - r.x, world_y - r.y))
            }) {
                self.dismiss_all_database_authoring(Some(&block_id), cx);
                let prev_slot = self.database_input.as_ref().map(|s| s.target.clone());
                let consumed = self.dispatch_database_page_mouse_down(
                    &block_id,
                    local_x,
                    local_y,
                    event.click_count,
                    dismissed_calendar_block.as_deref() == Some(block_id.as_str()),
                    window,
                    cx,
                );
                if self.database_input.as_ref().is_some_and(|s| {
                    !s.target.is_popover_field()
                        && prev_slot.as_ref().is_none_or(|p| !p.same_slot(&s.target))
                }) {
                    self.place_database_inline_caret_at_point(event.position, window, cx);
                }
                self.show_database_readonly_toast_once(cx);
                // A cell that starts editing hides the hover buttons of its row this frame.
                self.refresh_database_hover(window, cx);
                if self.database_input.is_none() {
                    self.clear_body_selection(window, cx);
                    self.editor_focus.focus(window, cx);
                    if !consumed && self.database_readonly {
                        self.set_block_selection(vec![block_id], false, window, cx);
                    }
                } else {
                    self.editor_focus.focus(window, cx);
                }
                self.editor.dragging = false;
                cx.notify();
                return;
            }
            self.dismiss_all_database_authoring(None, cx);
            in_page_margin = event.click_count == 1
                && !event.modifiers.shift
                && self.is_in_page_margin(world_x, layout.width);
            if in_page_margin
                && layout
                    .blocks
                    .last()
                    .is_some_and(|last| world_y > last.rect().bottom())
            {
                self.editor_focus.focus(window, cx);
                self.arm_page_marquee(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    window,
                    cx,
                );
                return;
            }
            // Clicking a non-editable block (Bookmark, Image, Divider, Callout, Database body, Table frame)
            // or its horizontal row band selects that whole block into `block_selection` instead
            // of snapping the caret to a distant editable block. Clicking an empty Callout creates
            // and focuses a child paragraph so the user can type immediately.
            if let Some((non_editable_id, is_callout)) = layout.blocks.iter().find_map(|block| {
                (!block.editable()
                    && (block.rect().contains(world_x, world_y)
                        || (world_y >= block.rect().y && world_y <= block.rect().bottom())))
                .then(|| {
                    (
                        block.block_id.clone(),
                        matches!(block.body.kind, FlowKind::Callout),
                    )
                })
            }) {
                self.editor_focus.focus(window, cx);
                if is_callout && self.focus_or_create_callout_child(&non_editable_id, window, cx) {
                    return;
                }
                self.set_block_selection(vec![non_editable_id], false, window, cx);
                if in_page_margin {
                    self.arm_page_marquee(
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        window,
                        cx,
                    );
                }
                return;
            }
            // Clicking empty space below the last block focuses a trailing empty paragraph or
            // appends one (single undo step) instead of jumping back into an earlier code block.
            if event.click_count == 1
                && !event.modifiers.shift
                && let Some(last) = layout.blocks.last()
                && world_y > last.rect().bottom()
            {
                self.handle_click_below_last_block(last, window, cx);
                return;
            }
        }
        if event.click_count == 1
            && !event.modifiers.shift
            && (self.page_readonly || event.modifiers.secondary(cx))
            && let Some(page_id) = self.hit_inline_reference_at(
                f32::from(event.position.x),
                f32::from(event.position.y),
                window,
            )
        {
            self.open_linked_doc(&page_id, Some(window), cx);
            return;
        }
        let clicked_popup =
            if event.click_count == 1 && !event.modifiers.shift && !self.page_readonly {
                self.hit_link_popup_target_at(
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                    window,
                )
            } else {
                None
            };
        // On desktop, left-clicking an inline link opens the URL directly (matching BlockSuite
        // `affine-link.ts`), unless Alt is held to force caret placement inside the link.
        if !self.is_touch_host()
            && !event.modifiers.alt
            && let Some((LinkPopupTarget::Link { url, .. }, _)) = &clicked_popup
            && let Some(clean) = blocksuite_editor::clipboard::sanitize::sanitize_url(url)
                .filter(|u| !u.starts_with('#'))
        {
            self.link_hover_pending = None;
            self.link_hover_timer = None;
            self.overlays.close_link_popup(now_ms);
            self.open_editor_url(clean, cx);
            cx.notify();
            return;
        }
        let suppress_kb_for_popup =
            clicked_popup.is_some() && self.is_touch_host() && self.keyboard_toolbar_dismissed;
        let was_dismissed = self.keyboard_toolbar_dismissed;
        self.editor_mouse_down_with_keyboard(
            event,
            window,
            !self.page_readonly && !suppress_kb_for_popup,
            cx,
        );
        if in_page_margin {
            self.arm_page_marquee(
                f32::from(event.position.x),
                f32::from(event.position.y),
                window,
                cx,
            );
        }
        if suppress_kb_for_popup && was_dismissed {
            self.keyboard_toolbar_dismissed = true;
        }
        if let Some((target, anchor_world)) = clicked_popup {
            let now_ms = self.now_ms(cx);
            self.overlays
                .open_link_popup(target, anchor_world, false, now_ms);
            let rev = self.page().map_or(0, |p| p.revision());
            self.last_link_popup_caret = self
                .editor
                .selection
                .as_ref()
                .map(|s| (s.focus.clone(), rev));
        }
        cx.notify();
    }

    /// Offer a key to the linked-doc menu and overlay controls.
    pub(crate) fn overlay_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.handle_linked_doc_key_down(event, window, cx) {
            return true;
        }
        let now_ms = self.now_ms(cx);
        let secondary = event.keystroke.modifiers.secondary(cx);
        let input = self.link_input_state();
        self.overlays.set_database_readonly(self.database_readonly);
        let effects = self.overlays.key_down(&event.keystroke, secondary, now_ms);
        let handled = self.apply_overlay_effects(effects, window, cx);
        self.sync_link_input(input, window, cx);
        handled
    }

    /// Run an input-handler call on the toolbar's link field, if that field is open: it
    /// is then the view's text input, and the document's text, selection and composition
    /// stay as they are.
    pub(crate) fn link_input<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        call: impl FnOnce(&mut LinkBar) -> R,
    ) -> Option<R> {
        let input = self.link_input_state();
        let result = call(self.overlays.active_text_field_mut()?);
        self.sync_link_input(input, window, cx);
        Some(result)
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
            return Default::default();
        };
        let now_ms = self.now_ms(cx);
        // The toolbar waits for a plain drag to finish, opens immediately on double/triple
        // click until the pointer moves, and stays hidden in read-only mode.
        let drag_hides_toolbar = self.editor.dragging
            && (self.editor.drag_mode == crate::editor_session::DragSelectionMode::Character
                || self.editor.drag_moved);
        let selection = (!self.page_readonly && !drag_hides_toolbar)
            .then(|| {
                self.selection_format(layout)
                    .or_else(|| self.standalone_link_selection_format(layout))
                    .or_else(|| self.table_cell_selection_format(layout))
            })
            .flatten();
        if !self.page_readonly {
            self.sync_link_popup_for_caret(layout, now_ms);
        }
        self.overlays.set_database_readonly(self.database_readonly);
        let local_collapsed = self.flow.local_collapsed.clone();
        let scene = self.overlay_scene(
            &snapshot,
            layout,
            window.layout_direction(),
            selection.as_ref(),
            &local_collapsed,
        );
        let input = self.link_input_state();
        let layer = self
            .overlays
            .page_layer(&scene, palette, now_ms, window, cx);
        // The toolbar, and its link field with it, goes when the selection does.
        if input != self.link_input_state() {
            window.notify_text_input_changed(&self.editor_focus);
            window.notify_text_selection_changed(&self.editor_focus);
        }
        if self.overlays.slash_menu().is_none() {
            self.editor.slash_trigger = None;
            self.slash_preview_timer = None;
        }
        if self.overlays.linked_doc_menu().is_none() {
            self.editor.linked_doc_trigger = None;
        }
        layer
    }
}

//! Mobile `KeyboardToolbar`, touch word selection, PDF paging, table cell & link navigation.

mod actions;
mod database;
mod record_sheet;
pub(super) use super::InlineTargetEnd;
pub(crate) use actions::sha256_base64url;
pub use record_sheet::DatabaseRecordSheetState;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_batch3;
#[cfg(test)]
mod tests_batch3_extra;
#[cfg(test)]
mod tests_batch3_unified;
#[cfg(test)]
mod tests_database;
#[cfg(test)]
mod tests_database_interactions;
#[cfg(test)]
mod tests_edgeless_geometry;
#[cfg(test)]
mod tests_edgeless_layers;
#[cfg(test)]
mod tests_edgeless_parity;
#[cfg(test)]
mod tests_keyboard_ime;
#[cfg(test)]
mod tests_mindmap_and_embed;
#[cfg(test)]
mod tests_parity;
#[cfg(test)]
mod tests_record_sheet_touch;
#[cfg(test)]
mod tests_retest_fixes;
#[cfg(test)]
mod tests_sync;
#[cfg(test)]
mod tests_toolbar_chrome;
#[cfg(test)]
mod tests_touch_gestures;
#[cfg(test)]
mod tests_touch_ux;

use ui::{Context, Window, point, px};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection, word_range},
};

use super::*;

impl PlaygroundView {
    /// Sync per-frame undo/redo/indent/dedent and `autoShow` selection capabilities
    /// into `Overlays` for `KeyboardToolbar`.
    pub(crate) fn sync_keyboard_toolbar_state(&mut self) {
        let caps = KeyboardToolbarCapabilities {
            can_undo: self.page().is_some_and(|p| p.can_undo()),
            can_redo: self.page().is_some_and(|p| p.can_redo()),
            can_indent: self.can_indent_current_block(),
            can_dedent: self.can_dedent_current_block(),
            can_pick_images: self.can_pick_images(),
            can_pick_attachments: self.can_pick_attachments(),
            has_body_selection: self.editor.selection.is_some(),
            has_non_collapsed_selection: self.editor.selection.as_ref().is_some_and(|s| !s.empty()),
            snapshot_rev: self.doc_rev,
        };
        self.overlays.set_database_readonly(self.database_readonly);
        self.overlays.set_keyboard_toolbar_capabilities(caps);
    }

    /// Handles mobile keyboard toolbar, PDF paging, table cell edit, embed doc open,
    /// and touch long-press word selection events. Returns `true` when consumed.
    pub(super) fn handle_mobile_and_rich_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::KeyboardToolbar(action) => {
                self.run_keyboard_toolbar_action(*action, window, cx);
                true
            }
            OverlayEvent::KeyboardToolbarPanelScroll(_) => {
                // The scroll limit keys the cached `More` items on the current snapshot revision.
                self.sync_keyboard_toolbar_state();
                false
            }
            OverlayEvent::InsertImageBytes { bytes, caption } => {
                let _ = self.insert_picked_image_bytes(bytes, caption, window, cx);
                true
            }
            OverlayEvent::InsertAttachmentBytes {
                name,
                mime_type,
                bytes,
            } => {
                let _ = self.insert_picked_attachment_bytes(&bytes, &name, &mime_type, window, cx);
                true
            }
            OverlayEvent::AttachmentPdfPage { block_id, delta } => {
                self.step_attachment_pdf_page(block_id, *delta, cx);
                true
            }
            OverlayEvent::OpenEmbedDoc { page_id } => {
                self.open_linked_doc(page_id, Some(window), cx);
                true
            }
            OverlayEvent::FocusTableCell {
                block_id,
                row_id,
                column_id,
                screen_pos,
            } => {
                self.focus_table_cell(
                    block_id.clone(),
                    row_id.clone(),
                    column_id.clone(),
                    *screen_pos,
                    window,
                    cx,
                );
                true
            }
            OverlayEvent::LongPressWord { x, y } => {
                self.long_press_word(*x, *y, window, cx);
                true
            }
            _ => false,
        }
    }

    fn run_keyboard_toolbar_action(
        &mut self,
        action: KeyboardToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
        {
            return;
        }
        if action.requires_body_selection() && self.editor.selection.is_none() {
            return;
        }
        let block_id = self
            .editor
            .selection
            .as_ref()
            .map(|sel| sel.focus.block_id.clone());
        match action {
            KeyboardToolbarAction::ToggleMorePanel => {
                self.overlays
                    .toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::More);
                cx.notify();
            }
            KeyboardToolbarAction::OpenTextSubToolbar => {
                self.overlays.open_keyboard_text_subtoolbar();
                cx.notify();
            }
            KeyboardToolbarAction::BackToMainToolbar => {
                self.overlays.close_keyboard_text_subtoolbar();
                cx.notify();
            }
            KeyboardToolbarAction::ToggleTurnIntoPanel => {
                self.overlays
                    .toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::TurnInto);
                cx.notify();
            }
            KeyboardToolbarAction::ToggleHighlightPanel => {
                self.overlays
                    .toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::Highlight);
                cx.notify();
            }
            KeyboardToolbarAction::Undo => {
                let _ = self.history(false, window, cx);
            }
            KeyboardToolbarAction::Redo => {
                let _ = self.history(true, window, cx);
            }
            KeyboardToolbarAction::Bold => {
                let _ = self.format_mark("bold", window, cx);
            }
            KeyboardToolbarAction::Italic => {
                let _ = self.format_mark("italic", window, cx);
            }
            KeyboardToolbarAction::Underline => {
                let _ = self.format_mark("underline", window, cx);
            }
            KeyboardToolbarAction::Strike => {
                let _ = self.format_mark("strike", window, cx);
            }
            KeyboardToolbarAction::InlineCode => {
                let _ = self.format_mark("code", window, cx);
            }
            KeyboardToolbarAction::Link => {
                self.overlays.close_keyboard_toolbar_panel();
                self.open_link_bar_from_toolbar(window, cx);
            }
            KeyboardToolbarAction::InlineMath => {
                self.overlays.close_keyboard_toolbar_panel();
                self.insert_inline_math_from_toolbar(window, cx);
            }
            KeyboardToolbarAction::SetTextColor(color) => {
                let _ = self.format_color_mark("color", color.fg_css_var(), window, cx);
                self.overlays.close_keyboard_toolbar_panel();
                cx.notify();
            }
            KeyboardToolbarAction::SetBgColor(color) => {
                let _ = self.format_color_mark("background", color.bg_css_var(), window, cx);
                self.overlays.close_keyboard_toolbar_panel();
                cx.notify();
            }
            KeyboardToolbarAction::Slash(cmd) => {
                let Some(id) = block_id else {
                    return;
                };
                self.overlays.close_keyboard_toolbar_panel();
                if cmd.is_extended() {
                    let _ = self.run_extended_slash_command(&id, cmd, false, window, cx);
                } else {
                    let _ = self.run_slash_command(&id, cmd, false, window, cx);
                }
            }
            KeyboardToolbarAction::EquationBlock => {
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.insert_equation_block_from_toolbar(window, cx);
            }
            KeyboardToolbarAction::Table => {
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.insert_table_block_from_toolbar(window, cx);
            }
            KeyboardToolbarAction::Callout => {
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.insert_callout_block_from_toolbar(window, cx);
            }
            KeyboardToolbarAction::Image => {
                self.overlays.close_keyboard_toolbar_panel();
                self.trigger_image_picker_from_toolbar(cx);
            }
            KeyboardToolbarAction::Bookmark => {
                let Some(id) = block_id else {
                    return;
                };
                self.overlays.close_keyboard_toolbar_panel();
                self.dispatch_overlay(
                    OverlayEvent::OpenBookmarkPrompt { block_id: id },
                    window,
                    cx,
                );
            }
            KeyboardToolbarAction::Date(kind) => {
                let (utc_ms, tz_offset_min) = self.local_calendar_now(cx);
                let formatted =
                    actions::format_keyboard_toolbar_local_date(utc_ms, tz_offset_min, kind);
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.insert_toolbar_plain_text(&formatted, window, cx);
            }
            KeyboardToolbarAction::Indent => {
                let _ = self.edit_key("tab", false, window, cx);
            }
            KeyboardToolbarAction::Outdent => {
                let _ = self.edit_key("tab", true, window, cx);
            }
            KeyboardToolbarAction::Copy => {
                self.copy_toolbar_selection_or_block(cx);
            }
            KeyboardToolbarAction::Duplicate => {
                let _ = self.duplicate_current_block(window, cx);
            }
            KeyboardToolbarAction::Delete => {
                let _ = self.delete_current_block(window, cx);
            }
            KeyboardToolbarAction::Attachment | KeyboardToolbarAction::DatabaseTableView => {
                let Some(id) = block_id else { return };
                let command = if action == KeyboardToolbarAction::Attachment {
                    SlashCommand::Attachment
                } else {
                    SlashCommand::Database
                };
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.run_slash_command(&id, command, false, window, cx);
            }
            KeyboardToolbarAction::EmbedIframe
            | KeyboardToolbarAction::EmbedYoutube
            | KeyboardToolbarAction::EmbedGithub
            | KeyboardToolbarAction::EmbedFigma
            | KeyboardToolbarAction::EmbedLoom
            | KeyboardToolbarAction::DatabaseKanbanView => {
                let Some(id) = block_id else { return };
                let command = match action {
                    KeyboardToolbarAction::EmbedIframe => {
                        SlashCommand::Embed(SlashEmbedKind::Iframe)
                    }
                    KeyboardToolbarAction::EmbedYoutube => {
                        SlashCommand::Embed(SlashEmbedKind::Youtube)
                    }
                    KeyboardToolbarAction::EmbedGithub => {
                        SlashCommand::Embed(SlashEmbedKind::Github)
                    }
                    KeyboardToolbarAction::EmbedFigma => SlashCommand::Embed(SlashEmbedKind::Figma),
                    KeyboardToolbarAction::EmbedLoom => SlashCommand::Embed(SlashEmbedKind::Loom),
                    KeyboardToolbarAction::DatabaseKanbanView => SlashCommand::DatabaseKanban,
                    _ => unreachable!(),
                };
                self.overlays.close_keyboard_toolbar_panel();
                let _ = self.run_extended_slash_command(&id, command, false, window, cx);
            }
            KeyboardToolbarAction::Dismiss => {
                self.keyboard_toolbar_dismissed = true;
                self.overlays.set_keyboard_toolbar_visible(false);
                window.notify_text_selection_changed(&self.editor_focus);
                cx.notify();
            }
        }
        self.sync_keyboard_toolbar_state();
    }

    /// Whether the native mobile host should present the system software keyboard.
    pub fn wants_software_keyboard(&self) -> bool {
        if self.keyboard_toolbar_dismissed {
            return false;
        }
        match self.mode {
            crate::PlaygroundMode::Page => {
                !self.page_readonly
                    && (self.editor.selection.is_some()
                        || (!self.editor.block_selection.is_empty()
                            && self.keep_keyboard_on_block_selection)
                        || self.table_cell.is_some()
                        || self.caption_editor.is_some()
                        || self.database_input.is_some()
                        || self.overlays.active_text_field().is_some())
            }
            crate::PlaygroundMode::Edgeless => {
                !self.edgeless_readonly
                    && (self.edgeless.authoring.editing_spatial_block().is_some()
                        || self.edgeless.authoring.label_editor().is_some()
                        || self.caption_editor.is_some()
                        || self.overlays.active_text_field().is_some())
            }
        }
    }

    /// Notify the view when the host software keyboard is explicitly shown or hidden.
    pub fn set_software_keyboard_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible {
            self.keyboard_toolbar_dismissed = true;
            self.ime_insets.last_keyboard = 0.0;
            self.overlays.set_keyboard_toolbar_visible(false);
        } else {
            self.keyboard_toolbar_dismissed = false;
        }
        cx.notify();
    }

    /// Touch long-press at window coordinates `(x, y)`: selects the ICU word at that point,
    /// or selects the word inside a tapped table cell / selects a non-editable block (`L3`).
    pub fn long_press_word(&mut self, x: f32, y: f32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layout) = self.flow_layout() {
            let (_, canvas_size) = self.canvas_rect(window);
            let geom = self.current_page_geometry(f32::from(canvas_size.width));
            let (wx, wy) = self.window_to_page_world(point(px(x), px(y)), geom.column_x);
            if let Some(block) = layout
                .blocks
                .iter()
                .find(|b| !b.editable() && b.rect().contains(wx, wy))
            {
                if block.body.kind == crate::block_flow::FlowKind::Table {
                    let scroll_x = self.overlays.code_scroll_x(&block.block_id);
                    let lx = wx - block.x + scroll_x;
                    let ly = wy - block.y;
                    if let Some(hit) = block
                        .body
                        .table_cells
                        .iter()
                        .find(|c| c.rect.contains(lx, ly))
                    {
                        let (bid, rid, cid) = (
                            block.block_id.clone(),
                            hit.row_id.clone(),
                            hit.column_id.clone(),
                        );
                        self.focus_table_cell(bid, rid, cid, Some((x, y)), window, cx);
                        if let Some(cell) = self.table_cell.as_mut() {
                            let off = cell.input.focus() as u64;
                            let r = word_range(&cell.input.text, off);
                            cell.input.select(r.start as usize..r.end as usize);
                        }
                        self.table_cell_update_anchors();
                        cx.notify();
                        return;
                    }
                }
                self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
                self.editor_focus.focus(window, cx);
                self.set_block_selection(vec![block.block_id.clone()], false, window, cx);
                return;
            }
        }
        let Some(p) = self.input_point(point(px(x), px(y)), window) else {
            return;
        };
        self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
        let text = self.block_text(&p.block_id).unwrap_or("");
        let range = word_range(text, p.offset());
        self.editor.dragging = false;
        self.editor_focus.focus(window, cx);
        self.change_selection(
            DocumentSelection {
                anchor: DocPoint::new(&p.block_id, range.start),
                focus: DocPoint::new(&p.block_id, range.end),
            },
            window,
            cx,
        );
    }

    /// Focus the editor and place a collapsed caret at offset 0 of the first editable
    /// paragraph or list block (falling back to the page root title block).
    pub fn focus_first_text_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_document();
        let target_id = self.snapshot.as_ref().and_then(|snap| {
            fn find_first_text(
                nodes: &[blocksuite_playground_doc::read::BlockNode],
            ) -> Option<String> {
                for node in nodes {
                    match &node.content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph { .. }
                        | blocksuite_playground_doc::read::BlockContent::List { .. } => {
                            return Some(node.id.clone());
                        }
                        _ => {}
                    }
                    if let Some(found) = find_first_text(&node.children) {
                        return Some(found);
                    }
                }
                None
            }
            snap.root.as_ref().and_then(|root| {
                root.children
                    .iter()
                    .filter(|c| c.is_page_visible_note())
                    .find_map(|note| find_first_text(&note.children))
                    .or_else(|| Some(root.id.clone()))
            })
        });
        self.editor_focus.focus(window, cx);
        if let Some(block_id) = target_id {
            let caret = DocPoint::new(&block_id, 0);
            self.change_selection(
                DocumentSelection {
                    anchor: caret.clone(),
                    focus: caret,
                },
                window,
                cx,
            );
        }
    }

    pub(crate) fn copy_toolbar_selection_or_block(&mut self, cx: &mut Context<Self>) {
        if let Some(slice) = self.clipboard_slice() {
            crate::clipboard::write_slice(&slice, cx);
            return;
        }
        if let Some(id) = self.editor.selection.as_ref().map(|s| &s.focus.block_id)
            && let Some(text) = self.block_text(id)
        {
            cx.write_to_clipboard(ui::ClipboardItem::new_string(text.to_string()));
        }
    }

    pub(crate) fn insert_toolbar_plain_text(
        &mut self,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        self.page_mut()?.stop_capturing()?;
        self.editor.last_typing = None;
        self.replace_selection(sel, text, w, cx)?;
        self.page_mut()?.stop_capturing()?;
        Ok(())
    }

    /// Update the host form factor and apply Stage-1 capability defaults.
    pub fn set_form_factor(
        &mut self,
        form_factor: crate::FormFactor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let caps = crate::EditorCapabilities::for_form_factor(form_factor);
        let changed =
            self.form_factor != caps.form_factor || self.pointer_kind != caps.pointer_kind;
        self.form_factor = caps.form_factor;
        self.pointer_kind = caps.pointer_kind;
        self.page_readonly = self.page_readonly || caps.page_readonly;
        self.set_edgeless_readonly(caps.edgeless_readonly, window, cx);
        self.set_database_mobile_readonly(caps.database_readonly, cx);
        if caps.form_factor == crate::FormFactor::Desktop {
            self.overlays.set_keyboard_toolbar_visible(false);
            self.touch_selection_menu_open = false;
        }
        if changed {
            cx.notify();
        }
    }

    /// Whether Database-block mutations are gated read-only.
    pub fn database_readonly(&self) -> bool {
        self.database_readonly
    }

    /// Replace the active document with a fresh single-paragraph empty page and focus it.
    pub fn load_empty_page_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let Ok(mut state) = crate::room_client::DocState::new("local", 1) else {
            return;
        };
        let _ = state.workspace.initialize_meta();
        let _ = state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Untitled", 1_700_000_000_000);
        if let Ok(page) = state.workspace.ensure_page(crate::HOME_PAGE_ID) {
            let _ = page.add_block(
                "local-page",
                BlockSpec::Page {
                    title: "Untitled".to_string(),
                },
                None,
                None,
                1_000,
            );
            let _ = page.add_block(
                "local-note",
                BlockSpec::Note {
                    xywh: Some("[0,0,760,1180]".to_string()),
                },
                Some("local-page"),
                None,
                1_000,
            );
            let _ = page.add_block(
                "local-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("local-note"),
                None,
                1_000,
            );
        }
        self.set_document(state, cx);
        self.focus_first_text_block(window, cx);
    }

    /// Reload the built-in showcase document (focusing the first text block on desktop only;
    /// touch form factors leave body selection empty until an explicit editing tap).
    pub fn load_showcase_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(state) = crate::seed_showcase_doc() {
            self.set_document(state, cx);
            if self.form_factor.is_touch_form_factor() {
                self.editor_focus.focus(window, cx);
            } else {
                self.focus_first_text_block(window, cx);
            }
        }
    }

    /// Handle a platform Back button / predictive-back commit by closing the topmost
    /// sheet, modal, or transient overlay first. Returns `true` when consumed.
    pub fn handle_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.pdf_viewer.is_open() {
            self.close_pdf_viewer(cx);
            return true;
        }
        if self.close_database_record_sheet(cx) {
            return true;
        }
        let now_ms = self.now_ms(cx);
        if self.overlays.equation_editor().is_some() {
            self.overlays.close_equation_editor_at(now_ms);
            self.equation_snapshot = None;
            window.notify_text_input_changed(&self.editor_focus);
            cx.notify();
            return true;
        }
        if let Some(sync_input) = self.overlays.dismiss_transient_for_back(now_ms) {
            if sync_input {
                window.notify_text_input_changed(&self.editor_focus);
            }
            cx.notify();
            return true;
        }
        if self.touch_selection_menu_open {
            self.touch_selection_menu_open = false;
            cx.notify();
            return true;
        }
        self.navigate_back(Some(window), cx)
    }

    /// Navigate to a linked document in the current workspace (or show a toast if absent).
    pub fn open_linked_doc(
        &mut self,
        page_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.last_opened_embed_doc = Some(page_id.to_string());
        if self.page_id.as_deref() == Some(page_id) {
            cx.notify();
            return true;
        }
        if self.state.workspace.page(page_id).is_some() {
            if let Some(prev) = self.page_id.clone() {
                self.nav_history.push(prev);
            }
            self.switch_active_page(page_id, window, true, cx);
            true
        } else if self.hide_chrome
            && self
                .doc_directory()
                .doc_preview(&crate::directory::EditorDocId::new(page_id))
                .is_some()
            && let Some(open) = &mut self.on_active_doc_changed
        {
            open(page_id);
            cx.notify();
            true
        } else {
            self.show_timed_context_toast("Linked document not found in this workspace.", cx);
            cx.notify();
            false
        }
    }

    /// Return to the previously visited workspace page if one exists on the navigation stack.
    pub fn navigate_back(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) -> bool {
        while let Some(prev) = self.nav_history.pop() {
            if self.state.workspace.page(&prev).is_some() {
                self.switch_active_page(&prev, window, true, cx);
                return true;
            }
        }
        false
    }
}

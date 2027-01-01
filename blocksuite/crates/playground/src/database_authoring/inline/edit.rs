//! Buffer mutations, type-to-edit entry, and session commit/discard for `affine:database`
//! inline inputs.

use blocksuite_editor::{
    database::{self, ParsedCellInput, parse_cell_draft},
    inline_input::{AnchoredInlineInput, TextSplice},
};
use ui::{Context, Window};

use crate::{PlaygroundView, overlays::InlineTargetEnd};

use super::{DatabaseInlineTarget, ViewTextField};

impl PlaygroundView {
    /// Apply a pure buffer mutation `f` to the active database inline [`AnchoredInlineInput`].
    /// For `LiveRichCell`, any returned [`TextSplice`] is immediately spliced into the live
    /// `Y.Text` (preserving all untouched formatting marks and `@reference` embeds).
    pub(crate) fn database_authoring_input_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AnchoredInlineInput) -> Option<TextSplice>,
    ) -> bool {
        let edit_ms = (self.now_ms(cx) as u64).max(1);
        let Some((block_id, is_inline_search)) = self
            .database_input
            .as_ref()
            .map(|s| (s.target.block_id().to_owned(), s.target.is_inline_search()))
        else {
            return false;
        };
        if !is_inline_search && self.is_database_block_write_readonly(&block_id) {
            self.database_input = None;
            cx.notify();
            return false;
        }
        let Some(session) = self.database_input.as_mut() else {
            return false;
        };
        session.last_edit_ms = edit_ms;
        let splice = f(&mut session.anchored);
        let display = session.anchored.input.display_text();
        let committed = session.anchored.input.text.clone();
        let target = session.target.clone();
        if splice.is_some() {
            session.dirty = true;
        }

        if target.tracks_text() {
            let before = splice
                .as_ref()
                .and_then(|_| self.page()?.encode_state_vector_v1().ok());
            let changed = splice.is_some_and(|(start, del, insert)| {
                self.splice_database_input(&target, (start, del, &insert), edit_ms)
            });
            if let Some(session) = self.database_input.as_mut()
                && let Some(page) = self
                    .page_id
                    .as_deref()
                    .and_then(|id| self.state.workspace.page(id))
            {
                session
                    .anchored
                    .update_anchors(|off| target.encode_anchor(page, off));
            }
            if changed {
                self.sync_after_database_mutation(before, cx);
            }
        }
        match &target {
            DatabaseInlineTarget::LiveRichCell { block_id, .. } => {
                let auth = self.flow.database_state.authoring_mut(block_id);
                if let Some(ed) = auth.active_cell.as_mut() {
                    ed.draft = display;
                    ed.error = None;
                }
            }
            DatabaseInlineTarget::ScalarCell {
                block_id, initial, ..
            } => {
                if let Some(session) = self.database_input.as_mut() {
                    session.dirty = committed != *initial;
                }
                let auth = self.flow.database_state.authoring_mut(block_id);
                if let Some(ed) = auth.active_cell.as_mut() {
                    ed.draft = display;
                    ed.error = None;
                }
            }
            DatabaseInlineTarget::ColumnRename {
                block_id, initial, ..
            } => {
                if let Some(session) = self.database_input.as_mut() {
                    session.dirty = committed != *initial;
                }
                let auth = self.flow.database_state.authoring_mut(block_id);
                if let Some(menu) = auth.column_menu.as_mut() {
                    menu.rename_draft = display;
                }
            }
            DatabaseInlineTarget::SelectFilter { block_id, .. } => {
                let auth = self.flow.database_state.authoring_mut(block_id);
                if auth.option_menu.is_some() {
                    auth.option_menu_active_index = None;
                }
                if let Some(ed) = auth.active_cell.as_mut()
                    && ed.select_filter != display
                {
                    ed.select_filter = display;
                    if auth.option_menu.is_none() {
                        auth.select_scroll_y = 0.0;
                        auth.select_active_index = 0;
                    }
                }
            }
            DatabaseInlineTarget::FilterValue { block_id } => {
                let auth = self.flow.database_state.authoring_mut(block_id);
                auth.filter_draft.value = display;
            }
            DatabaseInlineTarget::ViewField { block_id, field } => match field {
                ViewTextField::Search => {
                    self.flow
                        .database_state
                        .set_search_query(block_id, &display);
                    self.prune_database_row_selection(block_id);
                    // The `Search` control resizes with the query under a resting pointer.
                    self.database_hover.target = None;
                }
                ViewTextField::GroupName => {
                    self.flow
                        .database_state
                        .authoring_mut(block_id)
                        .group_name_draft = display;
                }
            },
            DatabaseInlineTarget::ViewRename { block_id, .. } => {
                if let Some(menu) = self
                    .flow
                    .database_state
                    .authoring_mut(block_id)
                    .view_menu
                    .as_mut()
                {
                    menu.name_draft = display;
                }
            }
            DatabaseInlineTarget::DatabaseMenuTitle { block_id } => {
                if let Some(menu) = self
                    .flow
                    .database_state
                    .authoring_mut(block_id)
                    .database_menu
                    .as_mut()
                {
                    menu.title_has_text = !display.is_empty();
                }
            }
            DatabaseInlineTarget::DatabaseTitle { .. }
            | DatabaseInlineTarget::RecordTitle { .. } => {}
        }

        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Start editing the focused non-editing Table cell when printable text arrives, replacing its
    /// existing content (mirrors BlockSuite `0.27.5` `handleCharStartEdit`).
    pub(crate) fn start_database_cell_edit_with_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if text.is_empty() || text.chars().all(char::is_control) {
            return false;
        }
        if !self.open_focused_database_cell_for_typing(window, cx) {
            return false;
        }
        self.database_authoring_input_edit(window, cx, |a| {
            a.input.select_all();
            a.input.replace(None, text)
        })
    }

    /// Start editing the focused non-editing Table cell when IME composition begins, marking the
    /// existing content as the preedit replacement range so canceling IME restores the cell.
    pub(crate) fn start_database_cell_edit_with_mark(
        &mut self,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if text.is_empty() {
            return false;
        }
        if !self.open_focused_database_cell_for_typing(window, cx) {
            return false;
        }
        self.database_authoring_input_edit(window, cx, |a| {
            a.input.select_all();
            a.input.mark(None, text, selected);
            None
        })
    }

    fn open_focused_database_cell_for_typing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.database_input.is_some()
            || self.editor.selection.is_some()
            || !self.editor.block_selection.is_empty()
            || self.is_database_write_readonly()
        {
            return false;
        }
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        if self.is_database_block_write_readonly(&block_id)
            || !self.database_navigation_ready(&block_id)
            || !self.is_database_table_view(&block_id)
        {
            return false;
        }
        let ui = self.flow.database_state.state_for(&block_id);
        if !ui.selected_rows.is_empty() {
            return false;
        }
        let Some((_, column_id)) = ui.focused_cell else {
            return false;
        };
        let col_type = {
            let Some(db_data) = self.database_data(&block_id) else {
                return false;
            };
            if column_id == "title" {
                "title".to_string()
            } else {
                let Some(col) = db_data.columns.iter().find(|c| c.id == column_id) else {
                    return false;
                };
                col.column_type.clone()
            }
        };
        if !matches!(
            col_type.as_str(),
            "title" | "rich-text" | "number" | "progress" | "link" | "select" | "multi-select"
        ) {
            return false;
        }
        if !self.dispatch_database_navigation(
            &block_id,
            database::DatabaseNavKey::Enter,
            window,
            cx,
        ) || self.database_input.is_none()
        {
            return false;
        }
        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
        }
        true
    }

    fn finish_database_mutation(
        &mut self,
        mutated: bool,
        before_sv: Option<Vec<u8>>,
        cx: Option<&mut Context<Self>>,
    ) {
        if mutated && let Some(cx_ref) = cx {
            self.sync_after_database_mutation(before_sv, cx_ref);
        } else if mutated {
            self.refresh_document();
        }
    }

    /// Exit any active database inline editing target cleanly (called from
    /// `PlaygroundView::finish_inline_targets`).
    ///
    /// - `CommitPreedit`: commits any in-flight IME preedit (splicing `LiveRichCell` if present).
    /// - `DiscardPreedit`: cancels any uncommitted IME preedit without splicing `LiveRichCell`.
    /// - Both modes persist already-committed `ScalarCell` / `ColumnRename` draft text when dirty
    ///   and writable, then close `active_cell` and popover fields.
    pub(crate) fn finish_database_inline_session(
        &mut self,
        end: InlineTargetEnd,
        cx: Option<&mut Context<Self>>,
    ) -> bool {
        let Some(mut session) = self.database_input.take() else {
            return false;
        };
        let block_id = session.target.block_id().to_string();
        let unmark_splice = match end {
            InlineTargetEnd::DiscardPreedit => {
                session.anchored.input.cancel_preedit();
                None
            }
            InlineTargetEnd::CommitPreedit => {
                let s = session.anchored.input.unmark();
                if s.is_some() {
                    session.dirty = true;
                }
                s
            }
        };
        if !self.is_database_block_write_readonly(&block_id) {
            let now_ms = cx
                .as_ref()
                .map(|c| self.now_ms(c) as u64)
                .unwrap_or(session.last_edit_ms)
                .max(1);
            let offset_at = self.utc_offset_resolver();
            match &session.target {
                DatabaseInlineTarget::DatabaseTitle { .. }
                | DatabaseInlineTarget::DatabaseMenuTitle { .. }
                | DatabaseInlineTarget::LiveRichCell { .. }
                | DatabaseInlineTarget::RecordTitle { .. } => {
                    if let Some((start, del, insert)) = unmark_splice {
                        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                        let mutated = self.splice_database_input(
                            &session.target,
                            (start, del, &insert),
                            now_ms,
                        );
                        self.finish_database_mutation(mutated, before_sv, cx);
                    }
                }
                DatabaseInlineTarget::ScalarCell {
                    block_id,
                    row_id,
                    column_id,
                    col_type,
                    initial,
                } => {
                    let final_text = session.anchored.input.text();
                    if (session.dirty || final_text != initial.as_str())
                        && let Ok(ParsedCellInput::Cell(spec)) =
                            parse_cell_draft(col_type, final_text, &offset_at)
                    {
                        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                        let mutated = self.page_mut().is_ok_and(|page| {
                            page.set_database_cell_value(block_id, row_id, column_id, spec, now_ms)
                                .ok()
                                .flatten()
                                .is_some()
                        });
                        self.finish_database_mutation(mutated, before_sv, cx);
                    }
                }
                DatabaseInlineTarget::ViewRename {
                    block_id,
                    view_id,
                    initial,
                } => {
                    let name = session.anchored.input.text();
                    if name != initial {
                        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                        let mutated = self.page_mut().is_ok_and(|page| {
                            database::rename_view(page, block_id, view_id, name, now_ms)
                                .is_ok_and(|changed| changed)
                        });
                        self.finish_database_mutation(mutated, before_sv, cx);
                    }
                }
                DatabaseInlineTarget::ColumnRename {
                    block_id,
                    column_id,
                    initial,
                } => {
                    let trimmed = session.anchored.input.text().trim();
                    if !trimmed.is_empty() && trimmed != initial.as_str() {
                        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                        let mutated = self.page_mut().is_ok_and(|page| {
                            page.rename_database_column(block_id, column_id, trimmed, now_ms)
                                .ok()
                                .flatten()
                                .is_some()
                        });
                        self.finish_database_mutation(mutated, before_sv, cx);
                    }
                }
                DatabaseInlineTarget::SelectFilter { block_id, .. } => {
                    if self
                        .flow
                        .database_state
                        .state_for(block_id)
                        .authoring
                        .option_menu
                        .is_some()
                        && let Some(data) = self.database_data(block_id).cloned()
                    {
                        if let Some(ed) = self
                            .flow
                            .database_state
                            .authoring_mut(block_id)
                            .active_cell
                            .as_mut()
                        {
                            ed.select_filter = session.anchored.input.text().to_string();
                        }
                        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                        let mutated = self
                            .page_id
                            .as_deref()
                            .and_then(|id| self.state.workspace.page_mut(id))
                            .and_then(|page| {
                                database::save_option(
                                    page,
                                    &mut self.flow.database_state,
                                    block_id,
                                    &data,
                                    None,
                                    now_ms,
                                )
                                .ok()
                            })
                            .is_some_and(|r| r.doc_mutated);
                        self.finish_database_mutation(mutated, before_sv, cx);
                    }
                }
                DatabaseInlineTarget::FilterValue { .. }
                | DatabaseInlineTarget::ViewField { .. } => {}
            }
        }
        if let Some(sheet) = self.database_record_sheet.as_mut() {
            sheet.title_editing = false;
        }
        self.flow
            .database_state
            .authoring_mut(&block_id)
            .dismiss_popovers();
        self.flow.database_state.mark_dirty(&block_id);
        true
    }
}

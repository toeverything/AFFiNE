//! Unified `AnchoredInlineInput` session for all `affine:database` text inputs (`title` and
//! `rich-text` live `Y.Text` cells, validated scalar cells, column rename, select filter, and
//! filter value).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::{
    block_flow::InlineLayout,
    database::{
        self, ActiveToolbarPanel, FilterPanelStep, ParsedCellInput, filter_op_takes_no_arg,
        normalize_operator_for_column_type, parse_cell_draft,
    },
    inline_input::{AnchoredInlineInput, TextSplice},
};
use blocksuite_playground_doc::read::BlockContent;
use ui::{Context, Window};

use crate::{PlaygroundView, overlays::InlineTargetEnd};

pub(crate) use super::inline_target::{DatabaseInlineTarget, ViewTextField};

pub(crate) type InlineLayoutCacheKey = (String, bool, u32, u32, u32, u32, [u32; 4]);

#[derive(Clone, Default)]
pub(crate) struct InlineLayoutCache(
    pub(crate) RefCell<Option<(InlineLayoutCacheKey, Rc<InlineLayout>)>>,
);

impl std::fmt::Debug for InlineLayoutCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineLayoutCache")
            .field("populated", &self.0.borrow().is_some())
            .finish()
    }
}

/// Active inline editing session for a database cell or popover text field, backed directly by
/// [`AnchoredInlineInput`].
#[derive(Clone, Debug)]
pub(crate) struct DatabaseInlineSession {
    pub(crate) target: DatabaseInlineTarget,
    pub(crate) anchored: AnchoredInlineInput,
    pub(crate) scroll_x: Cell<f32>,
    pub(crate) laid_cache: InlineLayoutCache,
    pub(crate) dirty: bool,
    pub(crate) last_edit_ms: u64,
}

impl PlaygroundView {
    /// Mutate the transient desktop authoring state for `block_id`, synchronize unified inline
    /// input state, and schedule a repaint.
    pub fn update_database_authoring(
        &mut self,
        block_id: &str,
        f: impl FnOnce(&mut blocksuite_editor::database::DatabaseAuthoringState),
        cx: &mut Context<Self>,
    ) {
        f(self.flow.database_state.authoring_mut(block_id));
        self.sync_database_authoring_input(None, cx);
        cx.notify();
    }

    /// Set the horizontal scroll offset of a wide `affine:database` block.
    pub fn scroll_database_x(&mut self, block_id: &str, scroll_x: f32, cx: &mut Context<Self>) {
        self.overlays.set_code_scroll_x(block_id, scroll_x);
        cx.notify();
    }

    /// Whether any active inline target (`table_cell` or `database_input`) is currently in an
    /// active IME composition preedit.
    pub(crate) fn has_inline_preedit(&self) -> bool {
        self.table_cell
            .as_ref()
            .is_some_and(|c| c.input.composing())
            || self
                .database_input
                .as_ref()
                .is_some_and(|d| d.anchored.input.composing())
    }

    /// Whether the page snapshot needs an inline preedit for a table or rich-text cell.
    pub(crate) fn inline_preedit_needs_snapshot(&self) -> bool {
        self.table_cell
            .as_ref()
            .is_some_and(|cell| cell.input.composing())
            || self.database_input.as_ref().is_some_and(|session| {
                matches!(session.target, DatabaseInlineTarget::LiveRichCell { .. })
                    && session.anchored.input.composing()
            })
    }

    /// Block id of whichever `affine:database` block currently has an open authoring popover or
    /// active inline editor.
    pub(crate) fn active_database_authoring_block(&self) -> Option<String> {
        for (block_id, st) in self.flow.database_state.states() {
            if st.more_views_open {
                return Some(block_id.clone());
            }
        }
        if self.is_database_write_readonly() {
            return None;
        }
        if let Some(session) = &self.database_input {
            return Some(session.target.block_id().to_string());
        }
        for (block_id, st) in self.flow.database_state.states() {
            let a = &st.authoring;
            if a.title_editing
                || a.database_menu.is_some()
                || a.view_menu.is_some()
                || a.column_menu.is_some()
                || a.row_menu.is_some()
                || a.lane_menu.is_some()
                || a.calc_menu.is_some()
                || a.active_cell.is_some()
                || a.toolbar_panel.is_some()
                || a.search_open
            {
                return Some(block_id.clone());
            }
        }
        self.flow
            .database_state
            .states()
            .find(|(id, _)| self.flow.database_state.has_table_focus(id))
            .map(|(id, _)| id.clone())
    }

    pub(super) fn desired_database_inline_target(
        &self,
    ) -> Option<(DatabaseInlineTarget, String, bool)> {
        if self.is_database_write_readonly() {
            return None;
        }
        if let Some(sheet) = &self.database_record_sheet
            && sheet.title_editing
        {
            let title = self
                .database_data(&sheet.block_id)
                .and_then(|db| {
                    let row = db.rows.iter().find(|r| r.row_id == sheet.row_id)?;
                    Some(row.title.plain.clone())
                })
                .unwrap_or_default();
            return Some((
                DatabaseInlineTarget::RecordTitle {
                    block_id: sheet.block_id.clone(),
                    row_id: sheet.row_id.clone(),
                },
                title,
                false,
            ));
        }
        for (block_id, st) in self.flow.database_state.states() {
            let a = &st.authoring;
            if a.title_editing {
                let title = self.database_data(block_id)?.title.plain.clone();
                return Some((
                    DatabaseInlineTarget::DatabaseTitle {
                        block_id: block_id.clone(),
                    },
                    title,
                    false,
                ));
            }
            if a.database_menu.as_ref().is_some_and(|m| m.title_focused) {
                let title = self.database_data(block_id)?.title.plain.clone();
                return Some((
                    DatabaseInlineTarget::DatabaseMenuTitle {
                        block_id: block_id.clone(),
                    },
                    title,
                    false,
                ));
            }
            if let Some(menu) = &a.view_menu {
                let name = self
                    .database_data(block_id)?
                    .views
                    .iter()
                    .find(|view| view.id == menu.view_id)?
                    .name
                    .clone();
                return Some((
                    DatabaseInlineTarget::ViewRename {
                        block_id: block_id.clone(),
                        view_id: menu.view_id.clone(),
                        initial: name,
                    },
                    menu.name_draft.clone(),
                    false,
                ));
            }
            if let Some(menu) = &a.column_menu {
                return Some((
                    DatabaseInlineTarget::ColumnRename {
                        block_id: block_id.clone(),
                        column_id: menu.column_id.clone(),
                        initial: menu.rename_draft.clone(),
                    },
                    menu.rename_draft.clone(),
                    false,
                ));
            }
            if let Some(ed) = &a.active_cell {
                if ed.col_type == "date" {
                    return None;
                }
                if matches!(ed.col_type.as_str(), "select" | "multi-select") {
                    return Some((
                        DatabaseInlineTarget::SelectFilter {
                            block_id: block_id.clone(),
                            row_id: ed.row_id.clone(),
                            column_id: ed.column_id.clone(),
                        },
                        ed.select_filter.clone(),
                        false,
                    ));
                }
                if matches!(ed.col_type.as_str(), "title" | "rich-text") {
                    return Some((
                        DatabaseInlineTarget::LiveRichCell {
                            block_id: block_id.clone(),
                            row_id: ed.row_id.clone(),
                            column_id: ed.column_id.clone(),
                            is_title: ed.col_type == "title",
                        },
                        ed.draft.clone(),
                        true,
                    ));
                }
                return Some((
                    DatabaseInlineTarget::ScalarCell {
                        block_id: block_id.clone(),
                        row_id: ed.row_id.clone(),
                        column_id: ed.column_id.clone(),
                        col_type: ed.col_type.clone(),
                        initial: ed.draft.clone(),
                    },
                    ed.draft.clone(),
                    false,
                ));
            }
            let field = if a.search_open {
                Some((ViewTextField::Search, &st.search_query))
            } else if a.toolbar_panel == Some(ActiveToolbarPanel::AddGroup) {
                Some((ViewTextField::GroupName, &a.group_name_draft))
            } else {
                None
            };
            if let Some((field, text)) = field {
                let block_id = block_id.clone();
                return Some((
                    DatabaseInlineTarget::ViewField { block_id, field },
                    text.clone(),
                    false,
                ));
            }
            if a.toolbar_panel == Some(ActiveToolbarPanel::Filter)
                && a.filter_step == FilterPanelStep::ConditionDraft
            {
                let col_type = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(block_id))
                    .and_then(|b| match &b.content {
                        BlockContent::Database(db) => db
                            .columns
                            .iter()
                            .find(|c| c.id == a.filter_draft.column_id)
                            .map(|c| c.column_type.as_str()),
                        _ => None,
                    })
                    .unwrap_or("title");
                let op = normalize_operator_for_column_type(
                    col_type,
                    &a.filter_draft.function,
                    &a.filter_draft.value,
                );
                if !filter_op_takes_no_arg(&op) {
                    return Some((
                        DatabaseInlineTarget::FilterValue {
                            block_id: block_id.clone(),
                        },
                        a.filter_draft.value.clone(),
                        false,
                    ));
                }
            }
        }
        None
    }

    /// Synchronize `self.database_input` with the active database authoring state and notify
    /// platform IME/text-input listeners whenever the active target opens, switches, or closes.
    pub(crate) fn sync_database_authoring_input(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let desired = self.desired_database_inline_target();
        let changed = match (&self.database_input, desired) {
            (Some(cur), Some((target, text, _))) if cur.target.same_slot(&target) => {
                if !target.tracks_text()
                    && !cur.anchored.input.composing()
                    && cur.anchored.input.text != text
                    && let Some(cur_mut) = self.database_input.as_mut()
                {
                    cur_mut.anchored =
                        AnchoredInlineInput::new(text, cur_mut.anchored.input.multiline);
                    cur_mut.scroll_x.set(0.0);
                    true
                } else {
                    false
                }
            }
            (_, Some((target, text, multiline))) => {
                if self.editor.selection.is_some() || !self.editor.block_selection.is_empty() {
                    if let Some(w) = window.as_deref_mut() {
                        self.clear_body_selection(w, cx);
                    } else {
                        self.editor.selection = None;
                        self.clear_block_selection_fields();
                        self.pending_media_pick = None;
                    }
                }
                let mut anchored = AnchoredInlineInput::new(text, multiline);
                // `0.27.5` `context-menu/input.ts:99`: database `⋯` menu focuses and selects all title text.
                if matches!(target, DatabaseInlineTarget::DatabaseMenuTitle { .. }) {
                    anchored.input.select_all();
                }
                if target.tracks_text()
                    && let Some(page) = self.page()
                {
                    anchored.update_anchors(|off| target.encode_anchor(page, off));
                }
                let opened_ms = (self.now_ms(cx) as u64).max(1);
                self.database_input = Some(DatabaseInlineSession {
                    target,
                    anchored,
                    scroll_x: Cell::new(0.0),
                    laid_cache: InlineLayoutCache::default(),
                    dirty: false,
                    last_edit_ms: opened_ms,
                });
                true
            }
            (Some(_), None) => {
                self.database_input = None;
                true
            }
            (None, None) => false,
        };
        if changed {
            if self.database_input.is_some() {
                self.clear_keyboard_dismissed_state();
            }
            self.reset_caret_blink(cx);
            if let Some(w) = window {
                if self.database_input.is_some() {
                    self.restore_software_keyboard(w);
                } else {
                    w.notify_text_selection_changed(&self.editor_focus);
                }
                w.notify_text_input_changed(&self.editor_focus);
            }
            cx.notify();
        }
    }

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
                if let Some(ed) = auth.active_cell.as_mut()
                    && ed.select_filter != display
                {
                    ed.select_filter = display;
                    auth.select_scroll_y = 0.0;
                    auth.select_active_index = 0;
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
        if !self.database_navigation_ready(&block_id) || !self.is_database_table_view(&block_id) {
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
        if !self.is_database_write_readonly() {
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
                        if mutated && let Some(cx_ref) = cx {
                            self.sync_after_database_mutation(before_sv, cx_ref);
                        } else if mutated {
                            self.refresh_document();
                        }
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
                        let mutated = if let Ok(page) = self.page_mut() {
                            page.set_database_cell_value(block_id, row_id, column_id, spec, now_ms)
                                .ok()
                                .flatten()
                                .is_some()
                        } else {
                            false
                        };
                        if mutated && let Some(cx_ref) = cx {
                            self.sync_after_database_mutation(before_sv, cx_ref);
                        } else if mutated {
                            self.refresh_document();
                        }
                    }
                }
                DatabaseInlineTarget::ViewRename {
                    block_id,
                    view_id,
                    initial,
                } => {
                    let name = session.anchored.input.text();
                    if name != initial {
                        let before = self
                            .page()
                            .and_then(|page| page.encode_state_vector_v1().ok());
                        if self.page_mut().is_ok_and(|page| {
                            database::rename_view(page, block_id, view_id, name, now_ms)
                                .is_ok_and(|changed| changed)
                        }) {
                            if let Some(cx) = cx {
                                self.sync_after_database_mutation(before, cx);
                            } else {
                                self.refresh_document();
                            }
                        }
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
                        let mutated = if let Ok(page) = self.page_mut() {
                            page.rename_database_column(block_id, column_id, trimmed, now_ms)
                                .ok()
                                .flatten()
                                .is_some()
                        } else {
                            false
                        };
                        if mutated && let Some(cx_ref) = cx {
                            self.sync_after_database_mutation(before_sv, cx_ref);
                        } else if mutated {
                            self.refresh_document();
                        }
                    }
                }
                DatabaseInlineTarget::SelectFilter { .. }
                | DatabaseInlineTarget::FilterValue { .. }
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
        true
    }
}

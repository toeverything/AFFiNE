//! Unified `AnchoredInlineInput` session for all `affine:database` text inputs (`title` and
//! `rich-text` live `Y.Text` cells, validated scalar cells, column rename, select filter, and
//! filter value).

mod edit;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::{
    block_flow::InlineLayout,
    database::{
        ActiveToolbarPanel, FilterPanelStep, filter_op_takes_no_arg,
        normalize_operator_for_column_type,
    },
    inline_input::AnchoredInlineInput,
};
use blocksuite_playground_doc::read::BlockContent;
use ui::{Context, Window};

use crate::PlaygroundView;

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
        if let Some(session) = &self.database_input
            && (session.target.is_inline_search()
                || !self.is_database_block_write_readonly(session.target.block_id()))
        {
            return Some(session.target.block_id().to_string());
        }
        for (block_id, st) in self.flow.database_state.states() {
            let a = &st.authoring;
            if a.search_open {
                return Some(block_id.clone());
            }
            if self.is_database_block_write_readonly(block_id) {
                continue;
            }
            if a.title_editing
                || a.database_menu.is_some()
                || a.view_menu.is_some()
                || a.column_menu.is_some()
                || a.row_menu.is_some()
                || a.lane_menu.is_some()
                || a.calc_menu.is_some()
                || a.active_cell.is_some()
                || a.toolbar_panel.is_some()
            {
                return Some(block_id.clone());
            }
        }
        self.flow
            .database_state
            .states()
            .find(|(id, _)| {
                !self.is_database_block_write_readonly(id)
                    && self.flow.database_state.has_table_focus(id)
            })
            .map(|(id, _)| id.clone())
    }

    pub(super) fn desired_database_inline_target(
        &self,
    ) -> Option<(DatabaseInlineTarget, String, bool)> {
        if let Some(sheet) = &self.database_record_sheet
            && sheet.title_editing
            && !self.is_database_block_write_readonly(&sheet.block_id)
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
            if self.is_database_block_write_readonly(block_id) {
                if a.search_open {
                    return Some((
                        DatabaseInlineTarget::ViewField {
                            block_id: block_id.clone(),
                            field: ViewTextField::Search,
                        },
                        st.search_query.clone(),
                        false,
                    ));
                }
                continue;
            }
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
}

//! Desktop interactive mouse, drag, keyboard, and IME wiring between [`PlaygroundView`]
//! and `blocksuite_editor::database` authoring controllers.

mod calendar_rows;
mod clipboard;
mod context_menu;
mod date_cell;
mod dnd;
mod dnd_grouped;
mod dnd_table;
mod geometry;
mod hover;
mod hover_ops;
mod inline;
mod inline_splice;
mod inline_target;
mod kanban_lane_drag;
mod keys;
mod paint;
mod paint_dnd;
mod paint_hover;
mod paint_hover_controls;
mod pointer;
mod popover_layout;
mod record_title;
mod snapshots;
mod table_drag;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_authoring_lifecycle;
#[cfg(test)]
mod tests_calendar_capsule_edit;
#[cfg(test)]
mod tests_dnd_grouped;
#[cfg(test)]
mod tests_dnd_lane_order;
#[cfg(test)]
mod tests_dnd_motion;
#[cfg(test)]
mod tests_group_title_parity;
#[cfg(test)]
mod tests_hover_and_cursors;
#[cfg(test)]
mod tests_hover_and_cursors_ops;
#[cfg(test)]
mod tests_inline_and_overflow;
#[cfg(test)]
mod tests_inline_and_popovers;
#[cfg(test)]
mod tests_kanban_active_cell;
#[cfg(test)]
mod tests_kanban_and_richtext;
#[cfg(test)]
mod tests_kanban_keyboard;
#[cfg(test)]
mod tests_kanban_picker;
#[cfg(test)]
mod tests_keyboard_reveal;
#[cfg(test)]
mod tests_number_format_menu;
#[cfg(test)]
mod tests_popover_snapshot_ids;
#[cfg(test)]
mod tests_popover_zorder;
#[cfg(test)]
mod tests_record_peek_edit;
#[cfg(test)]
mod tests_row_context_menu;
#[cfg(test)]
mod tests_row_edit_and_popover_hover;
#[cfg(test)]
mod tests_row_selection_scope;
#[cfg(test)]
mod tests_scalar_edgeless_calendar;
#[cfg(test)]
mod tests_select_option_menu;
#[cfg(test)]
mod tests_select_popover;
#[cfg(test)]
mod tests_sideways_scroll_controls;
#[cfg(test)]
mod tests_table_clipboard;
#[cfg(test)]
mod tests_table_drag;
#[cfg(test)]
mod tests_table_keys_and_clipboard;
#[cfg(test)]
mod tests_title_menus_and_keys;
#[cfg(test)]
mod tests_touch_row_ops;
#[cfg(test)]
mod tests_typed_cell_edit;
#[cfg(test)]
mod tests_view_controls;
#[cfg(test)]
mod tests_view_controls_board;
#[cfg(test)]
mod tests_view_controls_calc;
#[cfg(test)]
mod tests_view_controls_filter_ops;
#[cfg(test)]
mod tests_view_controls_parity;
#[cfg(test)]
mod tests_view_creation_parity;
#[cfg(test)]
mod tests_view_state_layout_reuse;

pub(crate) use dnd::DatabaseDropSettle;
pub(crate) use dnd_grouped::DatabaseDragState;
pub(crate) use hover::DatabaseHoverState;
pub(crate) use inline::{DatabaseInlineSession, DatabaseInlineTarget};
pub(crate) use paint_hover_controls::paint_calc_footer_hover_label;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, ColumnResizePreview, DatabaseAuthoringHitKind, ProgressScrubPreview},
    i18n::Key,
};
use blocksuite_playground_doc::read::{BlockContent, DatabaseData, PageSnapshot};
use ui::{Context, Window};

use crate::PlaygroundView;

/// The data of database `block_id` in `snap`. A caller that changes the view while it reads
/// the data borrows it from its own handle of the snapshot (`self.snapshot.clone()`).
pub(super) fn snapshot_database<'a>(
    snap: &'a PageSnapshot,
    block_id: &str,
) -> Option<&'a DatabaseData> {
    match &snap.block(block_id)?.content {
        BlockContent::Database(db) => Some(db),
        _ => None,
    }
}

pub(crate) enum RecordSlot<'a> {
    Field(&'a str),
    AddProperty,
}

impl PlaygroundView {
    /// Unified read-only gate for all `affine:database` write and authoring controls:
    /// true when database-level readonly (mobile Stage-1), Page-level readonly, or Edgeless
    /// readonly is active.
    pub(crate) fn is_database_write_readonly(&self) -> bool {
        self.database_readonly
            || self.flow.database_state.mobile_readonly
            || (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
    }

    /// Block-scoped write gate for `affine:database`: true when global database writes are
    /// read-only OR `block_id` lies inside a locked note or locked surface group.
    pub(crate) fn is_database_block_write_readonly(&self, block_id: &str) -> bool {
        self.is_database_write_readonly() || self.is_block_locked_in_subtree(block_id)
    }

    /// Dismiss open database popovers and drag previews on every database block except `keep_block`.
    pub(crate) fn dismiss_all_database_authoring(
        &mut self,
        keep_block: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let ids: Vec<String> = self
            .flow
            .database_state
            .states()
            .map(|(id, _)| id)
            .filter(|id| keep_block != Some(id.as_str()))
            .cloned()
            .collect();
        for id in ids {
            changed |= self.flow.database_state.clear_table_focus(&id);
            let st = self.flow.database_state.state_for(&id);
            let a = &st.authoring;
            if st.more_views_open
                || a.title_editing
                || a.database_menu.is_some()
                || a.view_menu.is_some()
                || a.column_menu.is_some()
                || a.row_menu.is_some()
                || a.lane_menu.is_some()
                || a.calc_menu.is_some()
                || a.active_cell.is_some()
                || a.toolbar_panel.is_some()
                || a.search_open
                || a.calendar_drag.is_some()
                || a.kanban_drag.is_some()
                || a.column_resize.is_some()
                || a.progress_preview.is_some()
            {
                let _ = self.flow.database_state.close_more_views(&id);
                let auth = self.flow.database_state.authoring_mut(&id);
                auth.dismiss_popovers();
                auth.calendar_drag = None;
                auth.kanban_drag = None;
                auth.column_resize = None;
                auth.progress_preview = None;
                changed = true;
            }
        }
        if keep_block.is_none() {
            if let Some(drag) = self.database_drag.take() {
                if let DatabaseDragState::ColumnResize {
                    block_id,
                    start_scroll_x: Some(sx),
                    ..
                } = drag
                {
                    self.overlays.set_code_scroll_x(&block_id, sx);
                }
                changed = true;
            }
            changed |= self.database_settle.take().is_some();
            changed |= self.clear_database_hover_fields();
        }
        if let Some(session) = self
            .database_input
            .take_if(|d| keep_block != Some(d.target.block_id()))
        {
            if matches!(session.target, DatabaseInlineTarget::RecordTitle { .. })
                && let Some(sheet) = self.database_record_sheet.as_mut()
            {
                sheet.title_editing = false;
            }
            // The layout of the session's block can show the preedit of the session.
            self.flow
                .database_state
                .mark_dirty(session.target.block_id());
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// The data of database `block_id` in the shown page snapshot, borrowed without a copy.
    pub(super) fn database_data(&self, block_id: &str) -> Option<&DatabaseData> {
        snapshot_database(self.snapshot.as_deref()?, block_id)
    }

    /// An owned copy of [`Self::database_data`], for callers that change the view while they
    /// read the data.
    pub(super) fn database_snapshot_data(&self, block_id: &str) -> Option<DatabaseData> {
        self.database_data(block_id).cloned()
    }

    fn database_block_local_coords(
        &self,
        block_id: &str,
        pos_x: f32,
        pos_y: f32,
        window: &Window,
    ) -> Option<(f32, f32)> {
        let (layout, transform) = self.database_flow_transform(window)?;
        let (fx, fy) = transform.screen_to_local(pos_x, pos_y);
        let r = layout.block(block_id)?.rect();
        Some((fx - r.x, fy - r.y))
    }

    pub(super) fn sync_after_database_mutation(
        &mut self,
        before_sv: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(sv) = before_sv
            && let Some(page_id) = self.page_id.clone()
            && let Some(page) = self.page()
            && let Ok(diff) = page.encode_diff_v1(&sv)
            && !diff.is_empty()
        {
            self.send_page_update(&page_id, diff);
        }
        self.refresh_document();
        cx.notify();
    }

    /// Dispatch a desktop writable click `(local_x, local_y)` against `block_id`'s authoring hit
    /// targets. Returns `true` when an authoring control consumed the click.
    pub(crate) fn try_click_database_authoring(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        click_count: usize,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.try_click_database_hover_ops(block_id, local_x, local_y, window.as_deref_mut(), cx)
        {
            return true;
        }
        let hits = self.flow.database_authoring_hits(block_id);
        if hits.is_empty() {
            return false;
        }
        let code_scroll = self
            .flow_layout()
            .and_then(|l| l.block(block_id).and_then(|b| b.body.code_scroll));
        let scroll_x = self.database_block_scroll_x(block_id, code_scroll);
        if self.is_database_block_write_readonly(block_id) {
            // Read-only mode still permits safe `OpenLinkUrl` clicks (matching `PointingHand`).
            if let Some(DatabaseAuthoringHitKind::OpenLinkUrl { url }) = hits
                .iter()
                .rev()
                .find(|h| {
                    matches!(h.kind, DatabaseAuthoringHitKind::OpenLinkUrl { .. })
                        && (!h.scrolls_x
                            || code_scroll.is_none_or(|cs| cs.area.contains(local_x, local_y)))
                        && h.rect.contains(
                            if h.scrolls_x {
                                local_x + scroll_x
                            } else {
                                local_x
                            },
                            local_y,
                        )
                })
                .map(|h| h.kind.clone())
            {
                self.last_opened_link_url = Some(url.clone());
                cx.open_url(&url);
                cx.notify();
                return true;
            }
            return false;
        }
        let hit = hits
            .iter()
            .rev()
            .find(|h| {
                if matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { .. }
                        | DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
                        | DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
                ) && self.database_drag.is_none()
                {
                    return false;
                }
                if h.scrolls_x
                    && let Some(cs) = code_scroll
                    && !cs.area.contains(local_x, local_y)
                {
                    return false;
                }
                let test_x = if h.scrolls_x {
                    local_x + scroll_x
                } else {
                    local_x
                };
                h.rect.contains(test_x, local_y)
            })
            .cloned();
        // A second press counts as a double click only on the cell of the first press.
        let press_cell = hit.as_ref().and_then(|h| match &h.kind {
            DatabaseAuthoringHitKind::EditCell {
                row_id, column_id, ..
            } => Some((block_id.to_string(), row_id.clone(), column_id.clone())),
            DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } => {
                Some((block_id.to_string(), row_id.clone(), "title".to_string()))
            }
            _ => None,
        });
        let same_cell = press_cell.is_some() && self.database_hover.last_press_cell == press_cell;
        let click_count = if same_cell { click_count } else { 1 };
        self.database_hover.last_press_cell = press_cell;

        let (pos_x, pos_y) = window
            .as_deref()
            .and_then(|w| {
                self.database_local_rect_to_screen(
                    block_id,
                    FlowRect::new(local_x, local_y, 1.0, 1.0),
                    false,
                    w,
                )
            })
            .map_or((local_x, local_y), |r| (r.x, r.y));

        // Left-edge Table row drag handle takes priority over EditCell so dragging rows never
        // accidentally focuses an inline text editor.
        if self.database_drag.is_none()
            && self.maybe_start_table_row_drag(block_id, local_x, local_y, pos_x, pos_y)
        {
            let _ = self.flow.database_state.close_more_views(block_id);
            if let Some(w) = window {
                self.editor_focus.focus(w, cx);
            }
            cx.notify();
            return true;
        }

        if hit.is_none()
            && self.database_drag.is_none()
            && code_scroll.is_none_or(|cs| cs.area.contains(local_x, local_y))
            && let Some(w) = window.as_deref_mut()
            && self.arm_kanban_lane_drag(block_id, local_x + scroll_x, local_y, pos_x, w)
        {
            self.editor_focus.focus(w, cx);
            self.clear_database_hover(cx);
            cx.notify();
            return true;
        }

        let Some(hit) = hit else {
            let click_x = local_x + scroll_x;
            self.maybe_arm_kanban_card_drag(
                block_id, local_x, local_y, click_x, pos_x, pos_y, None,
            );
            let st = self.flow.database_state.state_for(block_id);
            let dismissed_calendar_inline = st
                .authoring
                .active_cell
                .as_ref()
                .is_some_and(|ed| ed.calendar_day_index.is_some());
            if st.authoring.title_editing
                || st.authoring.database_menu.is_some()
                || st.authoring.view_menu.is_some()
                || st.authoring.column_menu.is_some()
                || st.authoring.row_menu.is_some()
                || st.authoring.lane_menu.is_some()
                || st.authoring.calc_menu.is_some()
                || st.authoring.active_cell.is_some()
                || st.authoring.toolbar_panel.is_some()
                || st.authoring.search_open
            {
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(window, cx);
                cx.notify();
                if dismissed_calendar_inline {
                    return true;
                }
            }
            return false;
        };

        let _ = self.flow.database_state.close_more_views(block_id);

        let click_x = if hit.scrolls_x {
            local_x + scroll_x
        } else {
            local_x
        };

        // Start interactive drags directly on pointer down (zero CRDT writes until pointer up).
        match &hit.kind {
            DatabaseAuthoringHitKind::ResizeColumnHandle {
                column_id,
                current_width_px,
            } => {
                let min_width = f32::from(
                    self.database_data(block_id)
                        .and_then(|db| db.columns.iter().find(|c| c.id == *column_id))
                        .map_or(
                            blocksuite_playground_doc::schema::DEFAULT_DATABASE_COLUMN_MIN_WIDTH,
                            |c| {
                                blocksuite_playground_doc::schema::min_database_column_width(
                                    &c.column_type,
                                )
                            },
                        ),
                );
                self.database_drag = Some(DatabaseDragState::ColumnResize {
                    block_id: block_id.to_string(),
                    column_id: column_id.clone(),
                    start_x: local_x,
                    start_scroll_x: self.overlays.explicit_code_scroll_x(block_id),
                    start_width: *current_width_px as f32,
                    min_width,
                });
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .column_resize = Some(ColumnResizePreview {
                    column_id: column_id.clone(),
                    preview_width_px: *current_width_px,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index } => {
                if click_count >= 2 {
                    let pos = ui::point(ui::px(pos_x), ui::px(pos_y));
                    return self.begin_calendar_event_inline_edit(
                        block_id,
                        row_id,
                        *day_index,
                        Some(pos),
                        window,
                        cx,
                    );
                }
                let origin_day = self
                    .calendar_event_range(block_id, row_id)
                    .map_or(*day_index, |range| range.0);
                let grabbed_day = self
                    .flow
                    .database_authoring_hits(block_id)
                    .iter()
                    .find_map(|h| match h.kind {
                        DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                            if h.rect.contains(local_x, local_y) =>
                        {
                            Some(day_index)
                        }
                        _ => None,
                    })
                    .unwrap_or(*day_index);
                let event_title = self
                    .database_data(block_id)
                    .and_then(|db| {
                        db.rows
                            .iter()
                            .find(|r| r.row_id == *row_id)
                            .map(|r| database::resolve_rich_text_plain(&r.title, &self.page_titles))
                    })
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| Key::EditorDatabaseCalendarEvent.t(self.locale).to_string());
                self.database_drag = Some(DatabaseDragState::CalendarReschedule {
                    block_id: block_id.to_string(),
                    row_id: row_id.clone(),
                    origin_day,
                    target_day: origin_day,
                    grab_day_offset: grabbed_day - origin_day,
                    source_chip_rect: hit.rect,
                    grab_offset_x: (local_x - hit.rect.x).clamp(0.0, hit.rect.w),
                    grab_offset_y: (local_y - hit.rect.y).clamp(0.0, hit.rect.h),
                    pointer_screen: (pos_x, pos_y),
                    start_screen: (pos_x, pos_y),
                    event_title,
                    promoted: false,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } => {
                if self.database_drag.is_none() {
                    return false;
                }
            }
            DatabaseAuthoringHitKind::SetProgress { row_id, column_id } => {
                // The press ends the cell editor or popover that is open, as any other cell
                // press does, before the progress cell takes the focus.
                self.finish_inline_targets(
                    crate::overlays::InlineTargetEnd::CommitPreedit,
                    window.as_deref_mut(),
                    Some(&mut *cx),
                );
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(window.as_deref_mut(), cx);
                self.start_database_progress_scrub(block_id, row_id, column_id, &hit, click_x, cx);
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                return true;
            }
            DatabaseAuthoringHitKind::EditCell {
                row_id, column_id, ..
            } if self.database_drag.is_none() => {
                self.maybe_arm_kanban_card_drag(
                    block_id,
                    local_x,
                    local_y,
                    click_x,
                    pos_x,
                    pos_y,
                    Some((hit.clone(), click_x)),
                );
                if self.database_drag.is_some() {
                    if let Some(w) = window {
                        self.editor_focus.focus(w, cx);
                    }
                    cx.notify();
                    return true;
                }
                // The press edits a Table cell at once, and a move from it drags an area.
                self.arm_table_area_drag(
                    block_id,
                    row_id,
                    column_id,
                    local_y,
                    (pos_x, pos_y),
                    false,
                );
            }
            DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                if self.database_drag.is_none() =>
            {
                self.maybe_arm_table_column_drag(
                    block_id,
                    column_id,
                    hit.rect,
                    click_x,
                    local_y,
                    pos_x,
                    pos_y,
                    Some((hit.clone(), click_x)),
                );
                if self.database_drag.is_some() {
                    if let Some(w) = window {
                        self.editor_focus.focus(w, cx);
                    }
                    cx.notify();
                    return true;
                }
            }
            DatabaseAuthoringHitKind::TableFillHandle => {
                if self.database_drag.is_none()
                    && self.arm_table_fill_drag(block_id, (pos_x, pos_y))
                {
                    if let Some(w) = window {
                        self.editor_focus.focus(w, cx);
                    }
                    cx.notify();
                }
                return true;
            }
            DatabaseAuthoringHitKind::OpenLinkUrl { url } => {
                self.last_opened_link_url = Some(url.clone());
                cx.open_url(url);
                cx.notify();
                return true;
            }
            _ => {}
        }

        self.dispatch_database_authoring_hit(block_id, &hit, click_x, window, cx)
    }

    pub(crate) fn start_database_progress_scrub(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        hit: &database::DatabaseAuthoringHit,
        click_x: f32,
        cx: &mut Context<Self>,
    ) {
        self.database_drag = Some(DatabaseDragState::ProgressScrub {
            block_id: block_id.to_string(),
            row_id: row_id.to_string(),
            column_id: column_id.to_string(),
            bar_x: hit.rect.x,
            bar_w: hit.rect.w,
            press_x: click_x,
            scrolls_x: hit.scrolls_x,
        });
        if self.database_record_sheet.is_none() {
            // A Table press selects the cell; only a drag sets the value.
            self.focus_database_table_cell(block_id, row_id, column_id, hit.rect.y + 1.0);
        } else {
            // A record sheet field edits its value at once: the press sets the value.
            self.flow
                .database_state
                .authoring_mut(block_id)
                .progress_preview = Some(ProgressScrubPreview {
                row_id: row_id.to_string(),
                column_id: column_id.to_string(),
                value: database::progress_from_bar_x(click_x, hit.rect.x, hit.rect.w),
            });
        }
        cx.notify();
    }

    /// Focus a Table cell that a press selects without an inline editor (a checkbox or a
    /// progress bar), so that `Enter` and the arrow keys continue from it. The cell takes the
    /// place of any checked rows, as a BlockSuite area selection replaces a row selection.
    /// `local_y` is a block-local point of the cell, which picks its group in a grouped Table.
    pub(crate) fn focus_database_table_cell(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        local_y: f32,
    ) {
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return;
        };
        let group = self.table_group_at(block_id, local_y);
        self.flow.database_state.clear_table_focus(block_id);
        self.flow.database_state.focus_table_cell(
            block_id,
            &db_data,
            (row_id.to_string(), column_id.to_string()),
            group.as_deref(),
        );
    }

    pub(crate) fn dispatch_database_authoring_hit(
        &mut self,
        block_id: &str,
        hit: &database::DatabaseAuthoringHit,
        click_x: f32,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.try_dispatch_database_menu_action(block_id, &hit.kind, window.as_deref_mut(), cx) {
            return true;
        }
        if let DatabaseAuthoringHitKind::CalendarAddRowOnDay { day_index } = &hit.kind {
            return self.add_database_calendar_row(block_id, None, *day_index, window, cx);
        }
        if hit.kind == DatabaseAuthoringHitKind::ToolbarNewRecord {
            return self.add_database_record_at_start(block_id, window, cx);
        }
        if let DatabaseAuthoringHitKind::OpenRowPeek { row_id } = &hit.kind {
            self.flow
                .database_state
                .authoring_mut(block_id)
                .dismiss_popovers();
            let is_desktop_peek =
                !self.form_factor.is_touch_form_factor() && self.window_size.0 >= 600.0;
            let linked_doc = is_desktop_peek
                .then(|| {
                    self.snapshot
                        .as_deref()
                        .and_then(|s| snapshot_database(s, block_id))
                        .and_then(|db| db.rows.iter().find(|r| r.row_id == *row_id))
                        .and_then(|r| crate::overlays::single_linked_doc_id(&r.title))
                })
                .flatten()
                .filter(|doc_id| match &self.custom_doc_directory {
                    Some(directory) => {
                        directory.has_doc(&crate::directory::EditorDocId::new(doc_id))
                    }
                    None => {
                        self.page_titles.contains_key(doc_id)
                            && self.state.workspace.page(doc_id).is_some()
                    }
                });
            if let (Some(doc_id), Some(w)) = (linked_doc, window) {
                self.clear_database_hover(cx);
                self.dispatch_open_doc_request(
                    crate::overlays::OpenDocRequest {
                        doc_id,
                        mode: None,
                        block_ids: Vec::new(),
                        element_ids: Vec::new(),
                        open_mode: crate::overlays::ReferenceOpenMode::CenterPeek,
                    },
                    w,
                    cx,
                );
                return true;
            }
            self.open_database_record_sheet(block_id, row_id, cx);
            self.clear_database_hover(cx);
            return true;
        }
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return false;
        };
        let keep_capturing = matches!(
            hit.kind,
            DatabaseAuthoringHitKind::KanbanAddRowInGroup { .. }
                | DatabaseAuthoringHitKind::KanbanAddRowAtStart { .. }
                | DatabaseAuthoringHitKind::KanbanLaneMenuAddCard { .. }
        );
        let before_sel = keep_capturing.then(|| self.selection_snapshot()).flatten();
        let now_ms = self.now_ms(cx) as u64;
        let offset_at = self.utc_offset_resolver();
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let outcome = {
            let Some(page) = self
                .page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page_mut(id))
            else {
                return false;
            };
            let _ = page.stop_capturing();
            let res = database::handle_authoring_hit(
                page,
                &mut self.flow.database_state,
                block_id,
                &db_data,
                hit,
                &offset_at,
                &self.page_titles,
                now_ms,
            );
            if keep_capturing {
                if let (Ok(r), Some(before)) = (&res, before_sel)
                    && r.doc_mutated
                {
                    let _ = page.set_undo_selection_snapshot(before);
                }
            } else {
                let _ = page.stop_capturing();
            }
            res
        };
        match outcome {
            Ok(res) if res.handled => {
                if let DatabaseAuthoringHitKind::EditCell {
                    row_id, col_type, ..
                } = &hit.kind
                    && col_type != "checkbox"
                    && self.database_record_sheet.is_none()
                {
                    let origin =
                        self.flow
                            .database_authoring_hits(block_id)
                            .iter()
                            .find_map(|card| match &card.kind {
                                DatabaseAuthoringHitKind::KanbanCardDragRegion {
                                    row_id: card_row,
                                    origin_bucket_key,
                                    ..
                                } if card_row == row_id
                                    && card.rect.contains(click_x, hit.rect.y + 1.0) =>
                                {
                                    Some(origin_bucket_key.clone())
                                }
                                _ => None,
                            });
                    if origin.is_some() {
                        self.flow
                            .database_state
                            .authoring_mut(block_id)
                            .kanban_cell_origin = origin;
                    }
                }
                let group = self.table_group_at(block_id, hit.rect.y + 1.0);
                self.flow
                    .database_state
                    .follow_active_cell(block_id, &db_data, group.as_deref());
                let mut window = window;
                if matches!(
                    hit.kind,
                    DatabaseAuthoringHitKind::View(database::DatabaseViewAction::ClearSearch)
                ) {
                    self.clear_database_search_hover(cx);
                }
                if self.database_block_has_popover(block_id) {
                    // The control under the pointer can change size once its popover opens.
                    self.overlays.hide_hover();
                    self.database_hover.target = None;
                }
                if let Some(w) = window.as_deref_mut() {
                    self.editor_focus.focus(w, cx);
                    if matches!(
                        &hit.kind,
                        DatabaseAuthoringHitKind::EditCell { col_type, .. } if col_type == "date"
                    ) {
                        self.clear_body_selection(w, cx);
                    }
                }
                if res.doc_mutated {
                    self.sync_after_database_mutation(before_sv, cx);
                } else {
                    cx.notify();
                }
                self.sync_database_authoring_input(window, cx);
                true
            }
            _ => false,
        }
    }
}

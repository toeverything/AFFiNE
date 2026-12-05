//! Keyboard navigation, control-key routing, and snapshot reconciliation for
//! [`PlaygroundView`]'s database authoring controller.

use blocksuite_editor::database::{self, DatabaseAuthoringKey, DatabaseNavKey};
use blocksuite_playground_doc::read::{BlockContent, DatabaseCellValue};
use ui::{Context, KeyDownEvent, Window};

use crate::PlaygroundView;

use super::{inline::DatabaseInlineTarget, snapshot_database};

impl PlaygroundView {
    /// Get the row and column of the focused Table cell.
    pub fn database_focused_cell(&self, block_id: &str) -> Option<(&str, &str)> {
        let state = self.flow.database_state.ui_state(block_id)?;
        let (row, column) = state.focused_cell.as_ref()?;
        Some((row, column))
    }

    /// Route control/navigation keys to an active database authoring input. Printable text and
    /// CJK IME composition enter exclusively via [`ui::EntityInputHandler`]. `Cmd/Ctrl+Z` /
    /// `Shift+Cmd/Ctrl+Z` dismiss popovers and pass through to native Undo/Redo.
    pub(crate) fn database_authoring_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let m = event.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let key = event.keystroke.key.as_str();
        if cmd && matches!(key, "z" | "y") {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(window),
                Some(cx),
            );
            let _ = self.flow.database_state.close_more_views(&block_id);
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            return false;
        }
        if self
            .database_input
            .as_ref()
            .is_some_and(|d| d.anchored.input.composing())
        {
            return false;
        }
        if key == "enter"
            && m.shift
            && self
                .database_input
                .as_ref()
                .is_some_and(|d| d.anchored.input.multiline)
        {
            return self.database_authoring_input_edit(window, cx, |a| a.input.replace(None, "\n"));
        }
        if cmd && key == "a" && self.database_input.is_some() {
            return self.database_authoring_input_edit(window, cx, |a| {
                a.input.select_all();
                None
            });
        }
        if self.database_input.is_none() && self.database_navigation_ready(&block_id) {
            if cmd && matches!(key, "c" | "v") && self.database_focused_cell(&block_id).is_some() {
                return self.database_clipboard_key(&block_id, key, cx);
            }
            let nav = if cmd && key == "a" {
                Some(DatabaseNavKey::SelectAll)
            } else {
                navigation_key(key, m.shift)
            };
            if let Some(nav) = nav {
                return self.dispatch_database_navigation(&block_id, nav, window, cx);
            }
        }
        if matches!(
            key,
            "backspace" | "delete" | "left" | "right" | "home" | "end" | "up" | "down"
        ) {
            if self.database_input.is_some() {
                return self.database_authoring_input_edit(window, cx, |a| {
                    a.input.key_with_modifiers(key, &m, cmd).flatten()
                });
            }
            return false;
        }
        let mapped = match key {
            "enter" => Some(DatabaseAuthoringKey::Enter),
            "tab" if m.shift => Some(DatabaseAuthoringKey::ShiftTab),
            "tab" => Some(DatabaseAuthoringKey::Tab),
            _ => None,
        };
        let Some(auth_key) = mapped else {
            return false;
        };
        if self.database_input.as_ref().is_some_and(|d| {
            matches!(
                d.target,
                DatabaseInlineTarget::DatabaseTitle { .. }
                    | DatabaseInlineTarget::LiveRichCell { .. }
                    | DatabaseInlineTarget::RecordBody { .. }
                    | DatabaseInlineTarget::RecordTitle { .. }
                    | DatabaseInlineTarget::ViewRename { .. }
            )
        }) && auth_key == DatabaseAuthoringKey::Enter
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                Some(window),
                Some(cx),
            );
            return true;
        }
        if self
            .flow
            .database_state
            .state_for(&block_id)
            .authoring
            .active_cell
            .is_some_and(|cell| cell.col_type == "date")
        {
            return true;
        }
        let handled = self.dispatch_database_authoring_key(&block_id, auth_key, cx);
        if handled {
            self.sync_database_authoring_input(Some(window), cx);
        }
        handled
    }

    pub(crate) fn dismiss_database_transient_on_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.database_drag.take().is_some() {
            let ids: Vec<_> = self
                .flow
                .database_state
                .states()
                .filter(|(_, state)| {
                    let auth = &state.authoring;
                    auth.column_resize.is_some()
                        || auth.progress_preview.is_some()
                        || auth.calendar_drag.is_some()
                        || auth.calendar_resize_end.is_some()
                        || auth.kanban_drag.is_some()
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                let auth = self.flow.database_state.authoring_mut(&id);
                auth.column_resize = None;
                auth.progress_preview = None;
                auth.calendar_drag = None;
                auth.calendar_resize_end = None;
                auth.kanban_drag = None;
            }
            self.clear_database_hover(cx);
            cx.notify();
            return true;
        }
        if self.database_record_sheet.is_some() && !self.record_input_active() {
            return self.close_database_record_sheet(cx);
        }
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        if self.flow.database_state.close_more_views(&block_id) {
            cx.notify();
            return true;
        }
        if self.database_input.as_ref().is_some_and(|d| {
            matches!(
                d.target,
                DatabaseInlineTarget::DatabaseTitle { .. }
                    | DatabaseInlineTarget::LiveRichCell { .. }
                    | DatabaseInlineTarget::RecordBody { .. }
                    | DatabaseInlineTarget::RecordTitle { .. }
                    | DatabaseInlineTarget::ViewRename { .. }
            )
        }) {
            return self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(window),
                Some(cx),
            );
        }
        if self.database_navigation_ready(&block_id) {
            return self.database_input.is_none()
                && self.dispatch_database_navigation(
                    &block_id,
                    DatabaseNavKey::Escape,
                    window,
                    cx,
                );
        }
        let clears_search = self
            .flow
            .database_state
            .state_for(&block_id)
            .authoring
            .toolbar_panel
            == Some(database::ActiveToolbarPanel::Search);
        if !self.dispatch_database_authoring_key(&block_id, DatabaseAuthoringKey::Escape, cx) {
            return false;
        }
        if clears_search {
            self.clear_database_search_hover(cx);
        }
        self.sync_database_authoring_input(Some(window), cx);
        true
    }

    pub(super) fn clear_database_search_hover(&mut self, cx: &mut Context<Self>) {
        self.database_hover.last_pointer = None;
        self.clear_database_hover(cx);
    }

    fn dispatch_database_authoring_key(
        &mut self,
        block_id: &str,
        key: DatabaseAuthoringKey,
        cx: &mut Context<Self>,
    ) -> bool {
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return false;
        };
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
            let res = match database::handle_view_popover_key(
                page,
                &mut self.flow.database_state,
                block_id,
                &db_data,
                &key,
                &offset_at,
                now_ms,
            ) {
                Ok(Some(res)) => Ok(res),
                Ok(None) => database::handle_authoring_key(
                    page,
                    &mut self.flow.database_state,
                    block_id,
                    &db_data,
                    &self.page_titles,
                    key,
                    &offset_at,
                    now_ms,
                ),
                Err(err) => Err(err),
            };
            let _ = page.stop_capturing();
            res
        };
        match outcome {
            Ok(res) if res.handled => {
                if res.doc_mutated {
                    self.sync_after_database_mutation(before_sv, cx);
                } else {
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    /// Whether `block_id` has a focused Table cell or checked rows and no popover that takes
    /// the keys first.
    pub(super) fn database_navigation_ready(&self, block_id: &str) -> bool {
        let st = self.flow.database_state.state_for(block_id);
        let a = &st.authoring;
        self.flow.database_state.has_table_focus(block_id)
            && !st.more_views_open
            && !a.title_editing
            && a.view_menu.is_none()
            && a.column_menu.is_none()
            && a.row_menu.is_none()
            && a.lane_menu.is_none()
            && a.calc_menu.is_none()
            && a.active_cell.is_none()
            && a.toolbar_panel.is_none()
    }

    /// Run a navigation key on the focused Table cell of `block_id` (see
    /// [`database::handle_navigation_key`]); `Enter` opens the inline editor of the cell.
    fn dispatch_database_navigation(
        &mut self,
        block_id: &str,
        key: DatabaseNavKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return false;
        };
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
            let res = database::handle_navigation_key(
                page,
                &mut self.flow.database_state,
                block_id,
                &db_data,
                &self.page_titles,
                key,
                &offset_at,
                now_ms,
            );
            let _ = page.stop_capturing();
            res
        };
        let Ok(res) = outcome else {
            return false;
        };
        self.flow
            .database_state
            .follow_active_cell(block_id, &db_data, None);
        if res.doc_mutated {
            self.sync_after_database_mutation(before_sv, cx);
        } else {
            cx.notify();
        }
        self.sync_database_authoring_input(Some(window), cx);
        res.handled
    }

    /// Keep only the checked rows and the focused cell that the Table `block_id` still shows
    /// (see [`database::DatabaseFlowState::prune_row_selection`]).
    pub(super) fn prune_database_row_selection(&mut self, block_id: &str) {
        let snap = self.snapshot.clone();
        if let Some(db) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) {
            let offset_at = self.utc_offset_resolver();
            self.flow.database_state.prune_row_selection(
                block_id,
                &db,
                &self.page_titles,
                &offset_at,
            );
        }
    }

    /// Reconcile open database authoring popovers and `self.database_input` after a snapshot
    /// refresh (Undo/Redo or remote collaborator edit).
    pub(crate) fn sync_database_authoring_from_snapshot(&mut self) {
        let states = self.flow.database_state.states();
        let block_ids: Vec<String> = states.map(|(id, _)| id.clone()).collect();
        let offset_at = self.utc_offset_resolver();
        for bid in block_ids {
            let db_opt = self
                .snapshot
                .as_ref()
                .and_then(|s| s.block(&bid))
                .and_then(|n| match &n.content {
                    BlockContent::Database(db) => Some(db.clone()),
                    _ => None,
                });
            let Some(db) = db_opt else {
                self.flow.database_state.clear_table_focus(&bid);
                let a = self.flow.database_state.authoring_mut(&bid);
                a.dismiss_popovers();
                a.calendar_drag = None;
                a.kanban_drag = None;
                a.column_resize = None;
                a.progress_preview = None;
                continue;
            };
            self.flow
                .database_state
                .prune_row_selection(&bid, &db, &self.page_titles, &offset_at);
            let a = self.flow.database_state.authoring_mut(&bid);
            if a.view_menu
                .as_ref()
                .is_some_and(|menu| !db.views.iter().any(|view| view.id == menu.view_id))
            {
                a.view_menu = None;
            }
            if let Some(cm) = &a.column_menu
                && cm.column_id != "title"
                && !db.columns.iter().any(|c| c.id == cm.column_id)
            {
                a.column_menu = None;
            }
            if let Some(ed) = &a.active_cell {
                let row_ok = db.rows.iter().any(|r| r.row_id == ed.row_id);
                let col_ok = ed.col_type == "title"
                    || db
                        .columns
                        .iter()
                        .any(|c| c.id == ed.column_id && c.column_type == ed.col_type);
                if !row_ok || !col_ok {
                    a.active_cell = None;
                }
            }
        }

        let Some(mut session) = self.database_input.take() else {
            return;
        };
        let Some((_, desired_text, _)) = self
            .desired_database_inline_target()
            .filter(|(desired, _, _)| session.target.same_slot(desired))
        else {
            // The layout of the session's block can show the preedit of the session.
            self.flow
                .database_state
                .mark_dirty(session.target.block_id());
            return;
        };
        if session.target.tracks_text() {
            let latest =
                if let Some((block_id, row_id, column_id, is_title)) = session.target.live_text() {
                    self.database_data(block_id)
                        .and_then(|db| {
                            let row = db.rows.iter().find(|r| r.row_id == row_id)?;
                            if is_title {
                                Some(row.title.plain.clone())
                            } else {
                                match db.cells.get(&(row_id.to_string(), column_id.to_string())) {
                                    Some(DatabaseCellValue::RichText(rt)) => Some(rt.plain.clone()),
                                    Some(DatabaseCellValue::Text(s)) => Some(s.clone()),
                                    _ => Some(String::new()),
                                }
                            }
                        })
                        .unwrap_or_default()
                } else {
                    desired_text
                };
            if let Some(page) = self.page() {
                session.anchored.reconcile_from_text(latest.clone(), |pos| {
                    session.target.resolve_anchor(page, pos)
                });
                session
                    .anchored
                    .update_anchors(|off| session.target.encode_anchor(page, off));
            }
            if matches!(session.target, DatabaseInlineTarget::LiveRichCell { .. })
                && let Some(ed) = self
                    .flow
                    .database_state
                    .authoring_mut(session.target.block_id())
                    .active_cell
                    .as_mut()
            {
                ed.draft = latest;
            }
        }
        self.database_input = Some(session);
    }
}

/// The Table navigation key that `key` (with `shift`) stands for.
fn navigation_key(key: &str, shift: bool) -> Option<DatabaseNavKey> {
    Some(match key {
        "up" if shift => DatabaseNavKey::ExtendUp,
        "up" => DatabaseNavKey::Up,
        "down" if shift => DatabaseNavKey::ExtendDown,
        "down" => DatabaseNavKey::Down,
        "left" if shift => DatabaseNavKey::ExtendLeft,
        "left" => DatabaseNavKey::Left,
        "right" if shift => DatabaseNavKey::ExtendRight,
        "right" => DatabaseNavKey::Right,
        "tab" if shift => DatabaseNavKey::ShiftTab,
        "tab" => DatabaseNavKey::Tab,
        "enter" if shift => DatabaseNavKey::InsertBelow,
        "enter" => DatabaseNavKey::Enter,
        "backspace" | "delete" => DatabaseNavKey::Delete,
        "escape" => DatabaseNavKey::Escape,
        _ => return None,
    })
}

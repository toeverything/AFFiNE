//! `PlaygroundView` controllers for `affine:database` view switching, calendar month
//! stepping, mobile read-only notice gating, and desktop checkbox/row interactions.

use blocksuite_editor::i18n::Key;
use ui::Context;

#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
use {
    blocksuite_playground_doc::schema::{
        DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
    },
    serde_json::json,
    std::collections::BTreeMap,
};

use crate::{PlaygroundView, block_flow, database};

impl PlaygroundView {
    /// Build the rich 3-view (`Table`, `Kanban`, `Calendar`) showcase database specification.
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) fn showcase_database_spec() -> DatabaseSpec {
        let mut db_cells = BTreeMap::new();
        db_cells.insert(
            "showcase-db-row-1".to_string(),
            BTreeMap::from([
                (
                    "col-status".to_string(),
                    DatabaseCellSpec::Text("opt-doing".into()),
                ),
                (
                    "col-tags".to_string(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-mobile".into(), "tag-ui".into()]),
                ),
                (
                    "col-start".to_string(),
                    DatabaseCellSpec::Integer(1_772_960_400_000),
                ),
                (
                    "col-end".to_string(),
                    DatabaseCellSpec::Integer(1_773_133_200_000),
                ),
                ("col-progress".to_string(), DatabaseCellSpec::Integer(80)),
                ("col-done".to_string(), DatabaseCellSpec::Bool(false)),
                ("col-budget".to_string(), DatabaseCellSpec::Number(12500.0)),
            ]),
        );
        db_cells.insert(
            "showcase-db-row-2".to_string(),
            BTreeMap::from([
                (
                    "col-status".to_string(),
                    DatabaseCellSpec::Text("opt-done".into()),
                ),
                (
                    "col-tags".to_string(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-core".into()]),
                ),
                (
                    "col-start".to_string(),
                    DatabaseCellSpec::Integer(1_772_625_600_000),
                ),
                ("col-progress".to_string(), DatabaseCellSpec::Integer(100)),
                ("col-done".to_string(), DatabaseCellSpec::Bool(true)),
                ("col-budget".to_string(), DatabaseCellSpec::Number(18000.0)),
            ]),
        );
        db_cells.insert(
            "showcase-db-row-3".to_string(),
            BTreeMap::from([
                (
                    "col-status".to_string(),
                    DatabaseCellSpec::Text("opt-doing".into()),
                ),
                (
                    "col-tags".to_string(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-ui".into()]),
                ),
                (
                    "col-start".to_string(),
                    DatabaseCellSpec::Integer(1_773_316_800_000),
                ),
                (
                    "col-end".to_string(),
                    DatabaseCellSpec::Integer(1_773_576_000_000),
                ),
                ("col-progress".to_string(), DatabaseCellSpec::Integer(60)),
                ("col-done".to_string(), DatabaseCellSpec::Bool(false)),
                ("col-budget".to_string(), DatabaseCellSpec::Number(6400.0)),
            ]),
        );
        db_cells.insert(
            "showcase-db-row-4".to_string(),
            BTreeMap::from([
                (
                    "col-status".to_string(),
                    DatabaseCellSpec::Text("opt-todo".into()),
                ),
                (
                    "col-tags".to_string(),
                    DatabaseCellSpec::MultiSelect(vec!["tag-mobile".into(), "tag-core".into()]),
                ),
                (
                    "col-start".to_string(),
                    DatabaseCellSpec::Integer(1_773_921_600_000),
                ),
                ("col-progress".to_string(), DatabaseCellSpec::Integer(15)),
                ("col-done".to_string(), DatabaseCellSpec::Bool(false)),
                ("col-budget".to_string(), DatabaseCellSpec::Number(4200.0)),
            ]),
        );
        DatabaseSpec {
            title: "Tasks".to_string(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "col-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-gray)"},
                            {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"},
                            {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({
                        "options": [
                            {"id": "tag-mobile", "value": "Mobile", "color": "var(--affine-tag-purple)"},
                            {"id": "tag-core", "value": "Core", "color": "var(--affine-tag-orange)"},
                            {"id": "tag-ui", "value": "UI", "color": "var(--affine-tag-teal)"}
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "col-start".into(),
                    column_type: "date".into(),
                    name: "Due".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-end".into(),
                    column_type: "date".into(),
                    name: "End".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-progress".into(),
                    column_type: "progress".into(),
                    name: "Progress".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-budget".into(),
                    column_type: "number".into(),
                    name: "Budget".into(),
                    data: json!({"format": "currencyUSD", "decimal": 0}),
                },
            ],
            views: vec![
                DatabaseViewSpec {
                    id: "view-table".into(),
                    name: "Table View".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            {"id": "title", "width": 190},
                            {"id": "col-status", "width": 115},
                            {"id": "col-tags", "width": 130},
                            {"id": "col-start", "width": 100},
                            {"id": "col-end", "width": 100, "hide": true},
                            {"id": "col-progress", "width": 120},
                            {"id": "col-done", "width": 65},
                            {"id": "col-budget", "width": 100}
                        ],
                        "filter": {"type": "group", "op": "and", "conditions": []},
                        "header": {"titleColumn": "title", "iconColumn": "type"}
                    }),
                },
                DatabaseViewSpec {
                    id: "view-kanban".into(),
                    name: "Kanban View".into(),
                    mode: "kanban".into(),
                    raw: json!({
                        "columns": [
                            {"id": "title"},
                            {"id": "col-tags"},
                            {"id": "col-progress"},
                            {"id": "col-budget"},
                            {"id": "col-start", "hide": true},
                            {"id": "col-end", "hide": true},
                            {"id": "col-done", "hide": true}
                        ],
                        "filter": {"type": "group", "op": "and", "conditions": []},
                        "groupBy": {
                            "type": "groupBy",
                            "columnId": "col-status",
                            "name": "select",
                            "hideEmpty": false
                        },
                        "groupProperties": [
                            {"key": "opt-todo", "hide": false, "manuallyCardSort": []},
                            {"key": "opt-doing", "hide": false, "manuallyCardSort": []},
                            {"key": "opt-done", "hide": false, "manuallyCardSort": []}
                        ],
                        "header": {"titleColumn": "title", "iconColumn": "type"}
                    }),
                },
                DatabaseViewSpec {
                    id: "view-calendar".into(),
                    name: "Calendar View".into(),
                    mode: "calendar".into(),
                    raw: json!({
                        "filter": {"type": "group", "op": "and", "conditions": []},
                        "date": {"startColumnId": "col-start", "endColumnId": "col-end"},
                        "card": {"titleColumnId": "title", "visiblePropertyIds": ["col-status"]}
                    }),
                },
            ],
            cells: db_cells,
        }
    }

    /// Switch the active view of an `affine:database` block (zero CRDT writeback).
    pub fn set_database_active_view(
        &mut self,
        block_id: &str,
        view_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .database_input
            .as_ref()
            .is_some_and(|s| s.target.block_id() == block_id)
        {
            self.finish_database_inline_session(super::InlineTargetEnd::CommitPreedit, Some(cx));
        }
        self.flow.database_state.set_active_view(block_id, view_id);
        self.flow
            .database_state
            .authoring_mut(block_id)
            .dismiss_popovers();
        self.sync_database_authoring_input(None, cx);
        cx.notify();
    }

    /// Step the displayed Calendar month of an `affine:database` block by `delta_months`
    /// (zero CRDT writeback).
    pub fn step_database_calendar_month(
        &mut self,
        block_id: &str,
        delta_months: i32,
        cx: &mut Context<Self>,
    ) {
        let current = self.resolve_database_calendar_month(block_id, cx);
        self.flow
            .database_state
            .step_calendar_month(block_id, current, delta_months);
        cx.notify();
    }

    /// Jump the displayed Calendar month of an `affine:database` block to the host clock's
    /// local month (zero CRDT writeback).
    pub fn set_database_calendar_today(&mut self, block_id: &str, cx: &mut Context<Self>) {
        let (now_ms, _) = self.local_calendar_now(cx);
        let offset_at = self.utc_offset_resolver();
        let day = database::local_day_index(now_ms, &offset_at);
        let (y, m, _) = block_flow::civil_from_days(day);
        self.flow.database_state.clock_ms = now_ms;
        self.flow
            .database_state
            .set_calendar_month(block_id, Some((y as i32, m)));
        cx.notify();
    }

    /// Enable or disable the mobile database read-only editing gate
    /// (`enable_mobile_database_editing == false`).
    pub fn set_database_mobile_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) {
        self.database_readonly = readonly;
        self.overlays.set_database_readonly(readonly);
        if readonly {
            self.dismiss_all_database_authoring(None, cx);
        }
        if self.flow.database_state.mobile_readonly != readonly {
            self.flow.database_state.mobile_readonly = readonly;
            if !readonly {
                self.flow.database_state.clear_mobile_readonly_notices();
            }
            self.env_rev += 1;
            cx.notify();
        }
    }

    /// Whether the mobile read-only notice banner is currently visible on `block_id`.
    pub fn database_mobile_readonly_notice(&self, block_id: &str) -> bool {
        self.flow
            .database_state
            .state_for(block_id)
            .mobile_readonly_notice
    }

    /// Show the one-time read-only mobile database toast (once per session, auto-dismisses).
    pub(crate) fn show_database_readonly_toast_once(&mut self, cx: &mut Context<Self>) {
        if !self.database_readonly || self.database_readonly_toast_shown {
            return;
        }
        self.database_readonly_toast_shown = true;
        let message = Key::EditorDatabaseMobileReadonlyToast.t(self.locale);
        let generation = self.overlays.show_context_toast(message);
        self.context_toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(super::CONTEXT_TOAST_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.overlays.context_toast_expired(generation) {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Clickable regions of a laid-out `affine:database` block from the latest layout pass.
    pub fn database_hits(&self, block_id: &str) -> &[database::DatabaseHitTarget] {
        self.flow.database_hits(block_id)
    }

    /// Accessibility geometry of the database body that was laid out for this view.
    pub fn database_accessibility(
        &self,
        block_id: &str,
    ) -> Option<&database::DatabaseAccessibility> {
        self.flow.database_accessibility(block_id)
    }

    /// Whether a foreground editor surface owns input above the Page database controls.
    pub fn database_accessibility_blocked(&self, window: &ui::Window) -> bool {
        self.database_record_sheet.is_some()
            || self.has_non_text_modal_open()
            || self
                .layout
                .as_ref()
                .is_some_and(|(_, layout)| self.database_popover_overlay(layout, window).is_some())
    }

    /// Writable authoring hit targets of a laid-out `affine:database` block from the latest pass.
    pub fn database_authoring_hits(&self, block_id: &str) -> &[database::DatabaseAuthoringHit] {
        self.flow.database_authoring_hits(block_id)
    }

    pub(crate) fn apply_database_commit(
        &mut self,
        commit: Option<
            y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>,
        >,
        window: Option<&mut ui::Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(window) = window {
            self.did_edit(commit, None, window, cx);
        } else {
            if let (Some(commit), Some(id)) = (commit, self.page_id.clone()) {
                self.send_page_update(&id, commit.update);
            }
            self.refresh_document();
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_database_page_mouse_down(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        click_count: usize,
        dismissed_calendar: bool,
        window: &mut ui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if dismissed_calendar {
            let _ = self.try_click_database_authoring(
                block_id,
                local_x,
                local_y,
                click_count,
                Some(window),
                cx,
            );
            true
        } else {
            self.click_database_point_with_count(
                block_id,
                local_x,
                local_y,
                click_count,
                Some(window),
                cx,
            )
        }
    }

    /// Dispatch a block-local click `(local_x, local_y)` against a laid-out `affine:database` block.
    pub fn click_database_point(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        window: Option<&mut ui::Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.click_database_point_with_count(block_id, local_x, local_y, 1, window, cx)
    }

    pub(crate) fn click_database_point_with_count(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        click_count: usize,
        mut window: Option<&mut ui::Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.try_click_database_authoring(
            block_id,
            local_x,
            local_y,
            click_count,
            window.as_deref_mut(),
            cx,
        ) {
            return true;
        }
        let hits = self.flow.database_hits(block_id);
        if hits.is_empty() {
            if self.flow.database_state.close_more_views(block_id) {
                cx.notify();
                return true;
            }
            return false;
        }
        let code_scroll = self
            .flow_layout()
            .and_then(|l| l.block(block_id).and_then(|b| b.body.code_scroll));
        let scroll_x = code_scroll.map_or(0.0, |cs| self.overlays.code_scroll_x_for(block_id, cs));
        let target = hits
            .iter()
            .rev()
            .find(|h| {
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
        let Some(target) = target else {
            if self.flow.database_state.close_more_views(block_id) {
                cx.notify();
                return true;
            }
            return false;
        };
        // A hit owns the click even when its action cannot commit.
        self.dispatch_database_hit(block_id, &target.kind, window, cx);
        true
    }

    /// Run a visible database control from an accessibility request.
    pub fn activate_database_accessibility(
        &mut self,
        block_id: &str,
        action: &database::DatabaseHitKind,
        window: &mut ui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != crate::PlaygroundMode::Page
            || self.has_active_ime_composition(cx)
            || !self.layout.as_ref().is_some_and(|(key, _)| {
                key.doc_rev == self.doc_rev
                    && key.db_revision == self.flow.database_state.revision()
            })
            || self.database_accessibility_blocked(window)
        {
            return false;
        }
        let Some(accessibility) = self.database_accessibility(block_id) else {
            return false;
        };
        let available = match action {
            database::DatabaseHitKind::AddRow
            | database::DatabaseHitKind::CalendarNewRow { .. } => {
                !self.is_database_write_readonly()
                    && accessibility
                        .new_record
                        .as_ref()
                        .is_some_and(|hit| &hit.kind == action)
            }
            database::DatabaseHitKind::SwitchView { view_id } => {
                accessibility.tabs.iter().any(|tab| &tab.id == view_id)
            }
            _ => false,
        };
        if !available {
            return false;
        }
        self.finish_inline_targets(
            super::InlineTargetEnd::CommitPreedit,
            Some(window),
            Some(cx),
        );
        self.dispatch_database_hit(block_id, action, Some(window), cx)
    }

    fn dispatch_database_hit(
        &mut self,
        block_id: &str,
        kind: &database::DatabaseHitKind,
        window: Option<&mut ui::Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(kind, database::DatabaseHitKind::ToggleMoreViews) {
            let _ = self.flow.database_state.close_more_views(block_id);
        }
        match kind {
            database::DatabaseHitKind::SwitchView { view_id } => {
                self.set_database_active_view(block_id, view_id, cx);
                true
            }
            database::DatabaseHitKind::ToggleMoreViews => {
                self.flow.database_state.toggle_more_views(block_id);
                if self.flow.database_state.state_for(block_id).more_views_open {
                    self.overlays.hide_hover();
                }
                cx.notify();
                true
            }
            database::DatabaseHitKind::CalendarPrevMonth => {
                self.step_database_calendar_month(block_id, -1, cx);
                true
            }
            database::DatabaseHitKind::CalendarToday => {
                self.set_database_calendar_today(block_id, cx);
                true
            }
            database::DatabaseHitKind::CalendarNextMonth => {
                self.step_database_calendar_month(block_id, 1, cx);
                true
            }
            database::DatabaseHitKind::CalendarSelectDay { day_index } => {
                self.flow
                    .database_state
                    .set_calendar_selected_day(block_id, Some(*day_index));
                cx.notify();
                true
            }
            database::DatabaseHitKind::CalendarNewRow { view_id, day_index } => {
                self.add_phone_calendar_row(block_id, view_id, *day_index, window, cx)
            }
            database::DatabaseHitKind::OpenRecord { row_id } => {
                self.show_database_readonly_toast_once(cx);
                self.open_database_record_sheet(block_id, row_id, cx);
                true
            }
            database::DatabaseHitKind::ToggleGroup { group_key } => {
                self.flow.database_state.toggle_group(block_id, group_key);
                cx.notify();
                true
            }
            database::DatabaseHitKind::CellReadOnly => {
                self.show_database_readonly_toast_once(cx);
                self.flow
                    .database_state
                    .set_mobile_readonly_notice(block_id, true);
                cx.notify();
                true
            }
            database::DatabaseHitKind::ToggleCheckbox {
                row_id,
                column_id,
                current,
            } => {
                if self.is_database_write_readonly() {
                    if self.database_readonly || self.flow.database_state.mobile_readonly {
                        self.flow
                            .database_state
                            .set_mobile_readonly_notice(block_id, true);
                        cx.notify();
                    }
                    return true;
                }
                let now_ms = self.now_ms(cx) as u64;
                if let Ok(page) = self.page_mut()
                    && let Ok(commit) =
                        page.set_database_cell_bool(block_id, row_id, column_id, !*current, now_ms)
                {
                    self.apply_database_commit(commit, window, cx);
                }
                true
            }
            database::DatabaseHitKind::AddRow => {
                if self.is_database_write_readonly() {
                    if self.database_readonly || self.flow.database_state.mobile_readonly {
                        self.flow
                            .database_state
                            .set_mobile_readonly_notice(block_id, true);
                        cx.notify();
                    }
                    return false;
                }
                let before = self.selection_snapshot();
                let now_ms = self.now_ms(cx) as u64;
                let row_id = self.fresh_block_id();
                let Ok(page) = self.page_mut() else {
                    return false;
                };
                let _ = page.stop_capturing();
                let Ok(Some(commit)) = page.add_database_row_capturing(block_id, &row_id, now_ms)
                else {
                    return false;
                };
                if let Some(before) = before {
                    let _ = page.set_undo_selection_snapshot(before);
                }
                let mut window = window;
                self.apply_database_commit(Some(commit), window.as_deref_mut(), cx);
                self.focus_database_first_editable_cell(block_id, &row_id, window, cx);
                true
            }
        }
    }

    fn add_phone_calendar_row(
        &mut self,
        block_id: &str,
        view_id: &str,
        day_index: i64,
        window: Option<&mut ui::Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != crate::PlaygroundMode::Page
            || self.form_factor != crate::FormFactor::Phone
            || self.is_database_write_readonly()
            || self.database_record_sheet.is_some()
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let ui_state = self.flow.database_state.state_for(block_id);
        let (year, month, _) = block_flow::civil_from_days(day_index);
        if !ui_state.calendar_can_create_row()
            || ui_state
                .calendar_selected_day
                .is_some_and(|day| day != day_index)
            || ui_state
                .calendar_month
                .is_some_and(|m| m != (year as i32, month))
        {
            return false;
        }
        let Some(snapshot) = self
            .page()
            .and_then(|page| page.read_page_snapshot_arc().ok())
        else {
            return false;
        };
        let Some(blocksuite_playground_doc::read::BlockContent::Database(data)) =
            snapshot.block(block_id).map(|node| &node.content)
        else {
            return false;
        };
        let Some(view) = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| data.views.iter().find(|view| view.id == id))
            .or_else(|| data.views.first())
            .filter(|view| view.id == view_id)
        else {
            return false;
        };
        let before = self.selection_snapshot();
        let now_ms = self.now_ms(cx) as u64;
        let offset_at = self.utc_offset_resolver();
        let row_id = self.fresh_block_id();
        let Ok(page) = self.page_mut() else {
            return false;
        };
        let Ok(Some(commit)) = database::create_calendar_row_on_day(
            page,
            block_id,
            view,
            data,
            &row_id,
            view.filter.as_ref(),
            day_index,
            &offset_at,
            now_ms,
        ) else {
            return false;
        };
        if let Some(before) = before {
            let _ = page.set_undo_selection_snapshot(before);
        }
        let _ = page.stop_capturing();
        self.apply_database_commit(Some(commit), window, cx);
        self.open_database_record_sheet(block_id, row_id, cx);
        true
    }

    pub(crate) fn resolve_database_calendar_month(
        &self,
        block_id: &str,
        cx: &Context<Self>,
    ) -> (i32, u32) {
        let ui_state = self.flow.database_state.state_for(block_id);
        let offset_at = self.utc_offset_resolver();
        let (now_ms, _) = self.local_calendar_now(cx);
        if let Some(blocksuite_playground_doc::read::BlockContent::Database(db)) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(block_id))
            .map(|n| &n.content)
            && let Some(active_view) = ui_state
                .active_view_id
                .as_deref()
                .and_then(|id| db.views.iter().find(|v| v.id == id))
                .or_else(|| db.views.first())
        {
            let filtered: Vec<_> = db
                .rows
                .iter()
                .filter(|row| {
                    active_view.filter.as_ref().is_none_or(|f| {
                        database::eval_database_filter_with_titles(f, db, row, &self.page_titles)
                    })
                })
                .cloned()
                .collect();
            let ordered = database::sort_database_rows_with_titles(
                &filtered,
                active_view.sort.as_ref(),
                db,
                &self.page_titles,
            );
            return database::resolve_calendar_display_month(
                active_view,
                db,
                &ordered,
                &ui_state,
                self.form_factor,
                now_ms,
                &offset_at,
            );
        }
        if let Some(month) = ui_state.calendar_month {
            return month;
        }
        let day = database::local_day_index(now_ms, &offset_at);
        let (y, m, _) = block_flow::civil_from_days(day);
        (y as i32, m)
    }
}

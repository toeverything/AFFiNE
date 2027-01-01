//! New rows that open in the record peek: Calendar rows on a date (`0.27.5`
//! `CalendarViewUI.createRowOnDate`) from the desktop day `+ New row`, the `+ New row` of the
//! empty month hint, and the phone agenda `+ New row`, and the first row that `New Record` of the
//! view tools adds (`0.27.5` `addRow('start')`).

use ui::{Context, Window};

use crate::{FormFactor, PlaygroundMode, PlaygroundView, block_flow, database};

impl PlaygroundView {
    /// Creates a row on `day_index` with the filter defaults of the shown Calendar view in one
    /// undo step, then opens it in the record peek. `view_id` is the view that the control
    /// belongs to, when the control names one.
    pub(crate) fn add_database_calendar_row(
        &mut self,
        block_id: &str,
        view_id: Option<&str>,
        day_index: i64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        // Page mode, or a database inside the Note that the Edgeless canvas edits.
        let in_active_note = self.mode == PlaygroundMode::Edgeless
            && self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(_, is_note)| is_note);
        if !(self.mode == PlaygroundMode::Page || in_active_note)
            || self.is_database_block_write_readonly(block_id)
            || self.database_record_sheet.is_some()
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let ui_state = self.flow.database_state.state_for(block_id);
        let (year, month, _) = block_flow::civil_from_days(day_index);
        if !ui_state.calendar_can_create_row()
            || (self.form_factor == FormFactor::Phone
                && ui_state
                    .calendar_selected_day
                    .is_some_and(|day| day != day_index))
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
            .filter(|view| view_id.is_none_or(|id| view.id == id))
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
        let _ = page.stop_capturing();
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
        let view_id = view.id.clone();
        let state = &mut self.flow.database_state;
        state.authoring_mut(block_id).dismiss_popovers();
        state.dismiss_calendar_empty_hint(block_id, &view_id);
        self.apply_database_commit(Some(commit), window, cx);
        self.clear_database_hover(cx);
        self.open_database_record_sheet(block_id, row_id, cx);
        true
    }

    /// Inserts a new first row in one undo step for `New Record` of the view tools and opens it
    /// in the record peek, as `0.27.5` `addRow('start')` and `openDetailPanel` do.
    pub(crate) fn add_database_record_at_start(
        &mut self,
        block_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let in_active_note = self.mode == PlaygroundMode::Edgeless
            && self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(_, is_note)| is_note);
        if !(self.mode == PlaygroundMode::Page || in_active_note)
            || self.is_database_block_write_readonly(block_id)
            || self.database_record_sheet.is_some()
            || self.has_active_ime_composition(cx)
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
        let Some(view) = self
            .flow
            .database_state
            .state_for(block_id)
            .active_view_id
            .as_deref()
            .and_then(|id| data.views.iter().find(|view| view.id == id))
            .or_else(|| data.views.first())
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
        let _ = page.stop_capturing();
        let Ok(Some(commit)) =
            database::create_row_at_start(page, block_id, view, data, &row_id, &offset_at, now_ms)
        else {
            return false;
        };
        if let Some(before) = before {
            let _ = page.set_undo_selection_snapshot(before);
        }
        let _ = page.stop_capturing();
        self.flow
            .database_state
            .authoring_mut(block_id)
            .dismiss_popovers();
        self.apply_database_commit(Some(commit), window, cx);
        self.clear_database_hover(cx);
        self.open_database_record_sheet(block_id, row_id, cx);
        true
    }
}

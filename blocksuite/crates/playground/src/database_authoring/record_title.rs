//! Title editing from the desktop record peek: the title field of the open peek, which splices
//! each keystroke into the live row title, and the double click on a Calendar event that edits
//! its title in place.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHitKind},
    theme::Palette,
};
use ui::{AnyElement, Context, Pixels, Point, Window};

use crate::{PlaygroundView, overlays::InlineTargetEnd};

use super::{inline::DatabaseInlineTarget, paint::paint_inline_box_elements, snapshot_database};

/// Font `(size_px, weight)` of the record peek title.
const RECORD_TITLE_FONT: (f32, f32) = (16.0, 600.0);

impl PlaygroundView {
    pub(crate) fn record_input_active(&self) -> bool {
        self.database_record_sheet.as_ref().is_some_and(|sheet| {
            self.database_input
                .as_ref()
                .is_some_and(|input| input.target.block_id() == sheet.block_id)
                || self
                    .flow
                    .database_state
                    .state_for(&sheet.block_id)
                    .authoring
                    .toolbar_panel
                    == Some(database::ActiveToolbarPanel::NewProperty)
        })
    }

    pub(crate) fn record_title_editing(&self) -> bool {
        self.database_input
            .as_ref()
            .is_some_and(|d| matches!(d.target, DatabaseInlineTarget::RecordTitle { .. }))
    }

    /// Start editing the title of the open record peek, or move the caret of the edit in
    /// progress, at the screen point `pos`.
    pub(crate) fn press_record_title(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_database_write_readonly() {
            return;
        }
        let Some((block_id, row_id)) = self
            .database_record_sheet
            .as_ref()
            .map(|s| (s.block_id.clone(), s.row_id.clone()))
        else {
            return;
        };
        if !self.record_title_editing() {
            self.finish_record_edit(Some(window), cx);
            let row_exists = self
                .database_data(&block_id)
                .is_some_and(|db| db.rows.iter().any(|r| r.row_id == row_id));
            if !row_exists {
                return;
            }
            if let Some(sheet) = self.database_record_sheet.as_mut() {
                sheet.title_editing = true;
                sheet.scroll_y = 0.0;
            }
            // Keystrokes of this edit start their own undo step.
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            self.sync_database_authoring_input(Some(window), cx);
        } else if self
            .database_input
            .as_ref()
            .is_some_and(|s| s.anchored.input.composing())
        {
            let _ = self.database_authoring_input_edit(window, cx, |a| a.input.unmark());
        }
        self.editor_focus.focus(window, cx);
        if let Some(off) = self.database_inline_character_index_for_point(pos, window) {
            let _ = self.database_authoring_input_edit(window, cx, |a| {
                a.input.select(off..off);
                None
            });
        }
    }

    pub(crate) fn finish_record_edit(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = &self.database_record_sheet
            && self
                .flow
                .database_state
                .state_for(&sheet.block_id)
                .authoring
                .toolbar_panel
                == Some(database::ActiveToolbarPanel::NewProperty)
        {
            self.flow
                .database_state
                .authoring_mut(&sheet.block_id)
                .toolbar_panel = None;
        }
        if self.database_record_sheet.is_some() && self.database_input.is_some() {
            self.finish_inline_targets(InlineTargetEnd::CommitPreedit, window, Some(cx));
        }
    }

    pub(crate) fn record_field_input_active(&self, column: &str) -> bool {
        self.database_input
            .as_ref()
            .is_some_and(|s| match &s.target {
                DatabaseInlineTarget::LiveRichCell { column_id, .. }
                | DatabaseInlineTarget::ScalarCell { column_id, .. } => column_id == column,
                _ => false,
            })
    }

    /// Screen box and font of the title field of the open record peek.
    pub(super) fn record_title_screen_box(&self, w: &Window) -> Option<(FlowRect, (f32, f32))> {
        let card = self.record_sheet_title_card_rect(w)?;
        Some((
            FlowRect::new(card.x + 6.0, card.y + 14.0, (card.w - 12.0).max(1.0), 22.0),
            RECORD_TITLE_FONT,
        ))
    }

    /// Text, selection, composition underline and caret of the record peek title in edit.
    pub(crate) fn record_title_edit_elements(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(session) = self.database_input.as_ref().filter(|s| {
            !matches!(
                s.target,
                DatabaseInlineTarget::SelectFilter { .. }
                    | DatabaseInlineTarget::ColumnRename { .. }
                    | DatabaseInlineTarget::FilterValue { .. }
                    | DatabaseInlineTarget::ViewField { .. }
            )
        }) else {
            return Vec::new();
        };
        let Some((rect, (font_size, weight))) = self.database_inline_screen_box(window) else {
            return Vec::new();
        };
        paint_inline_box_elements(
            &session.anchored.input,
            &session.scroll_x,
            &session.laid_cache,
            rect,
            font_size,
            weight,
            palette,
            self.caret_blink_alpha(self.now_ms(cx)),
            Some(match session.target {
                DatabaseInlineTarget::RecordTitle { .. } => {
                    "overlay.database_record_sheet.title_caret"
                }
                DatabaseInlineTarget::RecordBody { .. } => {
                    "overlay.database_record_sheet.note_caret"
                }
                _ => "overlay.database_record_sheet.property_caret",
            }),
            window,
        )
    }

    /// Close the record peek and edit the title of its row in place on the Calendar event under
    /// `pos`, as a double click on the event does. Only the press right after the click that
    /// opened the peek from that event does this. Returns whether such an event was there.
    pub(crate) fn edit_calendar_event_title_at(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_database_write_readonly() || self.record_title_editing() {
            return false;
        }
        let Some((block_id, row_id)) = self
            .database_record_sheet
            .as_ref()
            .filter(|s| s.opened_from_calendar_first_click)
            .map(|s| (s.block_id.clone(), s.row_id.clone()))
        else {
            return false;
        };
        let Some((lx, ly)) =
            self.database_block_local_coords(&block_id, f32::from(pos.x), f32::from(pos.y), window)
        else {
            return false;
        };
        let Some(day_index) = self
            .flow
            .database_authoring_hits(&block_id)
            .iter()
            .find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::CalendarDragEventStart {
                    row_id: r,
                    day_index,
                } if *r == row_id && h.rect.contains(lx, ly) => Some(*day_index),
                _ => None,
            })
        else {
            return false;
        };
        self.begin_calendar_event_inline_edit(
            &block_id,
            &row_id,
            day_index,
            Some(pos),
            Some(window),
            cx,
        )
    }

    /// True when `block_id` currently has any floating database popover open.
    pub(crate) fn database_block_has_popover(&self, block_id: &str) -> bool {
        self.flow
            .database_state
            .ui_state(block_id)
            .is_some_and(|st| {
                let a = &st.authoring;
                st.more_views_open
                    || a.view_menu.is_some()
                    || a.column_menu.is_some()
                    || a.row_menu.is_some()
                    || a.lane_menu.is_some()
                    || a.calc_menu.is_some()
                    || a.toolbar_panel.is_some()
                    || a.active_cell.as_ref().is_some_and(|e| {
                        matches!(e.col_type.as_str(), "select" | "multi-select" | "date")
                    })
            })
    }

    /// Close any pending `RecordPeek` and start in-place title editing on the Calendar event
    /// capsule `(row_id, day_index)` of `block_id`.
    pub(crate) fn begin_calendar_event_inline_edit(
        &mut self,
        block_id: &str,
        row_id: &str,
        day_index: i64,
        pos: Option<Point<Pixels>>,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let snap = self.snapshot.clone();
        let Some(db) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return false;
        };
        let Some(row) = db.rows.iter().find(|r| r.row_id == row_id) else {
            return false;
        };
        let title_col_id = db
            .columns
            .iter()
            .find(|c| c.column_type == "title")
            .map_or_else(|| "title".to_string(), |c| c.id.clone());
        self.close_database_record_sheet(cx);
        self.database_drag = None;
        let auth = self.flow.database_state.authoring_mut(block_id);
        auth.dismiss_popovers();
        auth.active_cell = Some(database::ActiveCellEditor {
            row_id: row_id.to_string(),
            column_id: title_col_id,
            col_type: "title".to_string(),
            draft: row.title.plain.clone(),
            error: None,
            select_filter: String::new(),
            calendar_day_index: Some(day_index),
        });
        if let Some(w) = window.as_deref_mut() {
            self.editor_focus.focus(w, cx);
        }
        self.sync_database_authoring_input(window.as_deref_mut(), cx);
        if let (Some(p), Some(w)) = (pos, window) {
            self.place_database_inline_caret_at_point(p, w, cx);
        }
        self.clear_database_hover(cx);
        cx.notify();
        true
    }
}

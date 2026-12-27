//! Screen-space geometry, IME preedit snapshot patching, pointer hit-testing, and first-cell
//! focus helpers for [`super::DatabaseInlineSession`].

use std::{ops::Range, rc::Rc};

use blocksuite_editor::{
    block_flow::{FlowBlock, FlowLayout, FlowRect},
    database::{self, initial_cell_draft},
    overlays::OverlayScreenTransform,
    theme::TYPOGRAPHY,
};
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue, PageSnapshot, RichText},
    session::split_delta,
};
use ui::{Bounds, Context, Pixels, Point, Window, point, px};
use y_octo::{TextDeltaOp, TextInsert};

use crate::PlaygroundView;

use super::{
    inline::DatabaseInlineTarget,
    paint::{INLINE_CARET_WIDTH_PX, InlineBoxLayout},
    snapshot_database,
};

/// Height at or below which an in-place cell input is a compact single-line pill (a Calendar
/// event capsule) that uses the extra-small font.
pub(super) const COMPACT_INLINE_CELL_MAX_HEIGHT_PX: f32 = 26.0;

/// Font `(size_px, weight)` of the text field inside an open database popover.
pub(super) const POPOVER_FIELD_FONT: (f32, f32) = (TYPOGRAPHY.font_xs_px + 1.0, 400.0);

/// Font `(size_px, weight)` of the in-place input of a database cell `cell_h` px tall.
pub(super) fn inline_cell_font(target: &DatabaseInlineTarget, cell_h: f32) -> (f32, f32) {
    if cell_h <= COMPACT_INLINE_CELL_MAX_HEIGHT_PX {
        (TYPOGRAPHY.font_xs_px, 500.0)
    } else if matches!(
        target,
        DatabaseInlineTarget::LiveRichCell { is_title: true, .. }
    ) {
        (TYPOGRAPHY.font_sm_px, 500.0)
    } else {
        (TYPOGRAPHY.font_sm_px, 400.0)
    }
}

impl PlaygroundView {
    /// Get the screen position and open state of a database's overflow view control.
    pub fn database_view_overflow_control(
        &self,
        block_id: &str,
        window: &Window,
    ) -> Option<(Point<Pixels>, bool)> {
        let hit = self
            .flow
            .database_hits(block_id)
            .iter()
            .find(|hit| matches!(hit.kind, database::DatabaseHitKind::ToggleMoreViews))?;
        let rect = self.database_local_rect_to_screen(block_id, hit.rect, hit.scrolls_x, window)?;
        let open = self.flow.database_state.state_for(block_id).more_views_open;
        Some((
            point(px(rect.x + rect.w / 2.0), px(rect.y + rect.h / 2.0)),
            open,
        ))
    }

    /// Locate the screen-space center of the first database authoring hit matching `pred`.
    pub fn database_authoring_hit_screen_center<F>(
        &self,
        block_id: &str,
        window: &Window,
        pred: F,
    ) -> Option<(f32, f32)>
    where
        F: Fn(&database::DatabaseAuthoringHitKind) -> bool,
    {
        let hit = self
            .flow
            .database_authoring_hits(block_id)
            .iter()
            .find(|h| pred(&h.kind))?;
        let r = self.database_local_rect_to_screen(block_id, hit.rect, hit.scrolls_x, window)?;
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    /// Splice any active database `LiveRichCell` IME preedit into a cloned snapshot via
    /// `split_delta` so untouched bold/italic/color/link/`@reference` marks remain intact.
    pub(crate) fn apply_database_cell_preedit_to_snapshot(
        &self,
        snapshot: &mut PageSnapshot,
    ) -> bool {
        let Some(session) = self.database_input.as_ref() else {
            return false;
        };
        let DatabaseInlineTarget::LiveRichCell {
            block_id,
            row_id,
            column_id,
            is_title,
        } = &session.target
        else {
            return false;
        };
        let Some(pre) = session.anchored.input.preedit.as_ref() else {
            return false;
        };
        let Some(root) = snapshot.root.as_mut() else {
            return false;
        };
        let display = session.anchored.input.display_text();
        let rep = pre.replacement.clone();
        let pre_text = pre.text.as_str();

        fn splice_rich(rt: &mut RichText, rep: &Range<usize>, pre_text: &str, display: &str) {
            let delta = if let Ok((mut before, rest)) = split_delta(&rt.delta, rep.start as u64)
                && let Ok((_, after)) =
                    split_delta(&rest, (rep.end.saturating_sub(rep.start)) as u64)
            {
                if !pre_text.is_empty() {
                    before.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(pre_text.to_string()),
                        format: None,
                    });
                }
                before.extend(after);
                before
            } else if display.is_empty() {
                Vec::new()
            } else {
                vec![TextDeltaOp::Insert {
                    insert: TextInsert::Text(display.to_string()),
                    format: None,
                }]
            };
            *rt = RichText {
                plain: display.to_string(),
                delta,
            };
        }

        fn patch_node(
            node: &mut blocksuite_playground_doc::read::BlockNode,
            block_id: &str,
            row_id: &str,
            column_id: &str,
            is_title: bool,
            rep: &Range<usize>,
            pre_text: &str,
            display: &str,
        ) -> bool {
            if node.id == block_id {
                if let BlockContent::Database(db) = &mut node.content {
                    if is_title {
                        if let Some(row) = db.rows.iter_mut().find(|r| r.row_id == row_id) {
                            splice_rich(&mut row.title, rep, pre_text, display);
                            return true;
                        }
                    } else {
                        let entry = db
                            .cells
                            .entry((row_id.to_string(), column_id.to_string()))
                            .or_insert_with(|| DatabaseCellValue::RichText(RichText::default()));
                        if let DatabaseCellValue::RichText(rt) = entry {
                            splice_rich(rt, rep, pre_text, display);
                        } else {
                            let mut rt = RichText::default();
                            splice_rich(&mut rt, rep, pre_text, display);
                            *entry = DatabaseCellValue::RichText(rt);
                        }
                        return true;
                    }
                }
                return false;
            }
            for child in &mut node.children {
                if patch_node(
                    child, block_id, row_id, column_id, is_title, rep, pre_text, display,
                ) {
                    return true;
                }
            }
            false
        }

        patch_node(
            root, block_id, row_id, column_id, *is_title, &rep, pre_text, &display,
        )
    }

    /// Flow layout holding the database blocks and its screen mapping: the Page column, or the
    /// edited Edgeless Note through the camera.
    pub(crate) fn database_flow_transform(
        &self,
        window: &Window,
    ) -> Option<(Rc<FlowLayout>, OverlayScreenTransform)> {
        let (_, layout, transform) = self.active_overlay_target()?;
        let transform = transform.unwrap_or_else(|| {
            let (origin, canvas_size) = self.canvas_rect(window);
            let geom = self.current_page_geometry(f32::from(canvas_size.width));
            OverlayScreenTransform {
                origin: (
                    f32::from(origin.x) + geom.column_x,
                    f32::from(origin.y) - self.scroll_y,
                ),
                pivot: (0.0, 0.0),
                scale: 1.0,
                rotate_deg: 0.0,
            }
        });
        Some((layout, transform))
    }

    pub(crate) fn database_block_scroll_x(
        &self,
        block_id: &str,
        code_scroll: Option<blocksuite_editor::block_flow::CodeScroll>,
    ) -> f32 {
        if self.mode != crate::PlaygroundMode::Page {
            return 0.0;
        }
        code_scroll.map_or(0.0, |cs| self.overlays.code_scroll_x_for(block_id, cs))
    }

    fn database_scroll_x(&self, block: &FlowBlock, scrolls_x: bool) -> f32 {
        if scrolls_x {
            self.database_block_scroll_x(&block.block_id, block.body.code_scroll)
        } else {
            0.0
        }
    }

    pub(crate) fn database_local_rect_to_screen(
        &self,
        block_id: &str,
        local_rect: FlowRect,
        scrolls_x: bool,
        window: &Window,
    ) -> Option<FlowRect> {
        let (layout, t) = self.database_flow_transform(window)?;
        let block = layout.block(block_id)?;
        let scroll_x = self.database_scroll_x(block, scrolls_x);
        Some(t.rect_to_screen(&local_rect.translated(block.x - scroll_x, block.y)))
    }

    pub(super) fn table_rect_scrolls(&self, block_id: &str, rect: FlowRect) -> bool {
        self.active_overlay_target()
            .and_then(|(_, l, _)| l.block(block_id).and_then(|b| b.body.code_scroll))
            .is_none_or(|cs| {
                cs.area.x <= 8.0 || rect.x >= cs.area.x || rect.right() > cs.area.x + 4.0
            })
    }

    /// Convert a block-local database rect to screen space and clip horizontally to the visible
    /// bounds of `block_id` (`[column_x + block.x, column_x + block.x + block.body.width]`).
    pub(crate) fn database_clipped_local_rect_to_screen(
        &self,
        block_id: &str,
        local_rect: FlowRect,
        scrolls_x: bool,
        window: &Window,
    ) -> Option<FlowRect> {
        let raw = self.database_local_rect_to_screen(block_id, local_rect, scrolls_x, window)?;
        let (layout, t) = self.database_flow_transform(window)?;
        let block = layout.block(block_id)?;
        let (vis_left, vis_right) = match block.body.code_scroll {
            Some(cs) => (if scrolls_x { cs.area.x } else { 8.0 }, cs.area.right()),
            None => (8.0, (block.body.width - 8.0).max(9.0)),
        };
        let vis = t.rect_to_screen(&FlowRect::new(
            block.x + vis_left,
            block.y,
            vis_right - vis_left,
            0.0,
        ));
        let left = raw.x.max(vis.x);
        let right = raw.right().min(vis.right());
        (right > left).then(|| FlowRect::new(left, raw.y, right - left, raw.h))
    }

    fn resolve_active_cell_local_rect(
        &self,
        session: &super::DatabaseInlineSession,
    ) -> Option<(FlowRect, bool)> {
        let block_id = session.target.block_id();
        let (target_row, target_col, is_title) = match &session.target {
            DatabaseInlineTarget::LiveRichCell {
                row_id,
                column_id,
                is_title,
                ..
            } => (row_id.as_str(), column_id.as_str(), *is_title),
            DatabaseInlineTarget::ScalarCell {
                row_id, column_id, ..
            } => (row_id.as_str(), column_id.as_str(), false),
            _ => return None,
        };
        if let Some(active) = self
            .flow
            .database_active_cell_rect_for(block_id, target_row, target_col)
        {
            return Some(active);
        }
        if self
            .flow
            .database_state
            .ui_state(block_id)
            .is_some_and(|state| state.authoring.kanban_cell_origin.is_some())
        {
            return None;
        }
        let active_cal_day = self
            .flow
            .database_state
            .state_for(block_id)
            .authoring
            .active_cell
            .as_ref()
            .and_then(|ed| ed.calendar_day_index);
        let auth_hits = self.flow.database_authoring_hits(block_id);
        if is_title
            && let Some(h) = auth_hits.iter().find(|h| match &h.kind {
                database::DatabaseAuthoringHitKind::CalendarDragEventStart {
                    row_id,
                    day_index,
                } => row_id == target_row && active_cal_day.is_none_or(|d| d == *day_index),
                _ => false,
            })
        {
            return Some((h.rect, h.scrolls_x));
        }
        if let Some(h) = auth_hits.iter().rev().find(|h| match &h.kind {
            database::DatabaseAuthoringHitKind::EditCell {
                row_id, column_id, ..
            } => row_id == target_row && column_id == target_col,
            _ => false,
        }) {
            return Some((h.rect, h.scrolls_x));
        }
        None
    }

    /// Document-space anchor to reveal for an active Page database field.
    pub(crate) fn database_input_page_rect(&self, layout: &FlowLayout) -> Option<FlowRect> {
        if self.database_record_sheet.is_some() {
            return None;
        }
        let session = self.database_input.as_ref()?;
        let block_id = session.target.block_id();
        let block = layout.block(block_id)?;
        let rect = if session.target.is_popover_field() {
            self.flow.database_popover_anchor(block_id)?.rect
        } else if session.target.is_inline_search() {
            self.database_search_local_rect(block_id)?
        } else if matches!(session.target, DatabaseInlineTarget::DatabaseTitle { .. }) {
            self.database_title_local_rect(block_id)?
        } else {
            self.resolve_active_cell_local_rect(session)?.0
        };
        Some(rect.translated(block.x, block.y))
    }

    pub(super) fn database_search_local_rect(&self, block_id: &str) -> Option<FlowRect> {
        self.flow
            .database_authoring_hits(block_id)
            .iter()
            .find(|hit| hit.kind == database::DatabaseAuthoringHitKind::ToolbarSearchInput)
            .map(|hit| hit.rect)
    }

    fn database_title_local_rect(&self, block_id: &str) -> Option<FlowRect> {
        self.flow
            .database_authoring_hits(block_id)
            .iter()
            .find(|hit| hit.kind == database::DatabaseAuthoringHitKind::EditDatabaseTitle)
            .map(|hit| hit.rect)
    }

    pub(super) fn popover_field_font(&self, target: &DatabaseInlineTarget) -> (f32, f32) {
        if let DatabaseInlineTarget::SelectFilter { block_id, .. } = target
            && self
                .flow
                .database_state
                .state_for(block_id)
                .authoring
                .option_menu
                .is_none()
        {
            return (TYPOGRAPHY.font_sm_px, 400.0);
        }
        POPOVER_FIELD_FONT
    }

    /// Screen-space box `(rect, (font_size, font_weight))` of the active database inline input
    /// (cell or popover text box), accounting for horizontal table scroll and page vertical
    /// scroll.
    pub(crate) fn database_inline_screen_box(&self, w: &Window) -> Option<(FlowRect, (f32, f32))> {
        let session = self.database_input.as_ref()?;
        if session.target.is_inline_search() {
            let block_id = session.target.block_id();
            let local = self.database_search_local_rect(block_id)?;
            let rect = self.database_local_rect_to_screen(block_id, local, false, w)?;
            let (font, weight) = POPOVER_FIELD_FONT;
            return Some((rect, (font * rect.h / local.h, weight)));
        }
        if matches!(session.target, DatabaseInlineTarget::DatabaseTitle { .. }) {
            let block_id = session.target.block_id();
            let local = self.database_title_local_rect(block_id)?;
            let rect = self.database_local_rect_to_screen(block_id, local, false, w)?;
            let (font, weight) = database::DATABASE_TITLE_FONT;
            return Some((rect, (font * rect.h / local.h, weight)));
        }
        if matches!(session.target, DatabaseInlineTarget::RecordTitle { .. }) {
            return self.record_title_screen_box(w);
        }
        if self.database_record_sheet.is_some() {
            match &session.target {
                DatabaseInlineTarget::ScalarCell { column_id, .. }
                | DatabaseInlineTarget::LiveRichCell { column_id, .. } => {
                    return Some((
                        self.record_value_rect(super::RecordSlot::Field(column_id), w)?,
                        (14.0, 400.0),
                    ));
                }
                _ => {}
            }
        }
        let (_, layout, _) = self.active_overlay_target()?;
        if session.target.is_popover_field() {
            let (_, overlay) = self.database_popover_overlay(&layout, w)?;
            return Some((
                overlay.text_input_rect?,
                self.popover_field_font(&session.target),
            ));
        }
        let block_id = session.target.block_id();
        let block = layout.block(block_id)?;
        let (cell_rect, scrolls_x) = self.resolve_active_cell_local_rect(session)?;
        let rect = if scrolls_x && block.body.code_scroll.is_some() {
            self.database_clipped_local_rect_to_screen(block_id, cell_rect, true, w)?
        } else {
            self.database_local_rect_to_screen(block_id, cell_rect, scrolls_x, w)?
        };
        Some((rect, inline_cell_font(&session.target, cell_rect.h)))
    }

    /// Map a screen-space click inside the active database inline input to its UTF-16 offset.
    pub(crate) fn database_inline_character_index_for_point(
        &self,
        p: Point<Pixels>,
        w: &Window,
    ) -> Option<usize> {
        let session = self.database_input.as_ref()?;
        if self.database_record_sheet.is_none() && !session.target.is_popover_field() {
            let block_id = session.target.block_id();
            let target_ids = match &session.target {
                DatabaseInlineTarget::LiveRichCell {
                    row_id, column_id, ..
                } => Some((row_id.as_str(), column_id.as_str())),
                _ => None,
            };
            if let Some((target_row, target_col)) = target_ids
                && let Some((layout, t)) = self.database_flow_transform(w)
                && let Some(block) = layout.block(block_id)
                && let Some((_, scrolls_x)) = self
                    .flow
                    .database_active_cell_rect_for(block_id, target_row, target_col)
                && let Some(hit) = self.flow.database_active_cell_rich(block_id)
                && hit.row_id == target_row
                && hit.column_id == target_col
            {
                let (fx, fy) = t.screen_to_local(f32::from(p.x), f32::from(p.y));
                let local_x = fx - block.x + self.database_scroll_x(block, scrolls_x);
                let local_y = fy - block.y;
                return hit.rect.contains(local_x, local_y).then(|| {
                    hit.hit_text(local_x, local_y, &session.anchored.input.display_text())
                        .utf16_offset as usize
                });
            }
        }
        let (rect, (font_size, weight)) = self.database_inline_screen_box(w)?;
        let sx = f32::from(p.x);
        let sy = f32::from(p.y);
        if !rect.contains(sx, sy) {
            return None;
        }
        let b = InlineBoxLayout::new(
            &session.anchored.input,
            Some(&session.scroll_x),
            Some(&session.laid_cache),
            false,
            rect,
            font_size,
            weight,
            &self.theme.palette(),
            w,
        );
        let laid = &b.laid;
        let local_x = (sx - b.screen_x(0.0)).max(0.0);
        let target_line = ((sy - b.text_top_y).max(0.0) / b.lh).floor() as usize;
        let mut best_off = 0usize;
        let mut best_dist = f32::MAX;
        let mut u16_off = 0usize;
        for ch in b.display.chars() {
            let (cx, line) = laid.caret(u16_off);
            let dist = (line.abs_diff(target_line) as f32) * 10_000.0 + (cx - local_x).abs();
            if dist < best_dist {
                best_dist = dist;
                best_off = u16_off;
            }
            u16_off += ch.len_utf16();
        }
        let (cx, line) = laid.caret(u16_off);
        let dist = (line.abs_diff(target_line) as f32) * 10_000.0 + (cx - local_x).abs();
        if dist < best_dist {
            best_off = u16_off;
        }
        Some(best_off)
    }

    /// Screen-space IME candidate / caret bounds for the active database inline input.
    pub(crate) fn database_authoring_input_bounds(
        &self,
        r: Range<usize>,
        w: &Window,
    ) -> Option<Bounds<Pixels>> {
        let session = self.database_input.as_ref()?;
        if self.database_record_sheet.is_none() && !session.target.is_popover_field() {
            let block_id = session.target.block_id();
            if let DatabaseInlineTarget::LiveRichCell {
                row_id, column_id, ..
            } = &session.target
                && let Some((layout, t)) = self.database_flow_transform(w)
                && let Some(block) = layout.block(block_id)
                && let Some((_, scrolls_x)) = self
                    .flow
                    .database_active_cell_rect_for(block_id, row_id, column_id)
                && let Some(hit) = self.flow.database_active_cell_rich(block_id)
                && hit.row_id == *row_id
                && hit.column_id == *column_id
            {
                let lh = hit.text.line_height();
                let (cx_off, line) = hit.text.caret(r.start);
                let caret = FlowRect::new(
                    block.x + hit.text_origin.0 - self.database_scroll_x(block, scrolls_x) + cx_off,
                    block.y + hit.text_origin.1 + line as f32 * lh,
                    2.0,
                    lh,
                );
                return Some(t.rect_to_screen(&caret).bounds(point(px(0.0), px(0.0))));
            }
        }
        let (rect, (font_size, weight)) = self.database_inline_screen_box(w)?;
        let b = InlineBoxLayout::new(
            &session.anchored.input,
            Some(&session.scroll_x),
            Some(&session.laid_cache),
            true,
            rect,
            font_size,
            weight,
            &self.theme.palette(),
            w,
        );
        let lh = b.lh;
        let (cx, line) = b.laid.caret(r.start);
        let caret_x = b.screen_x(cx).clamp(
            b.inner_x,
            (b.inner_right() - INLINE_CARET_WIDTH_PX).max(b.inner_x),
        );
        let caret_y = (b.text_top_y + line as f32 * lh).min((rect.bottom() - lh).max(rect.y));
        Some(FlowRect::new(caret_x, caret_y, 2.0, lh).bounds(point(px(0.0), px(0.0))))
    }

    /// Position the caret of a newly focused database inline cell at the exact clicked character
    /// index rather than defaulting to `end..end`.
    pub(crate) fn place_database_inline_caret_at_point(
        &mut self,
        p: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .database_input
            .as_ref()
            .is_some_and(|s| !s.target.is_popover_field())
            && let Some(off) = self.database_inline_character_index_for_point(p, window)
        {
            let _ = self.database_authoring_input_edit(window, cx, |a| {
                a.input.select(off..off);
                None
            });
        }
    }

    /// Focus the first visible editable non-checkbox column of `row_id` into the database inline
    /// editor (used after `+ New Record` on both title and title-less tables).
    pub(crate) fn focus_database_first_editable_cell(
        &mut self,
        block_id: &str,
        row_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return;
        };
        let ui_state = self.flow.database_state.state_for(block_id);
        let active_view = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| db_data.views.iter().find(|v| v.id == id))
            .or_else(|| db_data.views.first());
        let first_col = active_view
            .and_then(|v| {
                let title_id = v
                    .header
                    .as_ref()
                    .and_then(|h| h.title_column.as_deref())
                    .filter(|id| !id.is_empty())
                    .or_else(|| {
                        db_data
                            .columns
                            .iter()
                            .find(|c| c.column_type == "title")
                            .map(|c| c.id.as_str())
                    });
                if let Some(tid) = title_id
                    && !v
                        .columns
                        .iter()
                        .any(|c| c.id == tid && c.hide == Some(true))
                {
                    let ty = db_data
                        .columns
                        .iter()
                        .find(|c| c.id == tid)
                        .map_or_else(|| "title".to_string(), |c| c.column_type.clone());
                    if database::is_editable_column_type(&ty) && ty != "checkbox" {
                        return Some((tid.to_string(), ty));
                    }
                }
                for vc in &v.columns {
                    if vc.hide == Some(true) {
                        continue;
                    }
                    if let Some(col) = db_data.columns.iter().find(|c| c.id == vc.id)
                        && database::is_editable_column_type(&col.column_type)
                        && col.column_type != "checkbox"
                    {
                        return Some((col.id.clone(), col.column_type.clone()));
                    }
                }
                None
            })
            .or_else(|| {
                db_data
                    .columns
                    .iter()
                    .find(|c| {
                        database::is_editable_column_type(&c.column_type)
                            && c.column_type != "checkbox"
                    })
                    .map(|c| (c.id.clone(), c.column_type.clone()))
            })
            .or_else(|| {
                db_data
                    .columns
                    .is_empty()
                    .then(|| ("title".to_string(), "title".to_string()))
            });
        let Some((col_id, col_type)) = first_col else {
            return;
        };
        let offset_at = self.utc_offset_resolver();
        let draft = db_data
            .rows
            .iter()
            .find(|r| r.row_id == row_id)
            .and_then(|row| {
                if col_type == "title" {
                    Some(row.title.plain.clone())
                } else {
                    db_data
                        .columns
                        .iter()
                        .find(|c| c.id == col_id)
                        .map(|col| initial_cell_draft(&db_data, row, col, &offset_at))
                }
            })
            .unwrap_or_default();
        let auth = self.flow.database_state.authoring_mut(block_id);
        auth.dismiss_popovers();
        auth.active_cell = Some(database::ActiveCellEditor {
            row_id: row_id.to_string(),
            column_id: col_id,
            col_type,
            draft,
            error: None,
            select_filter: String::new(),
            calendar_day_index: None,
        });
        let mut window = window;
        if let Some(w) = window.as_deref_mut() {
            self.editor_focus.focus(w, cx);
        }
        self.sync_database_authoring_input(window, cx);
    }
}

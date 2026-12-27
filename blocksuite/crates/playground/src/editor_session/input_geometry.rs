use std::ops::Range;

use ui::{Bounds, Pixels, Point, UTF16Selection, size};

use super::*;
use crate::block_flow::{FlowRect, ScrolledCode};

impl PlaygroundView {
    pub(crate) fn screen_rect(&self, r: FlowRect, w: &Window) -> Bounds<Pixels> {
        let (origin, canvas_size) = self.canvas_rect(w);
        Bounds::new(
            point(
                px(f32::from(origin.x)
                    + self
                        .current_page_geometry(f32::from(canvas_size.width))
                        .column_x
                    + r.x),
                px(f32::from(origin.y) + r.y - self.scroll_y),
            ),
            size(px(r.w), px(r.h)),
        )
    }

    /// Tests if the focused editor can delete a document selection by key.
    pub fn has_active_structural_delete_selection(&self, window: &Window) -> bool {
        let table_area = self.has_table_area();
        if !self.editor_focus.is_focused(window)
            || self.has_non_text_modal_open()
            || self.has_edgeless_link_picker()
            || self.overlays.active_text_field().is_some()
            || (self.table_cell.is_some() && !table_area)
            || self.caption_editor.is_some()
            || self.edgeless.authoring.label_editor().is_some()
            || self.database_input.is_some()
        {
            return false;
        }
        table_area
            || ((self.mode != crate::PlaygroundMode::Edgeless
                || self.edgeless.authoring.editing_spatial_block().is_some())
                && self.editor.preedit.is_none()
                && (!self.editor.block_selection.is_empty()
                    || self.editor.selection.as_ref().is_some_and(|selection| {
                        selection.anchor.block_id != selection.focus.block_id
                    })))
    }

    pub(super) fn input_selected_text_range(&self) -> Option<UTF16Selection> {
        if self.has_non_text_modal_open() || self.has_table_area() {
            return None;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_selection();
        }
        if let Some(link) = self.overlays.active_text_field() {
            let (range, reversed) = link.shown_selection();
            return Some(UTF16Selection { range, reversed });
        }
        if let Some(cell) = self.table_cell.as_ref() {
            let (range, reversed) = cell.input.shown_selection();
            return Some(UTF16Selection { range, reversed });
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            let (range, reversed) = ed.input.shown_selection();
            return Some(UTF16Selection { range, reversed });
        }
        if let Some(ed) = self.edgeless.authoring.label_editor() {
            let (range, reversed) = ed.shown_selection();
            return Some(UTF16Selection { range, reversed });
        }
        if let Some(db_in) = self.database_input.as_ref() {
            let (range, reversed) = db_in.anchored.input.shown_selection();
            return Some(UTF16Selection { range, reversed });
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return None;
        }
        if let Some((_, r)) = self.composed_range()
            && let Some(pre) = &self.editor.preedit
        {
            return Some(UTF16Selection {
                range: r.start as usize + pre.selected.start..r.start as usize + pre.selected.end,
                reversed: false,
            });
        }
        let sel = self.editor.selection.as_ref()?;
        let f = sel.focus.offset() as usize;
        let a = if sel.anchor.block_id == sel.focus.block_id {
            sel.anchor.offset() as usize
        } else {
            f
        };
        Some(UTF16Selection {
            range: a.min(f)..a.max(f),
            reversed: a > f,
        })
    }

    pub(super) fn input_marked_text_range(&self) -> Option<Range<usize>> {
        if self.has_non_text_modal_open() || self.has_table_area() {
            return None;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_query()?.marked_range();
        }
        if let Some(link) = self.overlays.active_text_field() {
            return link.marked_range();
        }
        if let Some(cell) = self.table_cell.as_ref() {
            return cell.input.marked_range();
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            return ed.input.marked_range();
        }
        if let Some(ed) = self.edgeless.authoring.label_editor() {
            return ed.marked_range();
        }
        if let Some(db_in) = self.database_input.as_ref() {
            return db_in.anchored.input.marked_range();
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return None;
        }
        let (_, r) = self.composed_range()?;
        let start = r.start as usize;
        Some(start..start + self.editor.preedit.as_ref()?.text.encode_utf16().count())
    }

    pub(super) fn input_selection_bounds_for_range(
        &mut self,
        r: Range<usize>,
        w: &mut Window,
    ) -> Vec<Bounds<Pixels>> {
        if self.has_non_text_modal_open() {
            return Vec::new();
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_field(w).into_iter().collect();
        }
        // The link field answers with its box: candidates open under the field.
        if let Some(link) = self.overlays.active_text_field() {
            return link
                .bounds()
                .map(|field| field.bounds(point(px(0.0), px(0.0))))
                .into_iter()
                .collect();
        }
        if self.has_table_area() {
            return Vec::new();
        }
        if self.table_cell.is_some() {
            if let Some(layout) = self.ensure_layout(
                self.current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                    .column_width,
                w,
            ) {
                return self.table_cell_selection_bounds(r, &layout, w);
            }
            return vec![];
        }
        if self.caption_editor.is_some() {
            if self.mode == crate::PlaygroundMode::Page {
                let col_w = self
                    .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                    .column_width;
                let _ = self.ensure_layout(col_w, w);
            }
            return self.caption_selection_bounds(r, w);
        }
        if let Some(bounds) = self.database_authoring_input_bounds(r.clone(), w) {
            return vec![bounds];
        }
        if self.mode == crate::PlaygroundMode::Edgeless {
            if let Some(bounds) = self.edgeless_label_screen_bounds(w) {
                return vec![bounds];
            }
            if self.edgeless.authoring.editing_spatial_block().is_none() {
                return vec![];
            }
            if let Some(sel) = &self.editor.selection {
                let id = self
                    .composed_range()
                    .map(|(id, _)| id)
                    .unwrap_or_else(|| sel.focus.block_id.clone());
                if let Some(bounds) = self.edgeless_spatial_block_caret_bounds(&id, r.start as u64)
                {
                    return vec![bounds];
                }
            }
        }
        let Some(sel) = &self.editor.selection else {
            return vec![];
        };
        let id = self
            .composed_range()
            .map(|(id, _)| id)
            .unwrap_or_else(|| sel.focus.block_id.clone());
        let Some(layout) = self.ensure_layout(
            self.current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width,
            w,
        ) else {
            return vec![];
        };
        let Some(block) = layout.block(&id) else {
            return vec![];
        };
        let mut rects = Self::world_spans(block, r.start as u64..r.end as u64);
        if rects.is_empty()
            && let Some(caret) = block.caret_rect(DocPoint::new(&id, r.start as u64).caret)
        {
            rects.push(caret);
        }
        // The lines of a sideways-scrolled code block sit left of their layout; what the
        // input method is told follows them and stays inside the code area.
        if let Some(code) = ScrolledCode::of_block(block, self.overlays.code_scroll_x(&id)) {
            let caret = rects.len() == 1 && rects[0].w <= 1.0;
            rects = rects
                .into_iter()
                .filter_map(|rect| {
                    if caret {
                        code.caret(rect)
                    } else {
                        code.span(rect)
                    }
                })
                .collect();
        }
        rects.into_iter().map(|r| self.screen_rect(r, w)).collect()
    }

    pub(super) fn input_character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        w: &mut Window,
    ) -> Option<usize> {
        if self.has_non_text_modal_open() {
            return None;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_index_for_point(p, w);
        }
        if let Some(idx) = self
            .overlays
            .multiline_hit_test_point(f32::from(p.x), f32::from(p.y))
        {
            return Some(idx);
        }
        if let Some(link) = self.overlays.active_text_field() {
            let (selection, reversed) = link.shown_selection();
            return link
                .bounds()
                .filter(|field| field.contains(f32::from(p.x), f32::from(p.y)))
                .map(|_| {
                    if reversed {
                        selection.start
                    } else {
                        selection.end
                    }
                });
        }
        if self.has_table_area() {
            return None;
        }
        if self.table_cell.is_some() {
            return self.table_cell_character_index_for_point(p, w);
        }
        if self.caption_editor.is_some() {
            return self.caption_character_index_for_point(p, w);
        }
        if self.database_input.is_some() {
            return self.database_inline_character_index_for_point(p, w);
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.label_editor().is_some()
        {
            let (x, y) = (f32::from(p.x), f32::from(p.y));
            return self
                .edgeless_point_in_label_editor(x, y, w)
                .then(|| self.hit_label_editor_at(x, y, w))
                .flatten()
                .map(|(offset, _)| offset);
        }
        let p = self.input_point(p, w)?;
        (self.editor.selection.as_ref()?.focus.block_id == p.block_id)
            .then_some(p.offset() as usize)
    }

    pub(super) fn input_text_configuration(&self) -> ui::TextInputConfiguration {
        if self.overlays.active_text_field().is_some() || self.wants_code_input_mode() {
            return ui::TextInputConfiguration::default();
        }
        let prose = ui::TextInputConfiguration {
            autocorrect: true,
            autocapitalize: ui::Autocapitalize::Sentences,
            suggestions: true,
            input_action: ui::TextInputAction::Enter,
        };
        if self.table_cell.is_some()
            || self.caption_editor.is_some()
            || self.database_input.is_some()
            || self.edgeless.authoring.label_editor().is_some()
        {
            return prose;
        }
        if self.editor.selection.is_some() {
            prose
        } else {
            ui::TextInputConfiguration::default()
        }
    }

    /// Whether the active editor caret is inside a code block or inline code mark, signaling
    /// platform hosts (iOS / Android / Web) to disable auto-capitalization, autocorrect, and suggestions.
    pub fn wants_code_input_mode(&self) -> bool {
        if self.overlays.active_text_field().is_some()
            || self.table_cell.is_some()
            || self.caption_editor.is_some()
            || self.database_input.is_some()
            || self.edgeless.authoring.label_editor().is_some()
        {
            return false;
        }
        let Some(sel) = self.editor.selection.as_ref() else {
            return false;
        };
        let Some(block) = self
            .page_snapshot()
            .and_then(|s| s.block(&sel.focus.block_id))
        else {
            return false;
        };
        if matches!(block.content, BlockContent::Code { .. }) {
            return true;
        }
        if let Some(pending_code) = self.editor.pending_marks.get("code") {
            return pending_code
                .as_ref()
                .is_some_and(|v| !matches!(v, y_octo::Any::False | y_octo::Any::Null));
        }
        let rich = match &block.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => Some(text),
            _ => None,
        };
        let Some(rich) = rich else {
            return false;
        };
        let target = sel.focus.offset();
        let mut cursor = 0_u64;
        for op in &rich.delta {
            if let y_octo::TextDeltaOp::Insert { insert, format } = op {
                let len = match insert {
                    y_octo::TextInsert::Text(s) => s.encode_utf16().count() as u64,
                    _ => 1,
                };
                let has_code = format
                    .as_ref()
                    .and_then(|f| f.get("code"))
                    .is_some_and(|v| !matches!(v, y_octo::Any::False | y_octo::Any::Null));
                if has_code && target > cursor && target <= cursor + len {
                    return true;
                }
                cursor += len;
            }
        }
        false
    }
}

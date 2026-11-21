use crate::{
    PlaygroundView,
    database_authoring::{RecordParagraph, RecordSlot},
};
use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{Context, Pixels, Point, Window};

impl PlaygroundView {
    pub(crate) fn record_value_rect(&self, slot: RecordSlot, window: &Window) -> Option<FlowRect> {
        let p = self.prepare_record_sheet(&self.theme.palette(), window)?;
        let body_top = p.sheet_top + p.sheet_h - p.body_viewport_h;
        let mut y = body_top - p.scroll_y + p.title_card_h + 10.0;
        for (hidden, rows) in [(false, &p.visible_rows), (true, &p.hidden_rows)] {
            if hidden {
                if p.hidden_count == 0 {
                    continue;
                }
                y += 46.0;
                if !p.hidden_expanded {
                    continue;
                }
                y += 10.0;
            }
            for row in rows {
                if matches!(slot, RecordSlot::Field(id) if row.col_id == id) {
                    let rect = FlowRect::new(
                        p.sheet_left + 129.0,
                        y + 3.0,
                        p.value_w,
                        (row.row_h - 6.0).max(1.0),
                    );
                    return (rect.bottom() > body_top && rect.y < p.sheet_top + p.sheet_h)
                        .then_some(rect);
                }
                y += row.row_h;
            }
        }
        if matches!(slot, RecordSlot::AddProperty) {
            return Some(FlowRect::new(
                p.sheet_left + 17.0,
                y + 10.0,
                p.sheet_w - 34.0,
                34.0,
            ));
        }
        y += 54.0;
        for (child, _, height) in p.notes {
            if matches!(slot, RecordSlot::Note(id) if child == id) {
                let rect = FlowRect::new(p.sheet_left + 17.0, y, p.sheet_w - 34.0, height);
                return (rect.bottom() > body_top && rect.y < p.sheet_top + p.sheet_h)
                    .then_some(rect);
            }
            y += height + 10.0;
        }
        None
    }

    pub(super) fn finish_record_sheet_field_edit(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_record_date_picker(cx);
        self.finish_record_edit(window, cx);
    }

    pub(super) fn record_field_press(
        &mut self,
        column: &str,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_database_write_readonly() {
            return;
        }
        let Some((block, row)) = self
            .database_record_sheet
            .as_ref()
            .map(|s| (s.block_id.clone(), s.row_id.clone()))
        else {
            return;
        };
        let Some(col) = self
            .database_snapshot_data(&block)
            .and_then(|db| db.columns.into_iter().find(|c| c.id == column))
        else {
            return;
        };
        let Some(rect) = self.record_value_rect(RecordSlot::Field(column), window) else {
            return;
        };
        if matches!(
            col.column_type.as_str(),
            "created-time" | "last-edited-time" | "image" | "checkbox"
        ) {
            return;
        }
        self.finish_record_sheet_field_edit(Some(window), cx);
        let kind = if col.column_type == "progress" {
            Hit::SetProgress {
                row_id: row,
                column_id: col.id,
            }
        } else {
            Hit::EditCell {
                row_id: row,
                column_id: col.id,
                col_type: col.column_type,
            }
        };
        let hit = DatabaseAuthoringHit {
            rect: FlowRect::new(
                rect.x,
                rect.y,
                if matches!(kind, Hit::SetProgress { .. }) {
                    (rect.w - 46.0).max(1.0)
                } else {
                    rect.w
                },
                rect.h,
            ),
            kind,
            scrolls_x: false,
        };
        if let Hit::SetProgress { row_id, column_id } = &hit.kind {
            self.start_database_progress_scrub(
                &block,
                row_id,
                column_id,
                &hit,
                f32::from(pos.x),
                cx,
            );
            return;
        }
        self.dispatch_database_authoring_hit(&block, &hit, f32::from(pos.x), Some(window), cx);
        self.place_database_inline_caret_at_point(pos, window, cx);
    }

    pub(super) fn record_add_property(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_database_write_readonly() {
            return;
        }
        let Some(block) = self
            .database_record_sheet
            .as_ref()
            .map(|s| s.block_id.clone())
        else {
            return;
        };
        self.finish_record_sheet_field_edit(Some(window), cx);
        self.update_database_authoring(
            &block,
            |auth| {
                auth.toolbar_panel = Some(database::ActiveToolbarPanel::NewProperty);
            },
            cx,
        );
    }

    pub(super) fn record_neighbours(&self) -> [Option<String>; 2] {
        let Some(sheet) = &self.database_record_sheet else {
            return [None, None];
        };
        let Some(BlockContent::Database(db)) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(&sheet.block_id))
            .map(|n| &n.content)
        else {
            return [None, None];
        };
        let state = self.flow.database_state.state_for(&sheet.block_id);
        let Some(view) = state
            .active_view_id
            .as_ref()
            .and_then(|id| db.views.iter().find(|v| v.id == *id))
            .or_else(|| db.views.first())
        else {
            return [None, None];
        };
        let rows = database::filter_and_sort_view_rows(view, db, &self.page_titles);
        let Some(i) = rows.iter().position(|r| r.row_id == sheet.row_id) else {
            return [None, None];
        };
        [i.checked_sub(1).and_then(|n| rows.get(n)), rows.get(i + 1)]
            .map(|r| r.map(|r| r.row_id.clone()))
    }

    pub(super) fn record_note_press(
        &mut self,
        child: &str,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_database_write_readonly() {
            return;
        }
        let note = if child.is_empty() {
            RecordParagraph::Draft(self.fresh_block_id())
        } else {
            RecordParagraph::Existing(child.to_string())
        };
        if !self
            .database_record_sheet
            .as_ref()
            .is_some_and(|s| s.note_editing.as_ref().is_some_and(|n| n.id() == note.id()))
        {
            self.finish_record_sheet_field_edit(Some(window), cx);
            if let Some(sheet) = self.database_record_sheet.as_mut() {
                sheet.note_editing = Some(note);
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            self.sync_database_authoring_input(Some(window), cx);
        }
        self.editor_focus.focus(window, cx);
        if let Some(offset) = self.database_inline_character_index_for_point(pos, window) {
            self.database_authoring_input_edit(window, cx, |a| {
                a.input.select(offset..offset);
                None
            });
        }
    }

    pub(crate) fn splice_record_note(
        &mut self,
        row: &str,
        child: &str,
        start: usize,
        del: usize,
        insert: &str,
        now: u64,
    ) -> bool {
        let Some(sheet) = &self.database_record_sheet else {
            return false;
        };
        let Some(note) = sheet
            .note_editing
            .as_ref()
            .filter(|n| n.id() == child && sheet.row_id == row)
        else {
            return false;
        };
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        let Some(parent) = snapshot.block(row) else {
            return false;
        };
        let draft = matches!(note, RecordParagraph::Draft(_));
        if note.text(parent).is_none()
            || (draft && (insert.is_empty() || snapshot.block(child).is_some()))
        {
            return false;
        }
        let Ok(page) = self.page_mut() else {
            return false;
        };
        let result = if !draft {
            let mut delta = Vec::new();
            if start > 0 {
                delta.push(y_octo::TextDeltaOp::Retain {
                    retain: start as u64,
                    format: None,
                });
            }
            if del > 0 {
                delta.push(y_octo::TextDeltaOp::Delete { delete: del as u64 });
            }
            if !insert.is_empty() {
                delta.push(y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(insert.to_string()),
                    format: None,
                });
            }
            page.apply_text_delta(child, "prop:text", &delta, now)
        } else {
            page.add_block(
                child,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: insert.to_string(),
                },
                Some(row),
                None,
                now,
            )
        };
        let changed = result.ok().flatten().is_some();
        if changed
            && draft
            && let Some(sheet) = &mut self.database_record_sheet
        {
            sheet.note_editing = Some(RecordParagraph::Existing(child.to_string()));
        }
        changed
    }
}

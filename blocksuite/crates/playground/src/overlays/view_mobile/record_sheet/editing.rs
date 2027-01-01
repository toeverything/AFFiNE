use crate::{PlaygroundView, database_authoring::RecordSlot};
use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit},
};
use blocksuite_playground_doc::read::BlockContent;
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
                y += 10.0 + p.hidden_toggle_h;
                if !p.hidden_expanded {
                    continue;
                }
                y += 10.0;
            }
            for row in rows {
                if matches!(slot, RecordSlot::Field(id) if row.col_id == id) {
                    let value_x = p.sheet_left
                        + p.border
                        + if window.layout_direction().is_rtl() {
                            20.0
                        } else {
                            128.0
                        };
                    let rect =
                        FlowRect::new(value_x, y + 3.0, p.value_w, (row.row_h - 6.0).max(1.0));
                    return (rect.bottom() > body_top && rect.y < p.sheet_top + p.sheet_h)
                        .then_some(rect);
                }
                y += row.row_h;
            }
        }
        if matches!(slot, RecordSlot::AddProperty) {
            return Some(FlowRect::new(
                p.sheet_left + p.border + 16.0,
                y + 10.0,
                p.sheet_w - 2.0 * p.border - 32.0,
                p.add_row_h,
            ));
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
        let Some((block, row)) = self
            .database_record_sheet
            .as_ref()
            .map(|s| (s.block_id.clone(), s.row_id.clone()))
        else {
            return;
        };
        if self.is_database_block_write_readonly(&block) {
            return;
        }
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
        let Some(block) = self
            .database_record_sheet
            .as_ref()
            .map(|s| s.block_id.clone())
        else {
            return;
        };
        if self.is_database_block_write_readonly(&block) {
            return;
        }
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

    /// Mirrors BlockSuite `0.27.5` `NoteRenderer.addNote`: creates a linked document titled after
    /// the current plain-text row, replaces the row's `prop:text` with a `LinkedPage` reference
    /// in a single undoable transaction, closes the record sheet, and opens the new document via
    /// `ReferenceOpenMode::CenterPeek` on desktop or `ReferenceOpenMode::ActiveView` on touch and
    /// narrow viewports (falling back to standalone `open_linked_doc` without a host handler).
    pub(super) fn record_create_linked_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((block_id, row_id)) = self
            .database_record_sheet
            .as_ref()
            .map(|s| (s.block_id.clone(), s.row_id.clone()))
        else {
            return;
        };
        if self.is_database_block_write_readonly(&block_id) {
            return;
        }
        self.finish_record_sheet_field_edit(Some(window), cx);
        let Some(row_title) = self.database_snapshot_data(&block_id).and_then(|db| {
            db.rows
                .into_iter()
                .find(|r| r.row_id == row_id)
                .map(|r| r.title)
        }) else {
            return;
        };
        if !super::is_pure_text_title(&row_title) {
            return;
        }
        let text_len = {
            let Some(page) = self.page() else {
                return;
            };
            let block_target =
                y_octo::TypeTarget::Path(y_octo::TypePath::root("blocks").key(&row_id));
            let Ok(Some(y_octo::SessionReadValue::Text(id))) =
                page.inner().get_map_value(&block_target, "prop:text")
            else {
                return;
            };
            let Ok(len) = page
                .inner()
                .read_text_len(&y_octo::TypeTarget::Identity(id))
            else {
                return;
            };
            len
        };
        let doc_title = row_title.plain.trim().to_string();
        let Ok(summary) =
            self.create_linked_doc(&doc_title, crate::directory::EditorDocMode::Page, None)
        else {
            return;
        };
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let attrs = y_octo::TextAttributes::from([(
                "reference".to_string(),
                y_octo::Any::Object(Box::new(
                    [
                        ("type".to_string(), y_octo::Any::String("LinkedPage".into())),
                        (
                            "pageId".to_string(),
                            y_octo::Any::String(summary.id.to_string()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )),
            )]);
            let mut delta = Vec::new();
            if text_len > 0 {
                delta.push(y_octo::TextDeltaOp::Delete { delete: text_len });
            }
            delta.push(y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: Some(attrs),
            });
            let commit = page
                .apply_text_delta(&row_id, "prop:text", &delta, now_ms)
                .ok()
                .flatten();
            if commit.is_some() {
                let _ = page.stop_capturing();
            }
            commit
        });
        if commit.is_none() {
            return;
        }
        let open_mode = if self.record_sheet_is_desktop_peek() {
            super::ReferenceOpenMode::CenterPeek
        } else {
            super::ReferenceOpenMode::ActiveView
        };
        self.apply_database_commit(commit, Some(window), cx);
        self.close_record_sheet_panel(cx);
        self.dispatch_open_doc_request(
            super::OpenDocRequest {
                doc_id: summary.id.to_string(),
                mode: Some(crate::directory::EditorDocMode::Page),
                block_ids: Vec::new(),
                element_ids: Vec::new(),
                open_mode,
            },
            window,
            cx,
        );
    }
}

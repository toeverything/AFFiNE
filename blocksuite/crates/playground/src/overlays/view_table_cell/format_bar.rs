//! The formatting toolbar over a text selection inside the focused `affine:table` cell:
//! inline marks, links, and highlight colors, each written to the cell text as one undo step.

use blocksuite_editor::inline_input::utf16_len;
use blocksuite_playground_doc::{read::BlockContent, session::split_delta};
use ui::{Context, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, FlowRect},
    overlays::{
        DocEdit, SelectionFormat, SelectionFormatKind, bounding_rect, link_spans_in_range,
        marks_in_range, view_format_bar::slice_utf16,
    },
};

impl PlaygroundView {
    /// The focused cell's non-empty text selection when the formatting toolbar may act on
    /// it: no cell area, no composition, no table control in use, and a writable table.
    fn table_cell_format_target(&self) -> Option<&super::InlineTableCell> {
        self.table_cell.as_ref().filter(|cell| {
            self.editor.selection.is_none()
                && cell.area.is_none()
                && !cell.input.selection.is_empty()
                && !cell.input.composing()
                && cell.axis_menu.is_none()
                && cell.axis_drag.is_none()
                && cell.col_resize_drag.is_none()
                && !self.table_is_readonly()
        })
    }

    /// What the formatting toolbar shows for a text selection inside the focused cell. It
    /// waits while a pointer drag selects text, like a body selection.
    pub(crate) fn table_cell_selection_format(
        &self,
        layout: &FlowLayout,
    ) -> Option<SelectionFormat> {
        let cell = self.table_cell_format_target().filter(|c| !c.dragging)?;
        let selection = cell.input.selection.clone();
        let BlockContent::Table(table) = &self.page_snapshot()?.block(&cell.block_id)?.content
        else {
            return None;
        };
        let text = &table
            .cells
            .get(&(cell.row_id.clone(), cell.column_id.clone()))?
            .text;
        let (bx, by, hit) =
            Self::find_table_cell_hit(layout, &cell.block_id, &cell.row_id, &cell.column_id)?;
        let line_h = hit.text.line_height();
        let origin_x = bx + hit.text_origin.0 - self.overlays.code_scroll_x(&cell.block_id);
        let origin_y = by + hit.text_origin.1;
        let spans: Vec<FlowRect> = hit
            .text
            .selection_spans(selection.start, selection.end)
            .into_iter()
            .map(|(line, a, b)| {
                FlowRect::new(
                    origin_x + a,
                    origin_y + line as f32 * line_h,
                    (b - a).max(1.0),
                    line_h,
                )
            })
            .collect();
        let anchor_world = bounding_rect(&spans)?;
        Some(SelectionFormat {
            kind: SelectionFormatKind::TableCellText,
            anchor_world,
            marks: marks_in_range(text, selection.start, selection.end),
            align: None,
            selected_text: Some(cell.input.selected_text().to_owned().into()),
            link_spans: Some(link_spans_in_range(text, selection.start, selection.end)),
            page_text: None,
            current_turn_into_id: None,
            can_create_table: false,
        })
    }

    /// Carry out a formatting toolbar edit on the focused cell's selection. Returns `false`
    /// when the edit is not for a table cell.
    pub(in crate::overlays) fn table_cell_overlay_edit(
        &mut self,
        edit: &DocEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.table_cell_format_target().is_none() {
            return false;
        }
        match edit {
            DocEdit::Mark(mark) => self.toggle_table_cell_mark(mark, window, cx),
            DocEdit::ColorMark { key, value } => self.format_table_cell_selection(
                TextAttributes::from([(
                    (*key).to_owned(),
                    value.map_or(Any::Null, |v| Any::String(v.to_owned())),
                )]),
                window,
                cx,
            ),
            DocEdit::Link {
                url,
                display_text,
                expected_prev_text,
                expected_prev_links,
                ..
            } => {
                if self.table_cell_link_matches(
                    expected_prev_links.as_deref(),
                    expected_prev_text.as_deref(),
                ) {
                    self.link_table_cell_selection(
                        url.as_deref(),
                        display_text.as_deref(),
                        window,
                        cx,
                    );
                }
            }
            _ => return false,
        }
        true
    }

    /// Compare the open link field's original selection against the current document.
    fn table_cell_link_matches(
        &self,
        expected_links: Option<&[(usize, usize, String)]>,
        expected_text: Option<&str>,
    ) -> bool {
        let Some(cell) = self.table_cell.as_ref() else {
            return false;
        };
        let Some(table) = self
            .page()
            .and_then(|page| page.read_table_block(&cell.block_id).ok().flatten())
        else {
            return false;
        };
        let Some(live_cell) = table
            .cells
            .get(&(cell.row_id.clone(), cell.column_id.clone()))
        else {
            return false;
        };
        let range = &cell.input.selection;
        let text = &live_cell.text;
        range.end <= utf16_len(&text.plain)
            && expected_text.is_some_and(|expected| {
                slice_utf16(&text.plain, range.start, range.end) == expected
            })
            && expected_links.is_some_and(|expected| {
                link_spans_in_range(text, range.start, range.end).as_slice() == expected
            })
    }

    /// Link the focused cell's selection to `url`, or clear its link when `url` is `None`. A
    /// changed `display_text` replaces the selected text and keeps the marks of its first unit.
    fn link_table_cell_selection(
        &mut self,
        url: Option<&str>,
        display_text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = url.map_or(Any::Null, |url| Any::String(url.to_owned()));
        let Some(cell) = self.table_cell.as_ref() else {
            return;
        };
        let selection = cell.input.selection.clone();
        let replacement = display_text
            .filter(|text| url.is_some() && !text.is_empty() && *text != cell.input.selected_text())
            .map(str::to_owned);
        let Some(replacement) = replacement else {
            self.format_table_cell_selection(
                TextAttributes::from([("link".to_owned(), link)]),
                window,
                cx,
            );
            return;
        };
        let Some(mut format) = self.table_cell_first_selected_format() else {
            return;
        };
        format.insert("link".to_owned(), link);
        let mut delta = Vec::with_capacity(3);
        if selection.start > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: selection.start as u64,
                format: None,
            });
        }
        let inserted = utf16_len(&replacement);
        delta.extend([
            TextDeltaOp::Delete {
                delete: selection.len() as u64,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(replacement),
                format: Some(format),
            },
        ]);
        self.commit_table_cell_delta(
            &delta,
            Some(selection.start..selection.start + inserted),
            window,
            cx,
        );
    }

    /// The attributes of the first selected unit in the focused cell.
    fn table_cell_first_selected_format(&self) -> Option<TextAttributes> {
        let cell = self.table_cell.as_ref()?;
        let BlockContent::Table(table) = &self.page_snapshot()?.block(&cell.block_id)?.content
        else {
            return None;
        };
        let text = &table
            .cells
            .get(&(cell.row_id.clone(), cell.column_id.clone()))?
            .text;
        let (_, tail) = split_delta(&text.delta, cell.input.selection.start as u64).ok()?;
        Some(
            tail.into_iter()
                .find_map(|op| match op {
                    TextDeltaOp::Insert { format, .. } => Some(format.unwrap_or_default()),
                    _ => None,
                })
                .unwrap_or_default(),
        )
    }
}

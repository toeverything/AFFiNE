use std::ops::Range;

use blocksuite_playground_doc::{read::BlockContent, session::split_delta};
use ui::{Context, KeyDownEvent, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::PlaygroundView;

/// The closing character that pairs with an opening bracket or quote.
pub(super) fn closing_bracket(open: &str) -> Option<&'static str> {
    Some(match open {
        "(" => ")",
        "[" => "]",
        "{" => "}",
        "\"" => "\"",
        "'" => "'",
        "`" => "`",
        _ => return None,
    })
}

impl PlaygroundView {
    pub(super) fn table_cell_rich_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let cell = self.table_cell.as_ref()?;
        if cell.area.is_some() || cell.input.selection.is_empty() {
            return None;
        }
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let command = modifiers.secondary(cx);
        if command && !modifiers.alt {
            let mark = match (stroke.key.as_str(), modifiers.shift) {
                ("b", false) => "bold",
                ("i", false) => "italic",
                ("u", false) => "underline",
                ("s", true) => "strike",
                ("e", false) => "code",
                _ => return None,
            };
            if !self.table_is_readonly() {
                self.toggle_table_cell_mark(mark, window, cx);
            }
            return Some(());
        }
        if modifiers.platform || modifiers.control || self.table_is_readonly() {
            return None;
        }
        let open = stroke.key_char.as_deref().unwrap_or(&stroke.key);
        let close = closing_bracket(open)?;
        self.wrap_table_cell_selection(open, close, window, cx);
        Some(())
    }

    /// Whether every unit of the focused cell's selection carries `mark`.
    pub(super) fn table_cell_selection_has_mark(&self, mark: &str) -> Option<bool> {
        let cell = self.table_cell.as_ref()?;
        let selection = cell.input.selection.clone();
        let BlockContent::Table(table) = &self.page_snapshot()?.block(&cell.block_id)?.content
        else {
            return None;
        };
        let text = &table
            .cells
            .get(&(cell.row_id.clone(), cell.column_id.clone()))?
            .text;
        let (_, tail) = split_delta(&text.delta, selection.start as u64).ok()?;
        let (selected, _) = split_delta(&tail, selection.len() as u64).ok()?;
        Some(selected.iter().all(|op| {
            matches!(
                op,
                TextDeltaOp::Insert { format: Some(format), .. }
                    if format.get(mark) == Some(&Any::True)
            )
        }))
    }

    /// Toggle a boolean inline mark over the focused cell's selection in one undo step.
    pub(super) fn toggle_table_cell_mark(
        &mut self,
        mark: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(marked) = self.table_cell_selection_has_mark(mark) else {
            return;
        };
        let value = if marked { Any::Null } else { Any::True };
        self.format_table_cell_selection(
            TextAttributes::from([(mark.to_owned(), value)]),
            window,
            cx,
        );
    }

    /// Write `attributes` over the focused cell's selection in one undo step.
    pub(super) fn format_table_cell_selection(
        &mut self,
        attributes: TextAttributes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.table_cell.as_ref().map(|c| c.input.selection.clone()) else {
            return;
        };
        let mut delta = retain_to(selection.start);
        delta.push(TextDeltaOp::Retain {
            retain: selection.len() as u64,
            format: Some(attributes),
        });
        self.commit_table_cell_delta(&delta, None, window, cx);
    }

    /// Put `open` and `close` around the focused cell's non-empty selection in one undo step,
    /// and keep the wrapped text selected.
    pub(super) fn wrap_table_cell_selection(
        &mut self,
        open: &str,
        close: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self
            .table_cell
            .as_ref()
            .map(|c| c.input.selection.clone())
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let mut delta = retain_to(selection.start);
        delta.extend([
            TextDeltaOp::Insert {
                insert: TextInsert::Text(open.into()),
                format: None,
            },
            TextDeltaOp::Retain {
                retain: selection.len() as u64,
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(close.into()),
                format: None,
            },
        ]);
        let shift = open.encode_utf16().count();
        let wrapped = selection.start + shift..selection.end + shift;
        self.commit_table_cell_delta(&delta, Some(wrapped), window, cx);
    }

    /// Apply `delta` to the focused cell's text as its own undo step. `select` sets the
    /// selection after the edit; `None` keeps it.
    pub(super) fn commit_table_cell_delta(
        &mut self,
        delta: &[TextDeltaOp],
        select: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((block, row, column, reversed)) = self.table_cell.as_ref().map(|c| {
            (
                c.block_id.clone(),
                c.row_id.clone(),
                c.column_id.clone(),
                c.input.reversed,
            )
        }) else {
            return;
        };
        let now = self.now_ms(cx) as u64;
        let result = self.page_mut().and_then(|page| {
            page.stop_capturing()?;
            let commit = page.apply_table_cell_text_delta(&block, &row, &column, delta, now);
            page.stop_capturing()?;
            commit
        });
        match result {
            Ok(Some(commit)) => {
                self.did_table_cell_commit(&block, commit);
                self.sync_table_cell_from_snapshot();
                if let Some(range) = select {
                    self.table_cell_input(window, cx, |cell| {
                        cell.input.select(range);
                        cell.input.reversed = reversed;
                    });
                } else {
                    self.reset_caret_blink(cx);
                    cx.notify();
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("table cell edit: {error}"),
        }
    }
}

fn retain_to(start: usize) -> Vec<TextDeltaOp> {
    let mut delta = Vec::with_capacity(4);
    if start > 0 {
        delta.push(TextDeltaOp::Retain {
            retain: start as u64,
            format: None,
        });
    }
    delta
}

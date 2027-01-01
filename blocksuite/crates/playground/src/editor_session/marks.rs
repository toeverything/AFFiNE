//! Inline marks (`bold`, `italic`, `underline`, `strike`, `code`) on the text selection, on
//! the caret, and on a block selection, as BlockSuite `toggleTextStyleCommand` does.

use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode},
    session::{FormatWrite, split_delta},
};
use y_octo::{Any, TextAttributes, TextDeltaOp};

use super::*;

/// Whether every unit of `delta` carries `key`, as BlockSuite `getFormat` reads a range.
fn carries_mark(delta: &[TextDeltaOp], key: &str) -> bool {
    delta.iter().all(|op| {
        matches!(op, TextDeltaOp::Insert { format: Some(f), .. } if f.get(key) == Some(&Any::True))
    })
}

/// The block of `formats` when they all write to one block.
pub(crate) fn single_format_block<'a>(formats: &[FormatWrite<'a>]) -> Option<&'a str> {
    let ((id, ..), rest) = formats.split_first()?;
    rest.iter().all(|(other, ..)| other == id).then_some(*id)
}

impl PlaygroundView {
    pub(super) fn insertion_marks(&self, point: &DocPoint) -> DocResult<TextAttributes> {
        let offset = point.offset();
        if offset == 0 {
            return Ok(TextAttributes::new());
        }
        let (rich, _) = self
            .page()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?
            .read_editable_text(&point.block_id)?;
        Ok(blocksuite_playground_doc::session::insertion_marks_at(
            &rich.delta,
            offset,
        ))
    }

    pub(crate) fn format_mark(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        let Some(sel) = self.editor.selection.clone() else {
            return self.format_block_selection_mark(key, w, cx);
        };
        if sel.empty() {
            let inherited = self.insertion_marks(&sel.focus)?;
            let on = self.editor.pending_marks.get(key).map_or_else(
                || inherited.get(key) == Some(&Any::True),
                |v| *v == Some(Any::True),
            );
            self.editor
                .pending_marks
                .insert(key.into(), (!on).then_some(Any::True));
            self.editor.pending_marks_used = false;
            return Ok(());
        }
        let Some(layout) = self.flow_layout() else {
            return Ok(());
        };
        let Some((start, end, a, b, _)) = sel.ordered(&layout) else {
            return Ok(());
        };
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let mut ranges = Vec::new();
        let mut marked = true;
        for block in layout.blocks[a..=b].iter().filter(|b| b.editable()) {
            let id = &block.block_id;
            let from = if id == &start.block_id {
                start.offset()
            } else {
                0
            };
            let to = if id == &end.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            if to <= from {
                continue;
            }
            let (rich, _) = page.read_editable_text(id)?;
            let (_, tail) = split_delta(&rich.delta, from)?;
            let (part, _) = split_delta(&tail, to - from)?;
            marked &= carries_mark(&part, key);
            let prop = if matches!(block.body.kind, block_flow::FlowKind::Title) {
                "prop:title"
            } else {
                "prop:text"
            };
            ranges.push((id.as_str(), prop, from, to - from));
        }
        let snap = sel.snapshot(page)?;
        let value = if marked { Any::Null } else { Any::True };
        let attrs = TextAttributes::from([(key.to_owned(), value)]);
        let formats: Vec<FormatWrite<'_>> = ranges
            .into_iter()
            .map(|(id, prop, from, len)| (id, prop, from, len, attrs.clone()))
            .collect();
        page.stop_capturing()?;
        let commit = page.format_text_and_props(&[], &formats, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(snap)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, single_format_block(&formats), w, cx);
        Ok(())
    }

    /// A mark on a block selection, as BlockSuite `formatBlockCommand`: the whole text of each
    /// selected block and of the blocks under it (`getSelectedBlocksCommand` in `flat` mode)
    /// that is a paragraph, a list item, or code. Only blocks in the current layout count, so
    /// the hidden children of a collapsed list item and database rows keep their text. The mark is on when every such
    /// block with text carries it in full, and then the command removes it from all of them.
    fn format_block_selection_mark(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        let (Some(snapshot), Some(layout)) = (self.snapshot.clone(), self.flow_layout()) else {
            return Ok(());
        };
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        let mut stack: Vec<&BlockNode> = (self.editor.block_selection.iter().rev())
            .filter_map(|id| snapshot.block(id))
            .collect();
        while let Some(node) = stack.pop() {
            if layout.block(&node.id).is_none() || !seen.insert(node.id.as_str()) {
                continue;
            }
            if matches!(
                node.content,
                BlockContent::Paragraph { .. }
                    | BlockContent::List { .. }
                    | BlockContent::Code { .. }
            ) {
                ids.push(node.id.as_str());
            }
            stack.extend(node.children.iter().rev());
        }
        let page = self.page_mut()?;
        let mut ranges = Vec::new();
        let mut marked = true;
        for id in ids {
            let (rich, _) = page.read_editable_text(id)?;
            let len = rich.plain.encode_utf16().count() as u64;
            if len > 0 {
                marked &= carries_mark(&rich.delta, key);
                ranges.push((id, len));
            }
        }
        if ranges.is_empty() {
            return Ok(());
        }
        let value = if marked { Any::Null } else { Any::True };
        let attrs = TextAttributes::from([(key.to_owned(), value)]);
        let formats: Vec<FormatWrite<'_>> = ranges
            .into_iter()
            .map(|(id, len)| (id, "prop:text", 0, len, attrs.clone()))
            .collect();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.format_text_and_props(&[], &formats, now)?;
        page.stop_capturing()?;
        let dirty = single_format_block(&formats).map(str::to_owned);
        drop(snapshot);
        self.editor.last_typing = None;
        self.did_edit(commit, dirty.as_deref(), w, cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_mark_needs_the_mark_on_every_run() {
        let run = |text: &str, marks: &[(&str, Any)]| TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(text.into()),
            format: (!marks.is_empty()).then(|| {
                (marks.iter())
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect::<TextAttributes>()
            }),
        };
        let cases = [
            (
                "every run bold",
                vec![run("a", &[("bold", Any::True)])],
                true,
            ),
            (
                "bold among other marks",
                vec![
                    run("a", &[("bold", Any::True), ("italic", Any::True)]),
                    run("b", &[("bold", Any::True)]),
                ],
                true,
            ),
            (
                "one plain run",
                vec![run("a", &[("bold", Any::True)]), run("b", &[])],
                false,
            ),
            (
                "bold set to false",
                vec![run("a", &[("bold", Any::False)])],
                false,
            ),
            (
                "other marks only",
                vec![run("a", &[("italic", Any::True)])],
                false,
            ),
        ];
        for (name, delta, want) in cases {
            assert_eq!(carries_mark(&delta, "bold"), want, "{name}");
        }
    }
}

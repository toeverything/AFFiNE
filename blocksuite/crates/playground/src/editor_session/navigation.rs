//! Caret and selection movement by character, word, line, line edge, and document edge for
//! `PlaygroundView`.

use super::*;
use crate::rich_text::TextBiIndex;

impl PlaygroundView {
    pub(super) fn page_title_arrow(
        &mut self,
        event: &ui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DocResult> {
        let key = event.keystroke.key.as_str();
        if self.mode != crate::PlaygroundMode::Page
            || self.page_readonly
            || !matches!(key, "down" | "up")
            || event.keystroke.modifiers.number_of_modifiers() != 0
        {
            return None;
        }

        let layout = self.flow_layout()?;
        let title = layout.blocks.first().filter(|b| b.is_title_block)?;
        let title_end = DocPoint::new(
            &title.block_id,
            self.block_text(&title.block_id)?.encode_utf16().count() as u64,
        );
        let first = layout.blocks.get(1);
        let target = match self.editor.selection.as_ref() {
            Some(sel) if sel.focus.block_id == title.block_id => {
                if key == "down"
                    && title.caret_rect(sel.focus.caret)?.y == title.caret_rect(title_end.caret)?.y
                {
                    return Some(self.focus_page_body_from_title(w, cx));
                }
                return None;
            }
            Some(sel) if key == "up" && sel.empty() => {
                let first = first.filter(|b| b.block_id == sel.focus.block_id)?;
                let start = DocPoint::new(&first.block_id, 0);
                if first.caret_rect(sel.focus.caret)?.y != first.caret_rect(start.caret)?.y {
                    return None;
                }
                if sel.focus.offset() == 0 {
                    title_end
                } else {
                    start
                }
            }
            None if key == "up"
                && first.is_some_and(|b| {
                    self.editor.block_selection.as_slice() == [b.block_id.as_str()]
                }) =>
            {
                title_end
            }
            _ => return None,
        };
        self.change_selection(DocumentSelection::caret(target), w, cx);
        Some(Ok(()))
    }

    fn focus_page_body_from_title(&mut self, w: &mut Window, cx: &mut Context<Self>) -> DocResult {
        use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};

        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Ok(());
        };
        let note = root
            .children
            .iter()
            .find(|node| node.is_page_visible_note());
        if let Some(block) = note.and_then(|note| {
            note.children.iter().find(|block| {
                matches!(
                    block.content,
                    BlockContent::Paragraph { .. }
                        | BlockContent::List { .. }
                        | BlockContent::Code { .. }
                )
            })
        }) {
            self.change_selection(DocumentSelection::caret(DocPoint::new(&block.id, 0)), w, cx);
            return Ok(());
        }
        if self.active_mode_readonly()
            || note.is_some_and(|n| self.is_block_locked_in_subtree(&n.id))
        {
            return Ok(());
        }

        let before = self.selection_snapshot();
        let paragraph_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let note_id = note.map_or_else(|| self.fresh_block_id(), |note| note.id.clone());
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            if note.is_none() {
                page.add_block(
                    &note_id,
                    BlockSpec::Note { xywh: None },
                    Some(&root.id),
                    Some(0),
                    now,
                )?;
            }
            page.add_block(&paragraph_id, paragraph(), Some(&note_id), Some(0), now)?;
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(paragraph_id, 0)));
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
        Ok(())
    }

    pub(super) fn navigate(
        &mut self,
        key: &str,
        shift: bool,
        word: bool,
        line_edge: bool,
        doc_edge: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let sel = self.editor.selection.clone()?;
        let layout = self.flow_layout()?;
        let mut p = sel.focus.clone();
        let block = layout.block(&p.block_id)?;
        let is_title = matches!(block.body.kind, block_flow::FlowKind::Title);
        let text = self.block_text(&p.block_id)?;
        let index = TextBiIndex::new(text);
        let backward = matches!(key, "left" | "up" | "home");
        let step = |b: &FlowBlock, back: bool| -> Option<&FlowBlock> {
            let i = layout
                .blocks
                .iter()
                .position(|other| other.block_id == b.block_id)?;
            let same_domain = |other: &FlowBlock| {
                !shift || (matches!(other.body.kind, block_flow::FlowKind::Title) == is_title)
            };
            if back {
                layout.blocks[..i]
                    .iter()
                    .rev()
                    .find(|b| b.editable() && same_domain(b))
            } else {
                layout.blocks[i + 1..]
                    .iter()
                    .find(|b| b.editable() && same_domain(b))
            }
        };
        let mut goal = None;
        if doc_edge {
            let target =
                if is_title {
                    block
                } else if backward {
                    layout.blocks.iter().find(|b| {
                        b.editable() && !matches!(b.body.kind, block_flow::FlowKind::Title)
                    })?
                } else {
                    layout.blocks.iter().rev().find(|b| {
                        b.editable() && !matches!(b.body.kind, block_flow::FlowKind::Title)
                    })?
                };
            let target_offset = if backward {
                0
            } else {
                self.block_text(&target.block_id)?.encode_utf16().count() as u64
            };
            p = DocPoint::new(&target.block_id, target_offset);
        } else if !shift && !sel.empty() && matches!(key, "left" | "right") {
            let (start, end, ..) = sel.ordered(&layout)?;
            p = if backward { start } else { end }.clone();
        } else if matches!(key, "up" | "down") {
            let rect = block.caret_rect(p.caret)?;
            let x = self.editor.goal_x.unwrap_or(rect.x);
            goal = Some(x);
            let mut y = rect.y
                + if backward {
                    -rect.h * 0.5
                } else {
                    rect.h * 1.5
                };
            let field = block.body.text.as_ref()?;
            let top = block.y + field.y;
            if y < top || y >= top + field.layout.height() {
                if let Some(next) = step(block, backward) {
                    let nt = next.body.text.as_ref()?;
                    y = next.y
                        + nt.y
                        + if backward {
                            nt.layout.height() - nt.layout.line_height() * 0.5
                        } else {
                            nt.layout.line_height() * 0.5
                        };
                    p = DocPoint {
                        block_id: next.block_id.clone(),
                        caret: next.hit_text(x, y)?,
                    };
                } else if !backward {
                    // Last line of the last editable block: move/extend to block end.
                    p = DocPoint::new(&block.block_id, index.utf16_len());
                } else {
                    // First line of the first block in domain: move/extend to block start.
                    p = DocPoint::new(&block.block_id, 0);
                }
            } else {
                p = DocPoint {
                    block_id: block.block_id.clone(),
                    caret: block.hit_text(x, y)?,
                };
            }
        } else if line_edge || matches!(key, "home" | "end") {
            let rect = block.caret_rect(p.caret)?;
            p.caret = block.hit_text(
                if backward { -1.0 } else { layout.width + 1. },
                rect.y + rect.h * 0.5,
            )?;
        } else if (backward && p.offset() == 0) || (!backward && p.offset() == index.utf16_len()) {
            let dest = step(block, backward)?;
            p = DocPoint::new(
                &dest.block_id,
                if backward {
                    self.block_text(&dest.block_id)?.encode_utf16().count() as u64
                } else {
                    0
                },
            );
        } else {
            let offset = if word {
                if backward {
                    edit_ops::prev_word_start_utf16(text, p.offset())
                } else {
                    edit_ops::next_word_end_utf16(text, p.offset())
                }
            } else if backward {
                index.prev_grapheme_utf16(p.offset())
            } else {
                index.next_grapheme_utf16(p.offset())
            };
            p = DocPoint::new(&p.block_id, offset);
        }
        self.change_selection(
            if shift {
                DocumentSelection {
                    anchor: sel.anchor,
                    focus: p,
                }
            } else {
                DocumentSelection::caret(p)
            },
            w,
            cx,
        );
        self.editor.goal_x = goal;
        Some(())
    }
}

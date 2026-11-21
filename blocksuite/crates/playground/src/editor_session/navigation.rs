//! Caret and selection movement by character, word, line, line edge, and document edge for
//! `PlaygroundView`.

use super::*;
use crate::rich_text::TextBiIndex;

impl PlaygroundView {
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

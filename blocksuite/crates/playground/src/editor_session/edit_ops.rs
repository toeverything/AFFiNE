//! Granular deletion (word/line), quote soft-newline/exit, adjacent block selection,
//! and sibling block reordering shortcuts for `PlaygroundView`.

use blocksuite_playground_doc::{DocResult, read::BlockContent, schema::ParagraphType};
use ui::{Context, Modifiers, Window};

use super::*;
use crate::block_flow::{FlowBlock, FlowKind};
use crate::rich_text::TextBiIndex;

pub(crate) use blocksuite_editor::editor_session::{next_word_end_utf16, prev_word_start_utf16};

/// True for non-mergeable blocks that Backspace (at block start) or Delete (at block end)
/// should select into `block_selection` on first press before deleting on second press.
pub(crate) fn is_selectable_non_mergeable_block(kind: FlowKind) -> bool {
    !matches!(kind, FlowKind::Paragraph(_) | FlowKind::List(_))
}

impl PlaygroundView {
    pub(crate) fn fresh_block_id(&mut self) -> String {
        loop {
            self.editor.next_id += 1;
            let id = format!(
                "native-{:x}-{:x}",
                self.state.awareness.local_client_id(),
                self.editor.next_id
            );
            let taken = self.page().is_some_and(|page| {
                page.inner()
                    .get_map_value(page.blocks_target(), &id)
                    .ok()
                    .flatten()
                    .is_some()
            });
            if !taken {
                return id;
            }
        }
    }

    pub(crate) fn fresh_table_axis_id(&mut self, block_id: &str, prefix: &str) -> String {
        let client = self.state.awareness.local_client_id();
        let page = self
            .page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page(id));
        let seq = self
            .table_axis_ids
            .entry(block_id.to_owned())
            .or_insert_with(|| {
                let table =
                    self.snapshot
                        .as_deref()
                        .and_then(|s| match &s.block(block_id)?.content {
                            BlockContent::Table(t) => Some(t),
                            _ => None,
                        });
                let native = format!("native-{client:x}-");
                let mut best = String::new();
                if let (Some(page), Some(table)) = (page, table) {
                    let _ = page.visit_reserved_table_axis_ids(block_id, table, |id| {
                        #[cfg(test)]
                        tests::AXIS_VISITS.set(tests::AXIS_VISITS.get() + 1);
                        let Some(id) = id.strip_prefix("row-").or_else(|| id.strip_prefix("col-"))
                        else {
                            return;
                        };
                        let Some(digits) = id.strip_prefix(&native) else {
                            return;
                        };
                        if digits
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                            && (digits.len() > best.len()
                                || (digits.len() == best.len() && digits > best.as_str()))
                        {
                            best.clear();
                            best.push_str(digits);
                        }
                    });
                }
                best
            });
        // Increment the stored hexadecimal suffix. Imported IDs can fill a whole machine word.
        let head = seq.trim_end_matches('f').len();
        let zeros = seq.len() - head;
        seq.truncate(head);
        let digit = match seq.pop() {
            None => '1',
            Some('9') => 'a',
            Some(c) => char::from(c as u8 + 1),
        };
        seq.push(digit);
        seq.extend(std::iter::repeat_n('0', zeros));
        #[cfg(test)]
        tests::AXIS_PROBES.set(tests::AXIS_PROBES.get() + 1);
        format!("{prefix}-native-{client:x}-{seq}")
    }

    pub(crate) fn fresh_table_axis_ids(
        &mut self,
        block_id: &str,
        prefix: &str,
        count: usize,
    ) -> Vec<String> {
        (0..count)
            .map(|_| self.fresh_table_axis_id(block_id, prefix))
            .collect()
    }

    /// Handle `Alt/Ctrl+Backspace`, `Alt/Ctrl+Delete`, and macOS `Cmd+Backspace` (delete to
    /// visual line start) when the selection is a collapsed caret.
    pub(crate) fn delete_with_modifiers(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(false);
        };
        if !sel.empty() {
            return Ok(false);
        }
        let word = (m.alt || m.control) && !m.platform;
        let line_start = m.platform && key == "backspace";
        if !word && !line_start {
            return Ok(false);
        }
        let id = sel.focus.block_id.clone();
        let offset = sel.focus.offset();
        let Some(text) = self.block_text(&id).map(str::to_owned) else {
            return Ok(false);
        };
        let n = text.encode_utf16().count() as u64;
        let target = if line_start {
            if offset == 0 {
                return Ok(false);
            }
            let layout_start = self
                .flow_layout()
                .and_then(|layout| {
                    let block = layout.block(&id)?;
                    let rect = block.caret_rect(sel.focus.caret)?;
                    block
                        .hit_text(-1.0, rect.y + rect.h * 0.5)
                        .map(|c| c.utf16_offset)
                })
                .unwrap_or(0);
            if layout_start < offset {
                layout_start
            } else {
                TextBiIndex::new(&text).prev_grapheme_utf16(offset)
            }
        } else if key == "backspace" {
            if offset == 0 {
                return Ok(false);
            }
            prev_word_start_utf16(&text, offset)
        } else {
            if offset >= n {
                return Ok(false);
            }
            next_word_end_utf16(&text, offset)
        };
        if target == offset {
            return Ok(false);
        }
        let range = DocumentSelection {
            anchor: sel.focus.clone(),
            focus: DocPoint::new(&id, target),
        };
        let before = sel.snapshot(self.page_mut()?)?;
        let rev_before = self.doc_rev;
        self.editor.last_typing = None;
        self.replace_selection(range, "", w, cx)?;
        if self.doc_rev != rev_before {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        Ok(true)
    }

    /// Handle `Enter` inside a `ParagraphType::Quote` block:
    /// - Normally inserts a soft newline `\n` inside the quote block.
    /// - When the caret is on a trailing empty line (`offset == n && text.ends_with('\n')`)
    ///   or the entire quote block is empty, strips the trailing `\n` (if any) and inserts
    ///   a new `ParagraphType::Text` block below to exit the quote.
    pub(crate) fn handle_quote_enter(
        &mut self,
        sel: &DocumentSelection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(false);
        };
        let id = &sel.focus.block_id;
        let Some(node) = snapshot.block(id) else {
            return Ok(false);
        };
        if !matches!(
            node.content,
            BlockContent::Paragraph {
                kind: ParagraphType::Quote,
                ..
            }
        ) {
            return Ok(false);
        }
        let text = text_content(node).unwrap_or("");
        let n = text.encode_utf16().count() as u64;
        let offset = sel.focus.offset();
        let trailing_empty_line = sel.empty() && offset == n && text.ends_with('\n');
        let empty_quote = sel.empty() && text.is_empty();
        if trailing_empty_line || empty_quote {
            let Some((parent, slot)) = parent_of(&snapshot, id) else {
                return Ok(false);
            };
            let now = self.now_ms(cx) as u64;
            let new_id = self.fresh_block_id();
            let id_owned = id.clone();
            let parent_id = parent.id.clone();
            let insert_at = slot as u64 + 1;
            let page = self.page_mut()?;
            let before = sel.snapshot(page)?;
            page.stop_capturing()?;
            let commit = page.structural_edit(now, |page| {
                if trailing_empty_line {
                    page.remove_text(&id_owned, "prop:text", n - 1, 1, now)?;
                }
                page.add_block(&new_id, paragraph(), Some(&parent_id), Some(insert_at), now)?;
                Ok(())
            })?;
            if commit.is_some() {
                self.page_mut()?.set_undo_selection_snapshot(before)?;
            }
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(new_id, 0)));
            self.editor.last_typing = None;
            self.did_edit(commit, None, w, cx);
            return Ok(true);
        }
        self.replace_selection(sel.clone(), "\n", w, cx)?;
        Ok(true)
    }

    /// Select an adjacent non-mergeable block (`Table`, `Divider`, `Code`, `Image`, `Bookmark`,
    /// `Database`, `Latex`, `Attachment`, embeds, etc.) into `block_selection` on the first
    /// Backspace/Delete press so backward deletion never skips across the block and eats text from
    /// an earlier paragraph. When `remove_empty_block` is provided (empty paragraph on backward
    /// Backspace), removes the empty block first.
    pub(crate) fn try_select_adjacent_block(
        &mut self,
        adjacent: &FlowBlock,
        remove_empty_block: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_selectable_non_mergeable_block(adjacent.body.kind) {
            return false;
        }
        let return_caret = self.editor.selection.as_ref().and_then(|s| {
            (remove_empty_block != Some(s.focus.block_id.as_str()))
                .then(|| s.focus.block_id.clone())
        });
        let had_selection = self.editor.selection.is_some();
        if let Some(empty_id) = remove_empty_block {
            let now = self.now_ms(cx) as u64;
            if let Ok(page) = self.page_mut()
                && let Ok(commit) = page.remove_lifting_children(empty_id, now)
            {
                self.did_edit(commit, None, w, cx);
            }
        }
        self.editor.selection = None;
        self.editor.block_selection = vec![adjacent.block_id.clone()];
        self.editor.block_selection_anchor = Some(adjacent.block_id.clone());
        self.editor.block_selection_focus = Some(adjacent.block_id.clone());
        self.keep_keyboard_on_block_selection = had_selection;
        self.block_selection_return_caret = return_caret;
        self.editor.pending_marks.clear();
        self.announce_selection(cx);
        w.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Move the first block in the text range (or selected sibling blocks) up or down by one
    /// visible sibling unit (respecting collapsed heading section boundaries) in one undo step.
    pub(crate) fn move_block_by_shortcut(
        &mut self,
        up: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Ok(false);
        };
        let (moving_ids, preserve_sel) = if !self.editor.block_selection.is_empty() {
            (
                self.resolve_multi_drag_ids(&self.editor.block_selection[0]),
                false,
            )
        } else if let Some(sel) = self.editor.selection.as_ref() {
            let start = if sel.anchor.block_id == sel.focus.block_id {
                &sel.anchor
            } else {
                let Some(layout) = self.flow_layout() else {
                    return Ok(false);
                };
                let Some((start, ..)) = sel.ordered(&layout) else {
                    return Ok(false);
                };
                start
            };
            let id = &start.block_id;
            if snapshot.root.as_ref().is_some_and(|r| &r.id == id) {
                return Ok(false);
            }
            (self.resolve_multi_drag_ids(id), true)
        } else {
            return Ok(false);
        };
        self.move_blocks_by_ids_with_strip(&moving_ids, preserve_sel, up, None, w, cx)
    }

    pub(crate) fn move_blocks_by_ids_with_strip(
        &mut self,
        moving_ids: &[String],
        preserve_sel: bool,
        up: bool,
        strip: Option<(&str, u64, u64)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        use blocksuite_playground_doc::read::{BlockNode, slot_after_collapsed_heading};

        /// Find the start slot of the visible sibling unit ending at `slot` (if `parent.children[slot]`
        /// is hidden inside a preceding collapsed heading, return that heading's slot).
        fn unit_start_before(parent: &BlockNode, slot: usize) -> usize {
            let mut i = 0;
            while i < slot {
                let end = slot_after_collapsed_heading(parent, i);
                if end > slot {
                    return i;
                }
                i = end;
            }
            slot
        }

        if moving_ids.is_empty() {
            return Ok(false);
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(false);
        };
        let now = self.now_ms(cx) as u64;
        let Some((parent, _)) = parent_of(&snapshot, &moving_ids[0]) else {
            return Ok(false);
        };
        let parent_id = parent.id.clone();
        let indices: Vec<(usize, String)> = parent
            .children
            .iter()
            .enumerate()
            .filter(|(_, c)| moving_ids.iter().any(|id| id == &c.id))
            .map(|(pos, c)| (pos, c.id.clone()))
            .collect();
        let (Some(&(first_pos, _)), Some(&(last_pos, _))) = (indices.first(), indices.last())
        else {
            return Ok(false);
        };
        let child_count = parent.children.len();
        let saved_sel = self.editor.selection.clone();

        let (target_insert_slot, noop) = if up {
            if first_pos == 0 {
                (0, true)
            } else {
                (unit_start_before(parent, first_pos - 1), false)
            }
        } else if last_pos + 1 >= child_count {
            (child_count, true)
        } else {
            (slot_after_collapsed_heading(parent, last_pos + 1), false)
        };
        if noop && strip.is_none() {
            return Ok(true);
        }

        let page = self.page_mut()?;
        let before = if preserve_sel || strip.is_some() {
            saved_sel.as_ref().and_then(|s| s.snapshot(page).ok())
        } else {
            None
        };
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            if let Some((bid, s, len)) = strip {
                page.remove_text(bid, "prop:text", s, len, now)?;
            }
            if !noop {
                if up {
                    for (offset, (_, id)) in indices.iter().enumerate() {
                        page.reparent_block(
                            id,
                            &parent_id,
                            &parent_id,
                            (target_insert_slot + offset) as u64,
                            now,
                        )?;
                    }
                } else {
                    // Moving downward: insert each block in reverse order right before `target_insert_slot`
                    // (shifted by 1 because removing `pos < target_insert_slot` pulls the target left by 1).
                    for (offset, (_, id)) in indices.iter().rev().enumerate() {
                        let dest = target_insert_slot.saturating_sub(1 + offset);
                        page.reparent_block(id, &parent_id, &parent_id, dest as u64, now)?;
                    }
                }
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        if let Some((bid, s, _)) = strip {
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(bid, s)));
        } else if preserve_sel {
            self.editor.selection = saved_sel;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
        Ok(true)
    }

    pub(crate) fn hit_test_flow_layout(layout: &FlowLayout, x: f32, y: f32) -> Option<DocPoint> {
        // Vertical distance from `y` to a block, `0.0` inside its rows.
        let gap = |b: &FlowBlock| {
            let r = b.rect();
            (r.y - y).max(y - r.bottom()).max(0.0)
        };
        let block = layout
            .blocks
            .iter()
            .filter(|b| b.editable())
            .min_by(|a, b| gap(a).total_cmp(&gap(b)))?;
        Some(DocPoint {
            block_id: block.block_id.clone(),
            caret: block.hit_text(x, y)?,
        })
    }

    pub(crate) fn open_link_bar_from_toolbar(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return;
        }
        self.open_link_bar_shortcut(w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
    use ui::{AppContext, EntityInputHandler, KeyDownEvent, Keystroke};

    thread_local! {
        pub(super) static AXIS_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static AXIS_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn key_event(key: &str, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn reopen_table(rows: usize) -> DocState {
        use y_octo::{Any, SessionValue};

        let mut state = DocState::new("table-ids", 17).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block("p", paragraph(), Some("note"), None, 3)
            .unwrap();
        let value = |s: &str| SessionValue::Any(Any::String(s.to_owned()));
        let mut props: Vec<_> = (1..=rows)
            .map(|i| {
                let id = format!("row-native-11-{i:x}");
                (format!("prop:rows.{id}.order"), value("a0"))
            })
            .collect();
        props.push(("prop:columns.c.order".into(), value("a0")));
        props.push(("prop:cells.row-native-11-1:c.text".into(), value("kept")));
        page.add_raw_block("t", "affine:table", 1, props, Some("note"), None, 4)
            .unwrap();
        state
    }

    #[test]
    fn reopened_large_table_keeps_cell_and_bounds_block_and_axis_allocation_work() {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let rows = 8192;
        let state = reopen_table(rows);
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                AXIS_VISITS.set(0);
                AXIS_PROBES.set(0);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p", 0)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert_eq!(view.editor.next_id, 1);
                assert!(view.page_snapshot().unwrap().block("native-11-1").is_some());
                assert_eq!((AXIS_VISITS.get(), AXIS_PROBES.get()), (0, 0));

                let row_ids = view.fresh_table_axis_ids("t", "row", 2);
                let col_ids = view.fresh_table_axis_ids("t", "col", 1);
                assert_eq!(AXIS_VISITS.get(), rows + 1);
                assert_eq!(AXIS_PROBES.get(), row_ids.len() + col_ids.len());
                assert_eq!(row_ids, ["row-native-11-2001", "row-native-11-2002"]);
                assert_eq!(col_ids, ["col-native-11-2003"]);
                let commit = view
                    .page_mut()
                    .unwrap()
                    .append_table_rows_and_columns("t", &row_ids, &col_ids, 5)
                    .unwrap()
                    .unwrap();
                view.did_table_cell_commit("t", commit);
                assert_eq!(view.fresh_table_axis_id("t", "row"), "row-native-11-2004");
                assert_eq!((AXIS_VISITS.get(), AXIS_PROBES.get()), (rows + 1, 4));
                let BlockContent::Table(table) =
                    &view.page_snapshot().unwrap().block("t").unwrap().content
                else {
                    panic!("expected table");
                };
                assert_eq!((table.rows.len(), table.columns.len()), (rows + 2, 2));
                assert_eq!(
                    table.cells[&("row-native-11-1".into(), "c".into())]
                        .text
                        .plain,
                    "kept"
                );

                view.page_mut()
                    .unwrap()
                    .set_block_prop(
                        "t",
                        "prop:rows.imported.rowId",
                        y_octo::SessionValue::Any(y_octo::Any::String(
                            "col-native-11-ffffffffffffffff".into(),
                        )),
                        6,
                    )
                    .unwrap();
                view.refresh_document();
                assert_eq!(
                    view.fresh_table_axis_id("t", "col"),
                    "col-native-11-10000000000000000"
                );
            })
            .unwrap()
        });
    }

    #[test]
    fn word_boundary_helpers_handle_cjk_mixed_whitespace_and_punctuation() {
        for (text, off, expected_prev) in [
            ("hello world", 11, 6),
            ("hello   ", 8, 0),
            ("a\nb", 3, 2),
            ("a\nb", 2, 1),
            ("今天天气很好我们去公园散步", 13, 11),
            ("今天天气很好我们去公园散步", 11, 9),
            ("今天天气很好我们去公园散步", 9, 8),
            ("今天天气很好我们去公园散步", 8, 6),
            ("今天天气很好我们去公园散步", 6, 4),
            ("今天天气很好我们去公园散步", 4, 2),
            ("今天天气很好我们去公园散步", 2, 0),
        ] {
            assert_eq!(
                prev_word_start_utf16(text, off),
                expected_prev,
                "{text}@{off}"
            );
        }
        // Verify CJK, Japanese, mixed, and ASCII sentences step monotonically word-by-word
        // without collapsing an entire sentence into a single word.
        for (sentence, min_steps) in [
            ("今天天气很好我们去公园散步", 5usize),
            ("我想把这个文档分享给团队里的同事", 5),
            ("東京都に住んでいます", 4),
            ("hello 世界你好 world", 4),
            ("foo.bar baz_qux  end", 3),
        ] {
            let total = sentence.encode_utf16().count() as u64;
            let mut cur = total;
            let mut back_steps = 0usize;
            while cur > 0 {
                let next = prev_word_start_utf16(sentence, cur);
                assert!(next < cur, "backward stuck on {sentence}@{cur}");
                cur = next;
                back_steps += 1;
            }
            assert!(
                back_steps >= min_steps,
                "expected >= {min_steps} backward steps for {sentence}, got {back_steps}"
            );

            let mut cur = 0;
            let mut fwd_steps = 0usize;
            while cur < total {
                let next = next_word_end_utf16(sentence, cur);
                assert!(next > cur, "forward stuck on {sentence}@{cur}");
                cur = next;
                fwd_steps += 1;
            }
            assert!(
                fwd_steps >= min_steps,
                "expected >= {min_steps} forward steps for {sentence}, got {fwd_steps}"
            );
        }
    }

    #[test]
    fn page_edit_boundaries_navigation_deletion_paste_move_and_placeholder() {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();

        // Seed a focused deterministic test doc.
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let page = view.page_mut().unwrap();
                let snap = page.read_page_snapshot().unwrap();
                let root = snap.root.as_ref().unwrap();
                let note = root
                    .children
                    .iter()
                    .find(|c| c.is_page_visible_note())
                    .unwrap();
                let note_id = note.id.clone();
                let mut t = 1000u64;
                for c in &note.children {
                    t += 1;
                    let _ = page.delete_block_subtree(&note_id, &c.id, t);
                }
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello world foo".into(),
                    },
                    Some(&note_id),
                    None,
                    t + 1,
                )
                .unwrap();
                page.add_block("div1", BlockSpec::Divider, Some(&note_id), None, t + 2)
                    .unwrap();
                page.add_block(
                    "q1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Quote,
                        text: "quote line".into(),
                    },
                    Some(&note_id),
                    None,
                    t + 3,
                )
                .unwrap();
                page.add_block(
                    "l1",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "parent".into(),
                        checked: false,
                        order: None,
                    },
                    Some(&note_id),
                    None,
                    t + 4,
                )
                .unwrap();
                page.add_block(
                    "l2",
                    BlockSpec::List {
                        list_type: ListType::Bulleted,
                        text: "child".into(),
                        checked: false,
                        order: None,
                    },
                    Some("l1"),
                    None,
                    t + 5,
                )
                .unwrap();
                page.add_block(
                    "empty_p",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "".into(),
                    },
                    Some(&note_id),
                    None,
                    t + 6,
                )
                .unwrap();
                view.refresh_document();
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                assert!(
                    view.flow_layout()
                        .and_then(|l| l.block("p1").map(|_| ()))
                        .is_some(),
                    "p1 must be laid out"
                );
                // F1: Shift+Up and Shift+Left from start of first body block must NOT cross into Title.
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 0)), w, cx);
                let shift = Modifiers {
                    shift: true,
                    ..Default::default()
                };
                view.editor_key_down(&key_event("up", shift), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.block_id, "p1");
                view.editor_key_down(&key_event("left", shift), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.block_id, "p1");

                // F2: Ctrl+Right word movement & Ctrl+Shift+Right selection; Ctrl+End jumps to last body block end.
                let ctrl = Modifiers {
                    control: true,
                    ..Default::default()
                };
                view.editor_key_down(&key_event("right", ctrl), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.offset(), 5);
                view.editor_key_down(&key_event("end", ctrl), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.block_id, "empty_p");

                // F3: Ctrl+Backspace deletes whole word "foo".
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 15)), w, cx);
                view.editor_key_down(&key_event("backspace", ctrl), w, cx);
                assert_eq!(view.block_text("p1").unwrap(), "hello world ");

                // F9: Pasting URL over selected "world" sets link mark without replacing text.
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new("p1", 6),
                        focus: DocPoint::new("p1", 11),
                    },
                    w,
                    cx,
                );
                view.paste(
                    ui::ClipboardItem::new_string("https://affine.pro".into()),
                    w,
                    cx,
                );
                assert_eq!(view.block_text("p1").unwrap(), "hello world ");
                let (rich, _) = view.page().unwrap().read_editable_text("p1").unwrap();
                assert!(rich.delta.iter().any(|op| matches!(
                    op,
                    y_octo::TextDeltaOp::Insert { format: Some(f), .. }
                        if f.get("link") == Some(&y_octo::Any::String("https://affine.pro".into()))
                )));

                // F5: Quote Enter inserts soft newline; second Enter at trailing newline exits quote.
                view.change_selection(DocumentSelection::caret(DocPoint::new("q1", 10)), w, cx);
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert_eq!(view.block_text("q1").unwrap(), "quote line\n");
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert_eq!(view.block_text("q1").unwrap(), "quote line");
                let exited_id = view.document_selection().unwrap().focus.block_id.clone();
                assert_ne!(exited_id, "q1");

                // F6: Backspace at start of Text block after div1 selects div1 into block_selection first.
                // (q1 is a Quote so first Backspace unwraps Quote -> Text, second selects div1.)
                view.change_selection(DocumentSelection::caret(DocPoint::new("q1", 0)), w, cx);
                view.editor_key_down(&key_event("backspace", Modifiers::default()), w, cx);
                view.editor_key_down(&key_event("backspace", Modifiers::default()), w, cx);
                assert_eq!(view.block_selection(), &["div1".to_string()]);
                // Delete at end of p1 (before div1) also selects div1 first.
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 12)), w, cx);
                view.editor_key_down(&key_event("delete", Modifiers::default()), w, cx);
                assert_eq!(view.block_selection(), &["div1".to_string()]);

                // F7: Nested list item l2 at block start Backspace converts in-place to Paragraph under l1.
                view.change_selection(DocumentSelection::caret(DocPoint::new("l2", 0)), w, cx);
                view.editor_key_down(&key_event("backspace", Modifiers::default()), w, cx);
                let converted_id = view.document_selection().unwrap().focus.block_id.clone();
                let snap = view.page_snapshot().unwrap();
                let (parent, _) = parent_of(snap, &converted_id).unwrap();
                assert_eq!(
                    parent.id, "l1",
                    "nested list item must stay indented under l1"
                );
                assert!(matches!(
                    snap.block(&converted_id).unwrap().content,
                    BlockContent::Paragraph {
                        kind: ParagraphType::Text,
                        ..
                    }
                ));

                // Ctrl+Backspace on CJK sentence deletes only the final segmented word.
                view.change_selection(DocumentSelection::caret(DocPoint::new("empty_p", 0)), w, cx);
                view.replace_text_in_range(None, "今天天气很好我们去公园散步", w, cx);
                view.editor_key_down(&key_event("backspace", ctrl), w, cx);
                assert_eq!(
                    view.block_text("empty_p").unwrap(),
                    "今天天气很好我们去公园"
                );
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new("empty_p", 0),
                        focus: DocPoint::new("empty_p", 11),
                    },
                    w,
                    cx,
                );
                view.replace_text_in_range(None, "", w, cx);

                // Down on last line of last block ("empty_p" after typing text) moves to end.
                view.change_selection(DocumentSelection::caret(DocPoint::new("empty_p", 0)), w, cx);
                view.replace_text_in_range(None, "tail", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new("empty_p", 0)), w, cx);
                view.editor_key_down(&key_event("down", Modifiers::default()), w, cx);
                assert_eq!(view.document_selection().unwrap().focus.offset(), 4);

                // Move block shortcut: Mod+Shift+Up moves empty_p up one slot.
                let command = cx.platform_info().os == ui::OperatingSystem::Mac;
                let ctrl_shift = Modifiers {
                    platform: command,
                    control: !command,
                    shift: true,
                    ..Default::default()
                };
                let before_pos = parent_of(view.page_snapshot().unwrap(), "empty_p")
                    .unwrap()
                    .1;
                view.editor_key_down(&key_event("up", ctrl_shift), w, cx);
                let after_pos = parent_of(view.page_snapshot().unwrap(), "empty_p")
                    .unwrap()
                    .1;
                assert_eq!(after_pos + 1, before_pos);

                // Focused empty paragraph placeholder: create fresh empty paragraph and focus it.
                view.change_selection(DocumentSelection::caret(DocPoint::new("empty_p", 4)), w, cx);
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
            })
            .unwrap();
        });
        hw.request_frame();
        if let Ok(dir) = std::env::var("BS_RENDER_EVIDENCE_DIR") {
            let _ = std::fs::create_dir_all(&dir);
            let _ = app.update(|cx| {
                let _ = win.update(cx, |_, window, _| {
                    if let Ok(img) = window.render_to_image() {
                        let _ = img.save(format!("{dir}/after_empty_placeholder.png"));
                    }
                });
            });
        }
    }
}

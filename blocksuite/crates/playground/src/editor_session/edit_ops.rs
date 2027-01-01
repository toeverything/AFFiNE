//! Granular deletion (word/line), quote soft-newline/exit, adjacent block selection,
//! and sibling block reordering shortcuts for `PlaygroundView`.

use blocksuite_playground_doc::{DocResult, read::BlockContent, schema::ParagraphType};
use ui::{Context, Modifiers, Window};
use y_octo::SessionValue;

use super::*;
use crate::block_flow::FlowBlock;
use crate::rich_text::TextBiIndex;

pub(crate) use blocksuite_editor::editor_session::{next_word_end_utf16, prev_word_start_utf16};

/// True for non-mergeable blocks that Backspace (at block start) or Delete (at block end)
/// should select into `block_selection` on first press before deleting on second press.
pub(super) type PasteEntry<'a> = (
    &'a crate::clipboard::SliceBlock,
    String,
    Option<String>,
    bool,
    Vec<(String, SessionValue)>,
);

pub(super) fn insert_paste_blocks<'a>(
    page: &mut PageDocSession,
    dest: Option<&(String, usize)>,
    entries: impl Iterator<Item = PasteEntry<'a>>,
    now: u64,
) -> DocResult {
    let mut index = dest.map_or(0, |(_, index)| *index as u64);
    let mut entries = entries.peekable();
    let is_root_leaf =
        |(block, _, parent, _, _): &PasteEntry<'_>| parent.is_none() && block.children.is_empty();
    while let Some(entry) = entries.next() {
        let starts_batch = is_root_leaf(&entry) && entries.peek().is_some_and(is_root_leaf);
        let (block, id, parent, _, props) = entry;
        let root = dest.map(|(id, _)| id.as_str());
        let parent_id = parent
            .as_deref()
            .or(root)
            .ok_or_else(|| DocError::InvalidState("missing paste destination".into()))?;
        let (flavour, version) = paste_block_type(block);
        if starts_batch {
            let mut batch = vec![(id, flavour, version, props)];
            while let Some((block, id, _, _, props)) = entries.next_if(is_root_leaf) {
                let (flavour, version) = paste_block_type(block);
                batch.push((id, flavour, version, props));
            }
            let len = batch.len() as u64;
            page.add_raw_blocks_at(parent_id, index, batch, now)?;
            index += len;
        } else {
            let at = parent.is_none().then_some(index);
            page.add_raw_block(id, flavour, version, props, Some(parent_id), at, now)?;
            index += u64::from(at.is_some());
        }
    }
    Ok(())
}

fn paste_block_type(block: &crate::clipboard::SliceBlock) -> (&str, i32) {
    let flavour = if block.flavour == "affine:page" {
        "affine:paragraph"
    } else {
        &block.flavour
    };
    let version = block
        .version
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(1);
    (flavour, version)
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
        if self.is_editor_write_blocked() {
            return Ok(false);
        }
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

    /// Handle `Enter` inside a `ParagraphType::Quote` block (matching BlockSuite 0.27.5
    /// `paragraph-keymap.ts`):
    /// - Normally inserts a soft newline `\n` inside the quote block (including on an empty quote).
    /// - When the caret is on a trailing empty line (`offset == n && text.ends_with('\n')`),
    ///   strips the trailing `\n` and inserts a new `ParagraphType::Text` block as child `0`
    ///   when the quote has children or below the quote otherwise (`addParagraphCommand`).
    pub(crate) fn handle_quote_enter(
        &mut self,
        sel: &DocumentSelection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.is_editor_write_blocked() {
            return Ok(false);
        }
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
        if trailing_empty_line {
            let (parent_id, insert_at) = if !node.children.is_empty() {
                (id.clone(), 0u64)
            } else {
                let Some((parent, slot)) = parent_of(&snapshot, id) else {
                    return Ok(false);
                };
                (parent.id.clone(), slot as u64 + 1)
            };
            let now = self.now_ms(cx) as u64;
            let new_id = self.fresh_block_id();
            let id_owned = id.clone();
            let page = self.page_mut()?;
            let before = sel.snapshot(page)?;
            page.stop_capturing()?;
            let commit = page.structural_edit(now, |page| {
                page.remove_text(&id_owned, "prop:text", n - 1, 1, now)?;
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
        adjacent_id: &str,
        selectable: bool,
        remove_empty_block: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !selectable {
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
        self.editor.block_selection = vec![adjacent_id.to_owned()];
        self.editor.block_selection_anchor = Some(adjacent_id.to_owned());
        self.editor.block_selection_focus = Some(adjacent_id.to_owned());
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
        if self.is_editor_write_blocked() {
            return Ok(false);
        }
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

        let reorder_splice = if let [(old_slot, _)] = indices.as_slice()
            && strip.is_none()
            && !noop
        {
            let dest = if up {
                target_insert_slot
            } else {
                target_insert_slot.saturating_sub(1)
            };
            self.reorder_splice_candidate(&snapshot, &parent_id, *old_slot, dest)
        } else {
            None
        };
        drop(snapshot);
        let page = self.page_mut()?;
        let before = if preserve_sel || strip.is_some() {
            saved_sel.as_ref().and_then(|s| s.snapshot(page).ok())
        } else {
            None
        };
        page.stop_capturing()?;
        let commit = if let [(_, id)] = indices.as_slice()
            && strip.is_none()
            && !noop
        {
            let dest = if up {
                target_insert_slot
            } else {
                target_insert_slot.saturating_sub(1)
            };
            page.reparent_block(id, &parent_id, &parent_id, dest as u64, now)?
        } else {
            page.structural_edit(now, |page| {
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
            })?
        };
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
        self.arm_reorder_splice(reorder_splice);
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
        if self.is_editor_write_blocked() {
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

    #[test]
    fn shortcut_reorders_one_block_in_place_and_undoes_multi_block_and_text_strip_edits() {
        let session = crate::tests::open(900, 600, crate::PlaygroundOptions::default());
        let mut state = DocState::new("shortcut-reorder", 17).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 0)
            .unwrap();
        let mut seed =
            blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 18).unwrap();
        seed.untracked_edit(|page| {
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Page".into(),
                },
                None,
                None,
                0,
            )?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for id in ["a", "b", "c"] {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Text".into(),
                    },
                    Some("note"),
                    None,
                    0,
                )?;
            }
            Ok(())
        })
        .unwrap();
        state
            .workspace
            .page_mut(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&seed.encode_update_v1().unwrap())
            .unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    view.set_document(state, cx);
                    let selection = DocumentSelection::caret(DocPoint::new("b", 1));
                    view.select_document_range(selection.clone(), w, cx);
                    let children = |view: &PlaygroundView| {
                        view.page_snapshot()
                            .unwrap()
                            .block("note")
                            .unwrap()
                            .children
                            .iter()
                            .map(|child| child.id.clone())
                            .collect::<Vec<_>>()
                    };
                    for (up, expected) in [(true, ["b", "a", "c"]), (false, ["a", "c", "b"])] {
                        let ptr = std::sync::Arc::as_ptr(&view.shared_page_snapshot().unwrap());
                        assert!(view.move_block_by_shortcut(up, w, cx).unwrap());
                        assert_eq!(
                            std::sync::Arc::as_ptr(&view.shared_page_snapshot().unwrap()),
                            ptr
                        );
                        assert!(!view.page().unwrap().has_validation_shadow());
                        assert_eq!(children(view), expected);
                        assert_eq!(view.document_selection(), Some(&selection));
                        view.history(false, w, cx).unwrap();
                        assert_eq!(children(view), ["a", "b", "c"]);
                        assert_eq!(view.document_selection(), Some(&selection));
                        view.history(true, w, cx).unwrap();
                        assert_eq!(children(view), expected);
                        view.history(false, w, cx).unwrap();
                    }
                    assert!(
                        view.move_blocks_by_ids_with_strip(
                            &["b".into(), "c".into()],
                            false,
                            true,
                            None,
                            w,
                            cx,
                        )
                        .unwrap()
                    );
                    assert!(view.page().unwrap().has_validation_shadow());
                    assert_eq!(children(view), ["b", "c", "a"]);
                    view.history(false, w, cx).unwrap();
                    assert_eq!(children(view), ["a", "b", "c"]);

                    assert!(
                        view.move_blocks_by_ids_with_strip(
                            &["b".into()],
                            true,
                            true,
                            Some(("b", 0, 1)),
                            w,
                            cx,
                        )
                        .unwrap()
                    );
                    assert!(view.page().unwrap().has_validation_shadow());
                    assert_eq!(children(view), ["b", "a", "c"]);
                    let text = |view: &PlaygroundView| {
                        view.page()
                            .unwrap()
                            .read_editable_text("b")
                            .unwrap()
                            .0
                            .plain
                    };
                    assert_eq!(text(view), "ext");
                    view.history(false, w, cx).unwrap();
                    assert_eq!(children(view), ["a", "b", "c"]);
                    assert_eq!(text(view), "Text");
                })
                .unwrap();
        });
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

    fn reset_note_blocks(
        view: &mut PlaygroundView,
        blocks: Vec<(&str, Option<&str>, BlockSpec)>,
        base_time: u64,
    ) -> String {
        let page = view.page_mut().unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let note_id = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| c.is_page_visible_note())
            .unwrap()
            .id
            .clone();
        let mut t = base_time;
        let existing: Vec<String> = snap
            .block(&note_id)
            .unwrap()
            .children
            .iter()
            .map(|c| c.id.clone())
            .collect();
        for cid in existing {
            t += 1;
            let _ = page.delete_block_subtree(&note_id, &cid, t);
        }
        for (id, parent, spec) in blocks {
            t += 1;
            page.add_block(id, spec, Some(parent.unwrap_or(&note_id)), None, t)
                .unwrap();
        }
        view.refresh_document();
        note_id
    }

    #[test]
    fn enter_and_soft_return_list_quote_menu_and_block_selection_parity() {
        #[derive(Clone, Copy)]
        enum EnterVia {
            KeyDown,
            Soft(&'static str),
        }

        let send_enter = |via: EnterVia,
                          view: &mut PlaygroundView,
                          w: &mut Window,
                          cx: &mut Context<PlaygroundView>| {
            match via {
                EnterVia::KeyDown => {
                    view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                }
                EnterVia::Soft(newline) => {
                    view.replace_text_in_range(None, newline, w, cx);
                }
            }
        };

        for via in [
            EnterVia::KeyDown,
            EnterVia::Soft("\n"),
            EnterVia::Soft("\r"),
            EnterVia::Soft("\r\n"),
        ] {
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

            // 1. Top-level empty Bulleted / Numbered / Todo / Toggle items exit to Paragraph(Text),
            //    support 1-step Undo (restoring tail order), renumber following Numbered siblings,
            //    and accept Markdown shortcuts.
            for (idx, kind) in [
                ListType::Bulleted,
                ListType::Numbered,
                ListType::Todo,
                ListType::Toggle,
            ]
            .into_iter()
            .enumerate()
            {
                let empty_id = format!("empty-list-{idx}");
                let tail_num = format!("tail-num-{idx}");
                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        reset_note_blocks(
                            view,
                            vec![
                                (
                                    &empty_id,
                                    None,
                                    BlockSpec::List {
                                        list_type: kind,
                                        text: String::new(),
                                        checked: false,
                                        order: (kind == ListType::Numbered).then_some(2),
                                    },
                                ),
                                (
                                    &tail_num,
                                    None,
                                    BlockSpec::List {
                                        list_type: ListType::Numbered,
                                        text: "after".into(),
                                        checked: false,
                                        order: Some(3),
                                    },
                                ),
                            ],
                            2000 + (idx as u64) * 20,
                        );
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new(&empty_id, 0)),
                            w,
                            cx,
                        );
                    })
                    .unwrap();
                });
                hw.request_frame();

                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        send_enter(via, view, w, cx);
                        let focus_id = view.document_selection().unwrap().focus.block_id.clone();
                        let snap = view.page_snapshot().unwrap();
                        assert!(matches!(
                            snap.block(&focus_id).unwrap().content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                ..
                            }
                        ));
                        assert!(matches!(
                            snap.block(&tail_num).unwrap().content,
                            BlockContent::List {
                                kind: ListType::Numbered,
                                order: Some(1),
                                ..
                            }
                        ));

                        // Single-step Undo restores the empty list item, caret, and tail order.
                        view.history(false, w, cx).unwrap();
                        assert_eq!(view.document_selection().unwrap().focus.block_id, empty_id);
                        let snap = view.page_snapshot().unwrap();
                        assert!(matches!(
                            snap.block(&empty_id).unwrap().content,
                            BlockContent::List { kind: k, .. } if k == kind
                        ));
                        assert!(matches!(
                            snap.block(&tail_num).unwrap().content,
                            BlockContent::List {
                                kind: ListType::Numbered,
                                order: Some(3),
                                ..
                            }
                        ));

                        // Re-exit and immediately trigger Markdown `# ` and `--- `.
                        send_enter(via, view, w, cx);
                        view.replace_text_in_range(None, "# ", w, cx);
                        let h1_id = view.document_selection().unwrap().focus.block_id.clone();
                        assert!(matches!(
                            view.page_snapshot().unwrap().block(&h1_id).unwrap().content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::H1,
                                ..
                            }
                        ));
                        view.replace_text_in_range(None, "Title", w, cx);
                        send_enter(via, view, w, cx);
                        view.replace_text_in_range(None, "--- ", w, cx);
                        assert!(
                            view.page_snapshot()
                                .unwrap()
                                .root
                                .as_ref()
                                .unwrap()
                                .walk()
                                .any(|n| matches!(n.content, BlockContent::Divider))
                        );
                    })
                    .unwrap();
                });
            }

            // 2. Nested empty list item dedents first (taking following siblings) then exits to
            //    Paragraph on second Enter, preserving children.
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    reset_note_blocks(
                        view,
                        vec![
                            (
                                "outer",
                                None,
                                BlockSpec::List {
                                    list_type: ListType::Bulleted,
                                    text: "outer".into(),
                                    checked: false,
                                    order: None,
                                },
                            ),
                            (
                                "inner-empty",
                                Some("outer"),
                                BlockSpec::List {
                                    list_type: ListType::Bulleted,
                                    text: String::new(),
                                    checked: false,
                                    order: None,
                                },
                            ),
                            (
                                "inner-tail",
                                Some("outer"),
                                BlockSpec::List {
                                    list_type: ListType::Bulleted,
                                    text: "tail".into(),
                                    checked: false,
                                    order: None,
                                },
                            ),
                        ],
                        3000,
                    );
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("inner-empty", 0)),
                        w,
                        cx,
                    );
                })
                .unwrap();
            });
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    send_enter(via, view, w, cx);
                    let snap = view.page_snapshot().unwrap();
                    assert_eq!(snap.block("inner-empty").unwrap().flavour, "affine:list");
                    assert_eq!(
                        snap.block("inner-empty")
                            .unwrap()
                            .children
                            .iter()
                            .map(|c| c.id.as_str())
                            .collect::<Vec<_>>(),
                        vec!["inner-tail"]
                    );

                    send_enter(via, view, w, cx);
                    let focus_id = view.document_selection().unwrap().focus.block_id.clone();
                    let snap = view.page_snapshot().unwrap();
                    let para = snap.block(&focus_id).unwrap();
                    assert!(matches!(
                        para.content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        }
                    ));
                    assert_eq!(
                        para.children
                            .iter()
                            .map(|c| c.id.as_str())
                            .collect::<Vec<_>>(),
                        vec!["inner-tail"]
                    );
                })
                .unwrap();
            });

            // 3. Quote Enter (1:1 JS 0.27.5): non-empty double Enter, empty Quote double Enter,
            //    Quote with children, Undo removing added paragraph, Code soft newline, title split.
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    reset_note_blocks(
                        view,
                        vec![
                            (
                                "q-body",
                                None,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Quote,
                                    text: "hello".into(),
                                },
                            ),
                            (
                                "q-empty",
                                None,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Quote,
                                    text: String::new(),
                                },
                            ),
                            (
                                "q-parent",
                                None,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Quote,
                                    text: "parent\n".into(),
                                },
                            ),
                            (
                                "q-child",
                                Some("q-parent"),
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "child".into(),
                                },
                            ),
                            (
                                "code-blk",
                                None,
                                BlockSpec::Code {
                                    text: "let x = 1;".into(),
                                    language: Some("rust".into()),
                                    caption: String::new(),
                                },
                            ),
                        ],
                        4000,
                    );
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("q-body", 5)),
                        w,
                        cx,
                    );
                })
                .unwrap();
            });
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    send_enter(via, view, w, cx);
                    assert_eq!(view.block_text("q-body").unwrap(), "hello\n");
                    send_enter(via, view, w, cx);
                    assert_eq!(view.block_text("q-body").unwrap(), "hello");
                    let after_q = view.document_selection().unwrap().focus.block_id.clone();
                    assert_ne!(after_q, "q-body");
                    assert!(matches!(
                        view.page_snapshot()
                            .unwrap()
                            .block(&after_q)
                            .unwrap()
                            .content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        }
                    ));
                    view.history(false, w, cx).unwrap();
                    assert_eq!(view.block_text("q-body").unwrap(), "hello\n");
                    assert!(view.page_snapshot().unwrap().block(&after_q).is_none());

                    // Empty quote (1:1 JS 0.27.5): 1st Enter -> "\n", 2nd Enter -> strip "\n" + Text below.
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("q-empty", 0)),
                        w,
                        cx,
                    );
                    send_enter(via, view, w, cx);
                    assert_eq!(view.document_selection().unwrap().focus.block_id, "q-empty");
                    assert_eq!(view.block_text("q-empty").unwrap(), "\n");
                    send_enter(via, view, w, cx);
                    assert_eq!(view.block_text("q-empty").unwrap(), "");
                    let after_empty = view.document_selection().unwrap().focus.block_id.clone();
                    assert_ne!(after_empty, "q-empty");
                    assert!(matches!(
                        view.page_snapshot()
                            .unwrap()
                            .block(&after_empty)
                            .unwrap()
                            .content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        }
                    ));
                    view.history(false, w, cx).unwrap();
                    assert_eq!(view.block_text("q-empty").unwrap(), "\n");
                    assert!(view.page_snapshot().unwrap().block(&after_empty).is_none());

                    // Quote with children: trailing empty line Enter inserts new paragraph at child 0.
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("q-parent", 7)),
                        w,
                        cx,
                    );
                    send_enter(via, view, w, cx);
                    assert_eq!(view.block_text("q-parent").unwrap(), "parent");
                    let child0 = view.document_selection().unwrap().focus.block_id.clone();
                    let snap = view.page_snapshot().unwrap();
                    let children: Vec<&str> = snap
                        .block("q-parent")
                        .unwrap()
                        .children
                        .iter()
                        .map(|c| c.id.as_str())
                        .collect();
                    assert_eq!(children, vec![child0.as_str(), "q-child"]);

                    // Code block: Enter inserts soft newline inside code.
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("code-blk", 10)),
                        w,
                        cx,
                    );
                    send_enter(via, view, w, cx);
                    assert_eq!(
                        view.document_selection().unwrap().focus.block_id,
                        "code-blk"
                    );
                    assert_eq!(view.block_text("code-blk").unwrap(), "let x = 1;\n");

                    // Page title: Enter splits title into a new first paragraph.
                    let root_id = view
                        .page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .id
                        .clone();
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new(&root_id, 6)),
                        w,
                        cx,
                    );
                    send_enter(via, view, w, cx);
                    let split_id = view.document_selection().unwrap().focus.block_id.clone();
                    assert_ne!(split_id, root_id);
                    assert!(matches!(
                        view.page_snapshot()
                            .unwrap()
                            .block(&split_id)
                            .unwrap()
                            .content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        }
                    ));
                })
                .unwrap();
            });

            // 4. Slash `/` and `@` menus with candidates confirm highlighted item with no extra split.
            if matches!(via, EnterVia::KeyDown | EnterVia::Soft("\n")) {
                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        reset_note_blocks(
                            view,
                            vec![(
                                "menu-p",
                                None,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: String::new(),
                                },
                            )],
                            4500,
                        );
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("menu-p", 0)),
                            w,
                            cx,
                        );
                    })
                    .unwrap();
                });
                hw.request_frame();

                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        let before_count = view.flow_layout().unwrap().blocks.len();
                        view.replace_text_in_range(None, "/heading 1", w, cx);
                        assert!(view.overlays().slash_menu().is_some());
                        send_enter(via, view, w, cx);
                        assert!(view.overlays().slash_menu().is_none());
                        assert_eq!(view.flow_layout().unwrap().blocks.len(), before_count);
                        let focus_id = view.document_selection().unwrap().focus.block_id.clone();
                        assert!(matches!(
                            view.page_snapshot()
                                .unwrap()
                                .block(&focus_id)
                                .unwrap()
                                .content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::H1,
                                ..
                            }
                        ));

                        view.replace_text_in_range(None, "@", w, cx);
                        assert!(view.overlays().linked_doc_menu().is_some());
                        send_enter(via, view, w, cx);
                        assert!(view.overlays().linked_doc_menu().is_none());
                        assert_eq!(view.flow_layout().unwrap().blocks.len(), before_count);
                    })
                    .unwrap();
                });
            }

            // 5. Edgeless Active Note path: empty Todo & Quote exit identically.
            if matches!(via, EnterVia::KeyDown | EnterVia::Soft("\n")) {
                let note_id = app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        let note_id = reset_note_blocks(
                            view,
                            vec![
                                (
                                    "note-todo",
                                    None,
                                    BlockSpec::List {
                                        list_type: ListType::Todo,
                                        text: String::new(),
                                        checked: false,
                                        order: None,
                                    },
                                ),
                                (
                                    "note-quote",
                                    None,
                                    BlockSpec::Paragraph {
                                        paragraph_type: ParagraphType::Quote,
                                        text: "q\n".into(),
                                    },
                                ),
                            ],
                            5000,
                        );
                        view.set_mode(crate::PlaygroundMode::Edgeless, w, cx);
                        note_id
                    })
                    .unwrap()
                });
                hw.request_frame();

                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        assert!(view.edgeless_begin_inline_edit(&note_id, w, cx));
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("note-todo", 0)),
                            w,
                            cx,
                        );
                    })
                    .unwrap();
                });
                hw.request_frame();

                app.update(|cx| {
                    win.update(cx, |view, w, cx| {
                        send_enter(via, view, w, cx);
                        let focus_id = view.document_selection().unwrap().focus.block_id.clone();
                        assert!(matches!(
                            view.page_snapshot()
                                .unwrap()
                                .block(&focus_id)
                                .unwrap()
                                .content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                ..
                            }
                        ));
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("note-quote", 2)),
                            w,
                            cx,
                        );
                        send_enter(via, view, w, cx);
                        assert_eq!(view.block_text("note-quote").unwrap(), "q");
                        let after_note_q =
                            view.document_selection().unwrap().focus.block_id.clone();
                        assert_ne!(after_note_q, "note-quote");
                        assert!(matches!(
                            view.page_snapshot()
                                .unwrap()
                                .block(&after_note_q)
                                .unwrap()
                                .content,
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                ..
                            }
                        ));
                    })
                    .unwrap();
                });
            }

            // 6. Block selection with saved return_caret (F6): soft return must not consume
            //    `block_selection_return_caret` to split `f6-p1`; it must insert a paragraph
            //    after `f6-div1`, clear block selection, and focus offset 0 of the new block.
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    view.set_mode(crate::PlaygroundMode::Page, w, cx);
                    reset_note_blocks(
                        view,
                        vec![
                            (
                                "f6-p1",
                                None,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "keep me".into(),
                                },
                            ),
                            ("f6-div1", None, BlockSpec::Divider),
                        ],
                        5500,
                    );
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("f6-p1", 7)),
                        w,
                        cx,
                    );
                })
                .unwrap();
            });
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    view.editor_key_down(&key_event("delete", Modifiers::default()), w, cx);
                    assert_eq!(view.block_selection(), &["f6-div1".to_string()]);
                    assert_eq!(view.block_selection_return_caret.as_deref(), Some("f6-p1"));

                    send_enter(via, view, w, cx);
                    assert!(view.block_selection().is_empty());
                    assert_eq!(view.block_text("f6-p1").unwrap(), "keep me");
                    let sel = view.document_selection().unwrap().clone();
                    assert_eq!(sel.focus.offset(), 0);
                    let inserted_id = sel.focus.block_id;
                    assert_ne!(inserted_id, "f6-p1");
                    let snap = view.page_snapshot().unwrap();
                    assert!(matches!(
                        snap.block(&inserted_id).unwrap().content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            ..
                        }
                    ));
                    assert_eq!(view.block_text(&inserted_id).unwrap(), "");
                    let (note, div_slot) = parent_of(snap, "f6-div1").unwrap();
                    assert_eq!(
                        note.children.get(div_slot + 1).map(|c| c.id.as_str()),
                        Some(inserted_id.as_str())
                    );
                })
                .unwrap();
            });
        }

        // 6. Explicit range replacement (`r: Some(...)`) and active IME preedit commit with "\n"
        //    keep literal text replacement semantics instead of routing to `editor_key_down`.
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

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                reset_note_blocks(
                    view,
                    vec![(
                        "range-p",
                        None,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "abcdef".into(),
                        },
                    )],
                    6000,
                );
                let root_id = view
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .id
                    .clone();
                let title_len = view.block_text(&root_id).unwrap().encode_utf16().count();
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 0)), w, cx);
                view.replace_text_in_range(Some(0..title_len), "ABCD", w, cx);
            })
            .unwrap();
        });
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                let root_id = view
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .id
                    .clone();
                let count_before = view.flow_layout().unwrap().blocks.len();

                // Explicit range on paragraph: `abcdef` with `Some(2..2)` -> `ab\ncdef`, no split.
                view.change_selection(DocumentSelection::caret(DocPoint::new("range-p", 2)), w, cx);
                view.replace_text_in_range(Some(2..2), "\n", w, cx);
                assert_eq!(view.block_text("range-p").unwrap(), "ab\ncdef");
                assert_eq!(view.flow_layout().unwrap().blocks.len(), count_before);

                // Explicit range on title: `ABCD` with `Some(1..3)` normalizes `\n` to space (`A D`), no title split.
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 1)), w, cx);
                view.replace_text_in_range(Some(1..3), "\n", w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), "A D");
                assert_eq!(view.flow_layout().unwrap().blocks.len(), count_before);

                // Active preedit committing "\n" keeps text replacement instead of splitting.
                view.change_selection(DocumentSelection::caret(DocPoint::new("range-p", 0)), w, cx);
                view.replace_and_mark_text_in_range(None, "x", Some(1..1), w, cx);
                assert!(view.editor.preedit.is_some());
                view.replace_text_in_range(None, "\n", w, cx);
                assert_eq!(view.block_text("range-p").unwrap(), "\nab\ncdef");
                assert_eq!(view.flow_layout().unwrap().blocks.len(), count_before);
            })
            .unwrap();
        });
    }

    #[test]
    fn page_title_never_stores_line_breaks_across_input_ime_and_paste() {
        use ui::EntityInputHandler as _;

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

        let reset_title_and_body = |view: &mut PlaygroundView,
                                    title: &str,
                                    body: &str,
                                    w: &mut ui::Window,
                                    cx: &mut ui::Context<PlaygroundView>|
         -> String {
            reset_note_blocks(
                view,
                vec![(
                    "body-p",
                    None,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: body.into(),
                    },
                )],
                7000,
            );
            let root_id = view
                .page_snapshot()
                .unwrap()
                .root
                .as_ref()
                .unwrap()
                .id
                .clone();
            let old_len = view.block_text(&root_id).unwrap().encode_utf16().count();
            view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 0)), w, cx);
            view.replace_text_in_range(Some(0..old_len), title, w, cx);
            root_id
        };

        // 1. Table-driven explicit range, multiline IME commit, and preedit commit on page title.
        #[derive(Clone, Copy)]
        enum TitleInputCase {
            ExplicitRange(usize, usize, &'static str),
            MultilineCommit(&'static str),
            PreeditCommit(&'static str, &'static str),
            PreeditUnmark(&'static str),
        }

        let cases: &[(&str, TitleInputCase, &str)] = &[
            (
                "explicit-lf",
                TitleInputCase::ExplicitRange(1, 3, "\n"),
                "A D",
            ),
            (
                "explicit-cr",
                TitleInputCase::ExplicitRange(1, 3, "\r"),
                "A D",
            ),
            (
                "explicit-crlf",
                TitleInputCase::ExplicitRange(1, 3, "\r\n"),
                "A D",
            ),
            (
                "explicit-multiline",
                TitleInputCase::ExplicitRange(1, 3, "x\r\ny\nz\rw"),
                "Ax y z wD",
            ),
            (
                "ime-multiline-commit",
                TitleInputCase::MultilineCommit("foo\r\nbar\nbaz\rqux"),
                "ABfoo bar baz quxCD",
            ),
            (
                "preedit-commit-lf",
                TitleInputCase::PreeditCommit("tmp", "\n"),
                "AB CD",
            ),
            (
                "preedit-commit-multiline",
                TitleInputCase::PreeditCommit("tmp", "hi\r\nthere"),
                "ABhi thereCD",
            ),
            (
                "preedit-unmark-multiline",
                TitleInputCase::PreeditUnmark("one\r\ntwo\nthree\rfour"),
                "ABone two three fourCD",
            ),
        ];

        for (label, case, expected) in cases {
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    let root_id = reset_title_and_body(view, "ABCD", "body", w, cx);
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new(&root_id, 2)),
                        w,
                        cx,
                    );
                    let count_before = view.flow_layout().unwrap().blocks.len();
                    match *case {
                        TitleInputCase::ExplicitRange(s, e, text) => {
                            view.replace_text_in_range(Some(s..e), text, w, cx);
                        }
                        TitleInputCase::MultilineCommit(text) => {
                            view.replace_text_in_range(None, text, w, cx);
                        }
                        TitleInputCase::PreeditCommit(pre, commit) => {
                            view.replace_and_mark_text_in_range(None, pre, None, w, cx);
                            assert!(view.editor.preedit.is_some(), "{label}: preedit must open");
                            view.replace_text_in_range(None, commit, w, cx);
                        }
                        TitleInputCase::PreeditUnmark(pre) => {
                            view.replace_and_mark_text_in_range(None, pre, None, w, cx);
                            let live = view.editor.preedit.as_ref().expect("preedit").text.as_str();
                            assert!(
                                !live.contains(['\n', '\r']),
                                "{label}: live title preedit must not contain line breaks: {live:?}"
                            );
                            view.unmark_text(w, cx);
                        }
                    }
                    let got = view.block_text(&root_id).unwrap().to_owned();
                    assert_eq!(got, *expected, "{label}: unexpected title text");
                    assert!(
                        !got.contains(['\n', '\r']),
                        "{label}: title must never contain line breaks: {got:?}"
                    );
                    assert_eq!(
                        view.flow_layout().unwrap().blocks.len(),
                        count_before,
                        "{label}: must not split into a body paragraph"
                    );
                })
                .unwrap();
            });
            hw.request_frame();
        }

        // 2. Plain Return (`None` range, no preedit) keeps title-split into first body paragraph.
        for ret in ["\n", "\r", "\r\n"] {
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    let root_id = reset_title_and_body(view, "HelloWorld", "existing", w, cx);
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new(&root_id, 5)),
                        w,
                        cx,
                    );
                    view.replace_text_in_range(None, ret, w, cx);
                    assert_eq!(view.block_text(&root_id).unwrap(), "Hello");
                    let snap = view.page_snapshot().unwrap();
                    let note = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|n| n.is_page_visible_note())
                        .unwrap();
                    assert_eq!(
                        view.block_text(&note.children[0].id).unwrap(),
                        "World",
                        "plain Return {ret:?} must split title suffix into new first paragraph"
                    );
                })
                .unwrap();
            });
            hw.request_frame();
        }

        // 3. Multiline plain-text paste and single-block rich/code paste into title never write `\n`/`\r`.
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                // 3a. Plain multiline paste splits across title + first body paragraph.
                let root_id = reset_title_and_body(view, "PrePost", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 3)), w, cx);
                view.paste(
                    ui::ClipboardItem::new_string("Line1\r\nLine2".into()),
                    w,
                    cx,
                );
                let title_after = view.block_text(&root_id).unwrap().to_owned();
                assert_eq!(title_after, "PreLine1");
                assert!(!title_after.contains(['\n', '\r']));
                let snap = view.page_snapshot().unwrap();
                let note = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| n.is_page_visible_note())
                    .unwrap();
                assert_eq!(view.block_text(&note.children[0].id).unwrap(), "Line2Post");

                // 3b. Single-block rich slice with embedded CRLF/LF (e.g., copied Code/Quote block)
                //     normalizes line breaks to spaces in title and places caret at exact sanitized end.
                let root_id = reset_title_and_body(view, "AB", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 1)), w, cx);
                let code_slice = crate::clipboard::Slice::new(
                    "room",
                    "page",
                    vec![crate::clipboard::SliceBlock::plain_block("x\r\ny\nz\rw", 0)],
                );
                view.paste_slice(code_slice, true, w, cx).unwrap();
                let title_after = view.block_text(&root_id).unwrap().to_owned();
                assert_eq!(title_after, "Ax y z wB");
                assert!(!title_after.contains(['\n', '\r']));
                assert_eq!(
                    view.editor.selection.as_ref().map(|s| s.focus.offset()),
                    Some("Ax y z w".encode_utf16().count() as u64)
                );

                // 3c. Cross-op CRLF rich paste (bold `"x\r"` + italic `"\ny"`) collapses into one
                //     space, preserves both marks, and places caret at exact sanitized UTF-16 end.
                let root_id = reset_title_and_body(view, "AB", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 1)), w, cx);
                let cross_op_slice = crate::clipboard::Slice::new(
                    "room",
                    "page",
                    vec![crate::clipboard::SliceBlock {
                        kind: "block".into(),
                        id: "rich-crlf".into(),
                        flavour: "affine:paragraph".into(),
                        version: Some(1),
                        props: std::collections::BTreeMap::from([
                            ("type".into(), serde_json::json!("text")),
                            (
                                "text".into(),
                                serde_json::json!({
                                    "$blocksuite:internal:text$": true,
                                    "delta": [
                                        { "insert": "x\r", "attributes": { "bold": true } },
                                        { "insert": "\ny", "attributes": { "italic": true } }
                                    ]
                                }),
                            ),
                        ]),
                        children: Vec::new(),
                    }],
                );
                view.paste_slice(cross_op_slice, true, w, cx).unwrap();
                assert_eq!(view.block_text(&root_id).unwrap(), "Ax yB");
                assert_eq!(
                    view.editor.selection.as_ref().map(|s| s.focus.offset()),
                    Some("Ax y".encode_utf16().count() as u64)
                );
                let title_delta = view.page().unwrap().editable_text_delta(&root_id).unwrap();
                let has_bold_x = title_delta.iter().any(|op| {
                    matches!(
                        op,
                        y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(s),
                            format: Some(f),
                        } if s == "x " && f.get("bold") == Some(&y_octo::Any::True)
                    )
                });
                let has_italic_y = title_delta.iter().any(|op| {
                    matches!(
                        op,
                        y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(s),
                            format: Some(f),
                        } if s == "y" && f.get("italic") == Some(&y_octo::Any::True)
                    )
                });
                assert!(
                    has_bold_x && has_italic_y,
                    "cross-op CRLF title paste must preserve bold/italic formats: {title_delta:?}"
                );

                // 3d. Real `affine:code` block paste into title normalizes CRLF/LF to spaces.
                let root_id = reset_title_and_body(view, "AB", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 1)), w, cx);
                let real_code_slice = crate::clipboard::Slice::new(
                    "room",
                    "page",
                    vec![crate::clipboard::SliceBlock {
                        kind: "block".into(),
                        id: "code-1".into(),
                        flavour: "affine:code".into(),
                        version: Some(1),
                        props: std::collections::BTreeMap::from([
                            ("language".into(), serde_json::json!("rust")),
                            (
                                "text".into(),
                                serde_json::json!({
                                    "$blocksuite:internal:text$": true,
                                    "delta": [{ "insert": "a\r\nb\nc" }]
                                }),
                            ),
                        ]),
                        children: Vec::new(),
                    }],
                );
                view.paste_slice(real_code_slice, true, w, cx).unwrap();
                assert_eq!(view.block_text(&root_id).unwrap(), "Aa b cB");
                assert_eq!(
                    view.editor.selection.as_ref().map(|s| s.focus.offset()),
                    Some("Aa b c".encode_utf16().count() as u64)
                );

                // 3e. Explicit `Some(selected)` preedit remap across CRLF and emoji surrogate pair.
                let root_id = reset_title_and_body(view, "AB", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new(&root_id, 1)), w, cx);
                view.replace_and_mark_text_in_range(None, "a\r\nb\r\nc", Some(3..4), w, cx);
                assert_eq!(
                    view.editor
                        .preedit
                        .as_ref()
                        .map(|p| (p.text.as_str(), p.selected.clone())),
                    Some(("a b c", 2..3))
                );
                assert_eq!(
                    view.selected_text_range(false, w, cx).map(|s| s.range),
                    Some(3..4)
                );
                view.replace_and_mark_text_in_range(None, "a\r\n😀", Some(3..3), w, cx);
                assert_eq!(
                    view.editor
                        .preedit
                        .as_ref()
                        .map(|p| (p.text.as_str(), p.selected.clone())),
                    Some(("a 😀", 2..2))
                );
                assert_eq!(
                    view.selected_text_range(false, w, cx).map(|s| s.range),
                    Some(3..3)
                );
                view.unmark_text(w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), "Aa 😀B");

                // 3f. Merging a first body paragraph with soft newline (`"x\ny"`) into title via
                //     Backspace at body start or Delete at title end normalizes `\n` to space and
                //     undoes cleanly.
                for (label, backspace_from_body) in
                    [("backspace-body-start", true), ("delete-title-end", false)]
                {
                    let root_id = reset_title_and_body(view, "Title", "x\ny", w, cx);
                    if backspace_from_body {
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new("body-p", 0)),
                            w,
                            cx,
                        );
                        view.edit_key("backspace", false, w, cx).unwrap();
                    } else {
                        view.change_selection(
                            DocumentSelection::caret(DocPoint::new(&root_id, 5)),
                            w,
                            cx,
                        );
                        view.edit_key("delete", false, w, cx).unwrap();
                    }
                    assert_eq!(
                        view.block_text(&root_id).unwrap(),
                        "Titlex y",
                        "{label}: merged title must normalize newline"
                    );
                    view.history(false, w, cx).unwrap();
                    assert_eq!(view.block_text(&root_id).unwrap(), "Title");
                    assert_eq!(view.block_text("body-p").unwrap(), "x\ny");
                }

                // 3g. Cross-block `title <-> body("p\nq")` forward/backward replace, forward
                //     `Shift+Enter` split, single-block paste, and multi-block paste preserving
                //     body tail `\n`.
                for (label, forward) in [("forward", true), ("backward", false)] {
                    let root_id = reset_title_and_body(view, "Hello", "ab\ncd", w, cx);
                    let sel = if forward {
                        DocumentSelection {
                            anchor: DocPoint::new(&root_id, 2),
                            focus: DocPoint::new("body-p", 1),
                        }
                    } else {
                        DocumentSelection {
                            anchor: DocPoint::new("body-p", 1),
                            focus: DocPoint::new(&root_id, 2),
                        }
                    };
                    view.change_selection(sel.clone(), w, cx);
                    view.replace_selection(sel, "X\nY", w, cx).unwrap();
                    assert_eq!(
                        view.block_text(&root_id).unwrap(),
                        "HeX Yb cd",
                        "{label}: cross-block replace into title must normalize text and tail"
                    );
                }

                // Forward `title -> body` Shift+Enter splits instead of inserting `\n` into title.
                let root_id = reset_title_and_body(view, "Hello", "ab\ncd", w, cx);
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new(&root_id, 2),
                        focus: DocPoint::new("body-p", 1),
                    },
                    w,
                    cx,
                );
                view.handle_enter_key(ui::Modifiers::shift(), w, cx)
                    .unwrap();
                assert_eq!(view.block_text(&root_id).unwrap(), "He");
                assert!(!view.block_text(&root_id).unwrap().contains(['\n', '\r']));

                // Cross-block single-block paste normalizes body tail into title; multi-block
                // paste moves raw body tail into the new trailing paragraph preserving `\n`.
                let root_id = reset_title_and_body(view, "Hello", "ab\ncd", w, cx);
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new(&root_id, 2),
                        focus: DocPoint::new("body-p", 1),
                    },
                    w,
                    cx,
                );
                view.paste(ui::ClipboardItem::new_string("Z".into()), w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), "HeZb cd");

                let root_id = reset_title_and_body(view, "Hello", "ab\ncd", w, cx);
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new(&root_id, 2),
                        focus: DocPoint::new("body-p", 1),
                    },
                    w,
                    cx,
                );
                view.paste(ui::ClipboardItem::new_string("Top\nBot".into()), w, cx);
                assert_eq!(view.block_text(&root_id).unwrap(), "HeTop");
                let snap = view.page_snapshot().unwrap();
                let note = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| n.is_page_visible_note())
                    .unwrap();
                assert_eq!(
                    view.block_text(&note.children[0].id).unwrap(),
                    "Botb\ncd",
                    "multi-block cross-block paste must keep soft newline in moved body tail"
                );

                // Cross-block multi-block paste with real `TextInsert::Embed` + trailing emoji
                // in the end block must not leave tail residue in title or split/duplicate the embed.
                let root_id = reset_title_and_body(view, "Hello", "", w, cx);
                let embed_op = y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Embed(vec![y_octo::Any::String("embed-1".into())]),
                    format: None,
                };
                let embed_delta = vec![
                    y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text("p".into()),
                        format: None,
                    },
                    embed_op.clone(),
                    y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text("z😀".into()),
                        format: None,
                    },
                ];
                let commit = view
                    .page_mut()
                    .unwrap()
                    .apply_text_delta("body-p", "prop:text", &embed_delta, 8000)
                    .unwrap();
                view.did_edit(commit, None, w, cx);
                view.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new(&root_id, 2),
                        focus: DocPoint::new("body-p", 1),
                    },
                    w,
                    cx,
                );
                view.paste(ui::ClipboardItem::new_string("Top\nBot".into()), w, cx);
                assert_eq!(
                    view.block_text(&root_id).unwrap(),
                    "HeTop",
                    "title must have no residual tail when end block contains a real Embed"
                );
                let snap = view.page_snapshot().unwrap();
                let note = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| n.is_page_visible_note())
                    .unwrap();
                let new_body_id = note.children[0].id.clone();
                let new_body_delta = view
                    .page()
                    .unwrap()
                    .editable_text_delta(&new_body_id)
                    .unwrap();
                let embed_count = new_body_delta.iter().filter(|op| *op == &embed_op).count();
                assert_eq!(
                    embed_count, 1,
                    "moved tail must contain the original Embed exactly once: {new_body_delta:?}"
                );
                assert_eq!(
                    view.block_text(&new_body_id).unwrap(),
                    "Botz😀",
                    "trailing emoji after Embed must survive intact without surrogate splitting"
                );
                view.history(false, w, cx).unwrap();
                assert_eq!(view.block_text(&root_id).unwrap(), "Hello");
                assert_eq!(
                    view.page().unwrap().editable_text_delta("body-p").unwrap(),
                    embed_delta,
                    "single Undo must restore the original Embed and trailing emoji"
                );

                // 3h. Body paragraph still allows explicit range and preedit `\n` without regression.
                let _ = reset_title_and_body(view, "Title", "existing", w, cx);
                view.change_selection(DocumentSelection::caret(DocPoint::new("body-p", 2)), w, cx);
                view.replace_text_in_range(Some(2..2), "\n", w, cx);
                assert_eq!(view.block_text("body-p").unwrap(), "ex\nisting");
            })
            .unwrap();
        });
    }
}

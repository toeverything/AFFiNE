use blocksuite_playground_doc::{
    DocError, DocResult,
    read::TextAlign,
    schema::{BlockSpec, ParagraphType},
    session::split_delta,
};
use ui::{EntityInputHandler, KeyDownEvent};
use y_octo::{Any, TextAttributes, TextDeltaOp};

use super::*;
use crate::overlays::{LinkPopupAction, LinkPopupTarget, OverlayEvent};
use crate::rich_text::TextBiIndex;

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryRejectFault {
    None,
    NoopRevert,
    ErrRevert,
    FailMerge,
}

#[cfg(test)]
std::thread_local! {
    static HISTORY_REJECT_FAULT: std::cell::Cell<HistoryRejectFault> =
        const { std::cell::Cell::new(HistoryRejectFault::None) };
    static HISTORY_REJECT_FALLBACK_HITS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn set_history_reject_fault(fault: HistoryRejectFault) {
    HISTORY_REJECT_FAULT.with(|slot| slot.set(fault));
}

#[cfg(test)]
pub(crate) fn take_history_reject_fallback_hits() -> usize {
    HISTORY_REJECT_FALLBACK_HITS.with(|slot| slot.replace(0))
}

impl PlaygroundView {
    /// Undo or redo the last local step of the shown page, as `Mod+Z` and `Mod+Shift+Z` do.
    pub fn history(&mut self, redo: bool, w: &mut Window, cx: &mut Context<Self>) -> DocResult {
        let readonly = match self.mode {
            crate::PlaygroundMode::Page => self.page_readonly,
            crate::PlaygroundMode::Edgeless => self.edgeless_readonly,
        };
        if readonly {
            return Ok(());
        }
        let sel = self.editor.selection.clone();
        let root_id = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .map(|r| r.id.clone());
        let previous_title = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .and_then(|r| text_content(r).map(str::to_owned));
        let page = self.page_mut()?;
        let pre_sv = page.encode_state_vector_v1()?;
        let prev_title_target_and_delta = root_id.as_deref().and_then(|rid| {
            let target = y_octo::TypeTarget::Path(
                y_octo::TypePath::root("blocks").key(rid).key("prop:title"),
            );
            page.inner()
                .read_text_delta(&target)
                .ok()
                .map(|delta| (target, delta))
        });
        let opposite = sel.as_ref().and_then(|s| s.snapshot(page).ok());
        page.stop_capturing()?;
        let commit = if redo { page.redo()? } else { page.undo()? };
        let Some(commit) = commit else { return Ok(()) };
        let restored_title = page
            .read_page_snapshot()
            .ok()
            .and_then(|s| s.root)
            .and_then(|r| text_content(&r).map(str::to_owned));
        if let Some(page_id) = self.page_id.clone()
            && let Some(prev) = previous_title.as_deref()
            && let Some(next) = restored_title.as_deref()
            && prev != next
        {
            match self
                .doc_directory_mut()
                .rename_doc_title(&crate::directory::EditorDocId::new(&page_id), next)
            {
                Ok(summary) => {
                    self.preflight_renamed_title = Some((page_id, summary.title));
                }
                Err(_) => {
                    #[cfg(test)]
                    let injected_fault = HISTORY_REJECT_FAULT.with(|slot| slot.get());
                    let revert_res: DocResult<Option<Commit>> = {
                        #[cfg(test)]
                        match injected_fault {
                            HistoryRejectFault::NoopRevert => Ok(None),
                            HistoryRejectFault::ErrRevert => {
                                Err(DocError::InvalidState("injected revert error".into()))
                            }
                            _ => self
                                .page_mut()
                                .and_then(|page| if redo { page.undo() } else { page.redo() }),
                        }
                        #[cfg(not(test))]
                        {
                            self.page_mut()
                                .and_then(|page| if redo { page.undo() } else { page.redo() })
                        }
                    };
                    match revert_res {
                        Ok(Some(rev)) => {
                            let meta_ok = match commit.selection_meta {
                                Some(meta) => {
                                    let restored_stack = if redo {
                                        y_octo::UndoStack::Redo
                                    } else {
                                        y_octo::UndoStack::Undo
                                    };
                                    self.page_mut()
                                        .and_then(|page| {
                                            Ok(page.inner().set_stack_selection_meta(
                                                page.undo_stack_id(),
                                                restored_stack,
                                                meta,
                                            )?)
                                        })
                                        .is_ok()
                                }
                                None => true,
                            };
                            #[cfg(test)]
                            let force_merge_err = injected_fault == HistoryRejectFault::FailMerge;
                            #[cfg(not(test))]
                            let force_merge_err = false;
                            let merged_bytes = if !meta_ok || force_merge_err {
                                None
                            } else {
                                y_octo::merge_updates_v1([
                                    commit.update.as_slice(),
                                    rev.update.as_slice(),
                                ])
                                .and_then(|u| u.encode_v1())
                                .ok()
                            };
                            if let Some(merged) = merged_bytes {
                                self.send_page_update(&page_id, merged);
                            } else {
                                #[cfg(test)]
                                HISTORY_REJECT_FALLBACK_HITS.with(|slot| slot.set(slot.get() + 1));
                                self.pending_sync_since_sv.entry(page_id).or_insert(pre_sv);
                            }
                        }
                        Ok(None) | Err(_) => {
                            #[cfg(test)]
                            HISTORY_REJECT_FALLBACK_HITS.with(|slot| slot.set(slot.get() + 1));
                            if let Some((title_target, prev_delta)) = prev_title_target_and_delta
                                && let Ok(page) = self.page_mut()
                            {
                                let inner = page.inner_mut();
                                if inner.begin_tx(y_octo::SessionTxOrigin::Untracked).is_ok() {
                                    if let Ok(cur_len) = inner.read_text_len(&title_target)
                                        && cur_len > 0
                                    {
                                        let _ = inner.text_remove(&title_target, 0, cur_len);
                                    }
                                    if !prev_delta.is_empty() {
                                        let _ = inner.text_apply_delta(&title_target, &prev_delta);
                                    }
                                    let _ = inner.commit_tx();
                                }
                            }
                            self.pending_sync_since_sv.entry(page_id).or_insert(pre_sv);
                        }
                    }
                    self.editor.selection = sel;
                    self.editor.last_typing = None;
                    self.editor.preedit = None;
                    self.refresh_document();
                    self.prune_dangling_selection(Some(w), cx);
                    self.announce_selection(cx);
                    cx.notify();
                    return Ok(());
                }
            }
        }
        let page = self.page_mut()?;
        if let Some(other) = opposite {
            let stack = if redo {
                y_octo::UndoStack::Undo
            } else {
                y_octo::UndoStack::Redo
            };
            page.inner()
                .set_stack_selection_meta(page.undo_stack_id(), stack, other)?;
        }
        let restored = commit
            .selection_meta
            .as_ref()
            .map(|s| page.resolve_selection_snapshot(s))
            .transpose()?
            .flatten();
        if let Some(s) = restored {
            self.editor.selection = Some(DocumentSelection {
                anchor: DocPoint::new(s.anchor.0, s.anchor.1),
                focus: DocPoint::new(s.focus.0, s.focus.1),
            });
        }
        self.editor.last_typing = None;
        self.editor.preedit = None;
        self.did_edit(Some(commit), None, w, cx);
        self.prune_dangling_selection(Some(w), cx);
        Ok(())
    }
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
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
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
            marked &= part
        .iter()
        .all(|op| matches!(op,TextDeltaOp::Insert{format:Some(f),..} if f.get(key)==Some(&Any::True)));
            let prop = if matches!(block.body.kind, block_flow::FlowKind::Title) {
                "prop:title"
            } else {
                "prop:text"
            };
            ranges.push((id, prop, from, to - from));
        }
        let snap = sel.snapshot(page)?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            for (id, prop, from, n) in ranges {
                page.format_text(
                    id,
                    prop,
                    from,
                    n,
                    TextAttributes::from([(
                        key.to_owned(),
                        if marked { Any::Null } else { Any::True },
                    )]),
                    now,
                )?;
            }
            Ok(())
        })?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(snap)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, (a == b).then_some(&start.block_id), w, cx);
        Ok(())
    }
    pub(crate) fn edit_key(
        &mut self,
        key: &str,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        let id = sel.focus.block_id.clone();
        let offset = sel.focus.offset();
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let Some(node) = snapshot.block(&id) else {
            return Ok(());
        };
        let text = text_content(node).unwrap_or("");
        let n = text.encode_utf16().count() as u64;
        let code = matches!(node.content, BlockContent::Code { .. });
        let backwards = key == "backspace";
        let now = self.now_ms(cx) as u64;
        if key == "enter" && !shift && self.handle_quote_enter(&sel, w, cx)? {
            return Ok(());
        }
        if key == "enter" && !sel.empty() && !shift && !code {
            return self.paste_slice(crate::clipboard::Slice::from_plain("\n"), false, w, cx);
        }
        if key == "tab" && code && sel.anchor.block_id == sel.focus.block_id {
            return self.indent_code_block(sel, shift, w, cx);
        }
        if key == "tab" {
            let block_ids = if sel.anchor.block_id != sel.focus.block_id {
                self.flow_layout()
                    .and_then(|layout| {
                        let (_, _, a, b, _) = sel.ordered(&layout)?;
                        Some(
                            layout.blocks[a..=b]
                                .iter()
                                .filter(|blk| !matches!(blk.body.kind, block_flow::FlowKind::Title))
                                .map(|blk| blk.block_id.clone())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default()
            } else {
                vec![id.clone()]
            };
            self.indent_or_outdent_blocks(&block_ids, shift, Some(sel), w, cx)?;
            return Ok(());
        }
        if key == "enter" && !shift && self.apply_markdown(&sel, "\n", w, cx)? {
            return Ok(());
        }
        if key == "enter" && (shift || code) {
            return self.replace_selection(sel, "\n", w, cx);
        }
        if matches!(key, "backspace" | "delete")
            && (!sel.empty() || (backwards && offset > 0) || (!backwards && offset < n))
        {
            let range = if !sel.empty() {
                sel.clone()
            } else {
                let idx = TextBiIndex::new(text);
                let next = if backwards {
                    idx.prev_grapheme_utf16(offset)
                } else {
                    idx.next_grapheme_utf16(offset)
                };
                DocumentSelection {
                    anchor: sel.focus.clone(),
                    focus: DocPoint::new(&id, next),
                }
            };
            let before = sel.snapshot(self.page_mut()?)?;
            let rev_before = self.doc_rev;
            self.editor.last_typing = None;
            self.replace_selection(range, "", w, cx)?;
            if self.doc_rev != rev_before {
                self.page_mut()?.set_undo_selection_snapshot(before)?;
            }
            self.editor.last_typing = None;
            return Ok(());
        }
        let before = sel.snapshot(self.page_mut()?)?;
        let mut focus = sel.focus.clone();
        let nested_empty_list_enter = key == "enter"
            && text.is_empty()
            && matches!(node.content, BlockContent::List { .. })
            && parent_of(&snapshot, &id)
                .is_some_and(|(parent, _)| matches!(parent.content, BlockContent::List { .. }));
        let demote = !nested_empty_list_enter
            && (matches!(
                node.content,
                BlockContent::List { .. }
                    | BlockContent::Paragraph {
                        kind: ParagraphType::Quote,
                        ..
                    }
            ) && ((text.is_empty() && key == "enter") || (backwards && offset == 0))
                || (backwards
                    && offset == 0
                    && matches!(node.content,BlockContent::Paragraph {kind,..} if kind!=ParagraphType::Text)));
        let demote_list_in_place =
            backwards && offset == 0 && matches!(node.content, BlockContent::List { .. });
        let last_nested = backwards
            && offset == 0
            && !code
            && !demote_list_in_place
            && parent_of(&snapshot, &id).is_some_and(|(parent, pos)| {
                matches!(
                    parent.content,
                    BlockContent::List { .. } | BlockContent::Paragraph { .. }
                ) && pos + 1 == parent.children.len()
            });
        let commit = if last_nested || nested_empty_list_enter {
            self.page_mut()?.dedent_block(&id, now)?
        } else if demote {
            let fresh = self.fresh_block_id();
            if node.flavour != "affine:paragraph" {
                focus = DocPoint::new(&fresh, offset);
            }
            let reset_following = (key == "enter"
                && matches!(
                    node.content,
                    BlockContent::List {
                        kind: blocksuite_playground_doc::schema::ListType::Numbered,
                        ..
                    }
                ))
            .then(|| parent_of(&snapshot, &id).map(|(p, slot)| (p.id.clone(), slot + 1)))
            .flatten();
            let page = self.page_mut()?;
            page.structural_edit(now, |page| {
                page.convert_block_flavour(&id, &fresh, paragraph(), now)?;
                if let Some((ref parent_id, next_slot)) = reset_following {
                    page.correct_numbered_order_from(parent_id, next_slot, 1)?;
                }
                Ok(())
            })?
        } else if key == "enter" {
            if matches!(node.content, BlockContent::Page { .. }) {
                let split_byte = TextBiIndex::new(text).utf16_to_utf8_clamped(offset);
                if !self.preflight_title_change(&text[..split_byte]) {
                    return Ok(());
                }
            }
            let spec = match &node.content {
                BlockContent::Paragraph {
                    kind, collapsed, ..
                } if offset < n
                    || *kind == ParagraphType::Quote
                    || (*collapsed && kind.heading_level().is_some()) =>
                {
                    BlockSpec::Paragraph {
                        paragraph_type: *kind,
                        text: String::new(),
                    }
                }
                BlockContent::List { kind, order, .. } => list(
                    *kind,
                    false,
                    order
                        .and_then(|i| i.checked_add(1))
                        .and_then(|i| i32::try_from(i).ok()),
                ),
                _ => paragraph(),
            };
            let new_id = self.fresh_block_id();
            focus = DocPoint::new(&new_id, 0);
            let locally_collapsed = self.flow.local_collapsed.contains(&id);
            let link = match &node.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. }
                    if self.editor.preedit.is_none() =>
                {
                    markdown::bare_url_at_caret(text, offset)
                }
                _ => None,
            };
            let split = |page: &mut PageDocSession| {
                page.split_text_block_with_collapsed(
                    &id,
                    &new_id,
                    offset,
                    spec,
                    locally_collapsed,
                    now,
                )
            };
            let page = self.page_mut()?;
            if let Some((start, length, attrs)) = link {
                page.structural_edit(now, |page| {
                    page.format_text(&id, "prop:text", start, length, attrs, now)?;
                    split(page)?;
                    Ok(())
                })?
            } else {
                split(page)?
            }
        } else {
            let Some(layout) = self.flow_layout() else {
                return Ok(());
            };
            let Some(i) = layout.blocks.iter().position(|b| b.block_id == id) else {
                return Ok(());
            };
            let adjacent = if backwards {
                layout.blocks[..i].last()
            } else {
                layout.blocks.get(i + 1)
            };
            let Some(adjacent) = adjacent else {
                return Ok(());
            };
            let nesting = parent_of(&snapshot, &id).filter(|(p, _)| {
                matches!(
                    p.content,
                    BlockContent::Paragraph { .. } | BlockContent::List { .. }
                )
            });
            let mergeable = !code
                && adjacent.editable()
                && !matches!(adjacent.body.kind, block_flow::FlowKind::Code);
            if backwards && !code && !mergeable && nesting.is_some() {
                self.page_mut()?.dedent_block(&id, now)?
            } else if !mergeable {
                let remove_empty = (backwards
                    && text.is_empty()
                    && parent_of(&snapshot, &id).is_some_and(|(p, _)| p.children.len() > 1))
                .then_some(id.as_str());
                if !code && self.try_select_adjacent_block(adjacent, remove_empty, w, cx) {
                    return Ok(());
                }
                if !backwards
                    || !text.is_empty()
                    || code
                    || !parent_of(&snapshot, &id).is_some_and(|(p, _)| p.children.len() > 1)
                {
                    return Ok(());
                }
                let Some(next) = layout.blocks[..i]
                    .iter()
                    .rev()
                    .chain(&layout.blocks[i + 1..])
                    .find(|b| b.editable())
                else {
                    return Ok(());
                };
                focus = DocPoint::new(
                    &next.block_id,
                    if next.y < layout.blocks[i].y {
                        next.body.plain.encode_utf16().count() as u64
                    } else {
                        0
                    },
                );
                self.page_mut()?.remove_lifting_children(&id, now)?
            } else {
                let (target, source) = if backwards {
                    (&adjacent.block_id, &id)
                } else {
                    (&id, &adjacent.block_id)
                };
                if snapshot.root.as_ref().is_some_and(|r| r.id == *target) {
                    let target_text = snapshot.block(target).and_then(text_content).unwrap_or("");
                    let source_text = snapshot.block(source).and_then(text_content).unwrap_or("");
                    let next_title = format!("{target_text}{source_text}");
                    if !self.preflight_title_change(&next_title) {
                        return Ok(());
                    }
                }
                let Some((parent, _)) = parent_of(&snapshot, source) else {
                    return Ok(());
                };
                let (join, commit) = self
                    .page_mut()?
                    .merge_with_previous_text_block(target, source, &parent.id, now)?;
                focus = DocPoint::new(target, join);
                commit
            }
        };
        if commit.is_some() {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(focus));
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
        Ok(())
    }

    pub(crate) fn editor_key_down(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_find_key(e, w, cx) || self.route_editor_key_before_document(e, w, cx) {
            return;
        }
        if self.take_empty_paragraph_space(e, w, cx) {
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let key = e.keystroke.key.as_str();
        let page_ro = self.mode == crate::PlaygroundMode::Page && self.page_readonly;
        let shortcut = match (key, cmd, m.number_of_modifiers(), m.alt, m.shift) {
            ("backspace", true, 1, _, _) => self.dedent_selection_to_note(w, cx),
            ("up" | "down", true, 2, true, false) | ("up" | "down", true, 2, false, true) => {
                if page_ro {
                    Ok(false)
                } else {
                    self.move_block_by_shortcut(key == "up", w, cx)
                        .map(|_| true)
                }
            }
            ("l" | "L" | "e" | "E" | "r" | "R", true, 2, false, true) if !page_ro => {
                let align = match key {
                    "l" | "L" => TextAlign::Left,
                    "r" | "R" => TextAlign::Right,
                    _ => TextAlign::Center,
                };
                self.align_editor_selection(align, w, cx)
            }
            _ => Ok(false),
        };
        match shortcut {
            Ok(false) => {}
            result => {
                if let Err(err) = result {
                    eprintln!("document shortcut {key}: {err}");
                }
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        // Active whole-block selection intercepts navigation, editing, and clipboard keys.
        match self.handle_block_selection_key(e, w, cx) {
            Ok(true) => {
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
            Ok(false) => {}
            Err(err) => {
                eprintln!("block selection command: {err}");
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if cmd
            && !page_ro
            && self.editor.selection.is_some()
            && let Some(command) = block_selection::conversion_shortcut(key, m.alt, m.shift)
        {
            if let Err(err) = self.run_format_turn_into(command, w, cx) {
                eprintln!("conversion shortcut {key}: {err}");
            }
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        let link_shortcut = cmd || (self.hide_chrome && (m.platform || m.control));
        let result = match key {
            "escape" => {
                if let Some(sel) = self.editor.selection.as_ref()
                    && let Some(layout) = self.flow_layout()
                    && layout
                        .block(&sel.focus.block_id)
                        .is_some_and(|b| !matches!(b.body.kind, block_flow::FlowKind::Title))
                {
                    let block_id = sel.focus.block_id.clone();
                    self.set_block_selection(vec![block_id], false, w, cx);
                }
                Ok(())
            }
            "left" | "right" | "up" | "down" | "home" | "end" => {
                let word = (m.alt || (m.control && !m.platform)) && matches!(key, "left" | "right");
                let line_edge = m.platform && matches!(key, "left" | "right");
                let doc_edge = (m.control && matches!(key, "home" | "end"))
                    || (m.platform && matches!(key, "up" | "down"));
                self.navigate(key, m.shift, word, line_edge, doc_edge, w, cx);
                Ok(())
            }
            "pageup" | "pagedown" => {
                self.navigate_page(key == "pageup", m.shift, w, cx);
                Ok(())
            }
            "backspace" | "delete" => match self.delete_with_modifiers(key, m, w, cx) {
                Ok(true) => Ok(()),
                Ok(false) => self.edit_key(key, m.shift, w, cx),
                Err(err) => Err(err),
            },
            "enter" if cmd && !m.alt => self.handle_mod_enter(w, cx),
            "enter" | "tab" => self.edit_key(key, m.shift, w, cx),
            "a" if cmd => {
                self.run_selection_select_all(None, w, cx);
                Ok(())
            }
            "k" if link_shortcut && !m.alt && !m.shift && !page_ro => {
                if self.hide_chrome
                    && self
                        .editor
                        .selection
                        .as_ref()
                        .is_none_or(|selection| selection.empty())
                {
                    let now = self.now_ms(cx);
                    if let Some(layout) = self.flow_layout() {
                        self.sync_link_popup_for_caret(&layout, now);
                    }
                    if self.overlays.link_popup().is_some_and(|popup| {
                        !popup.from_hover && matches!(popup.target, LinkPopupTarget::Link { .. })
                    }) {
                        self.dispatch_overlay(
                            OverlayEvent::LinkPopupAction(LinkPopupAction::Edit),
                            w,
                            cx,
                        );
                    }
                } else {
                    self.open_link_bar_shortcut(w, cx);
                }
                if self.hide_chrome && self.link_input_state().is_none() {
                    return;
                }
                Ok(())
            }
            "c" | "x" if cmd => {
                if key == "x" {
                    self.run_selection_cut(None, w, cx);
                } else {
                    self.run_selection_copy(None, w, cx);
                }
                Ok(())
            }
            "v" if cmd => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, w, cx);
                } else {
                    return;
                }
                Ok(())
            }
            "z" if cmd => self.history(m.shift, w, cx),
            "y" if cmd => self.history(true, w, cx),
            "b" | "i" | "u" | "e" | "s" if cmd && !page_ro && (key != "s" || m.shift) => self
                .format_mark(
                    match key {
                        "b" => "bold",
                        "i" => "italic",
                        "u" => "underline",
                        "e" => "code",
                        _ => "strike",
                    },
                    w,
                    cx,
                ),
            _ => return,
        };
        if let Err(e) = result {
            eprintln!("document command {key}: {e}");
        }
        w.prevent_default();
        cx.stop_propagation();
    }
}

use std::ops::ControlFlow;

use blocksuite_playground_doc::{
    DocResult,
    read::TextAlign,
    schema::{BlockSpec, ParagraphType},
};
use ui::{EntityInputHandler, KeyDownEvent};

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
        if self.mode == crate::PlaygroundMode::Edgeless
            && self
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(crate::edgeless::EdgelessLabelEditor::composing)
        {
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
        let restored_title = page.read_page_title().ok().flatten();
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
                                Err(blocksuite_playground_doc::DocError::InvalidState(
                                    "injected revert error".into(),
                                ))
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
                    self.refresh_document_with_label_history(Some(w));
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
            self.clear_block_selection_fields();
            self.dismiss_all_database_authoring(None, cx);
            self.editor.selection = Some(DocumentSelection {
                anchor: DocPoint::new(s.anchor.0, s.anchor.1),
                focus: DocPoint::new(s.focus.0, s.focus.1),
            });
        }
        self.editor.last_typing = None;
        self.editor.preedit = None;
        self.did_history_edit(Some(commit), redo, w, cx);
        self.prune_dangling_selection(Some(w), cx);
        Ok(())
    }
    pub(crate) fn edit_key(
        &mut self,
        key: &str,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        // BlockSuite resets the pending marks of a caret once typed text took them or the caret
        // leaves the place where they were set (`clearMarksOnDiscontinuousInput`). A deletion at
        // the caret keeps them until then. A split starts a new block without them.
        if key == "enter"
            || (matches!(key, "backspace" | "delete") && self.editor.pending_marks_used)
        {
            self.editor.pending_marks.clear();
        }
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        let id = sel.focus.block_id.clone();
        let offset = sel.focus.offset();
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let mut snapshot = Some(snapshot);
        let Some(node) = snapshot.as_deref().and_then(|s| s.block(&id)) else {
            return Ok(());
        };
        if key == "enter" && self.split_page_title(&sel, node, w, cx)? {
            return Ok(());
        }
        let text = text_content(node).unwrap_or("");
        let n = text.encode_utf16().count() as u64;
        let code = matches!(node.content, BlockContent::Code { .. });
        let backwards = key == "backspace";
        let now = self.now_ms(cx) as u64;
        // A range across blocks skips the quote and code rules, so both directions match.
        if key == "enter" && !shift && sel.anchor.block_id != sel.focus.block_id {
            snapshot.take();
            return self.split_selection_across_blocks(w, cx);
        }
        if key == "enter" && !shift && self.handle_quote_enter(&sel, w, cx)? {
            return Ok(());
        }
        if key == "enter" && !sel.empty() && !shift && !code {
            snapshot.take();
            return self.paste_slice(crate::clipboard::Slice::from_plain("\n"), false, w, cx);
        }
        if key == "tab" && code && sel.anchor.block_id == sel.focus.block_id {
            snapshot.take();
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
            snapshot.take();
            self.indent_or_outdent_blocks(&block_ids, shift, Some(sel), w, cx)?;
            return Ok(());
        }
        if key == "enter" && !shift {
            snapshot.take();
            if self.apply_markdown(&sel, "\n", w, cx)? {
                return Ok(());
            }
            snapshot = self.snapshot.clone();
        }
        if key == "enter" && (shift || code) {
            snapshot.take();
            return self.replace_selection(sel, "\n", w, cx);
        }
        let Some(node) = snapshot.as_deref().and_then(|s| s.block(&id)) else {
            return Ok(());
        };
        let text = text_content(node).unwrap_or("");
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
            snapshot.take();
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
        if backwards && code && offset == 0 {
            snapshot.take();
            self.set_block_selection(vec![id], false, w, cx);
            return Ok(());
        }
        let Some(snap_ref) = snapshot.as_deref() else {
            return Ok(());
        };
        let before = sel.snapshot(self.page_mut()?)?;
        let mut focus = sel.focus.clone();
        let old_epoch = self.doc_epoch;
        let old_doc_rev = self.doc_rev;
        let had_dirty_text = self.dirty_text.as_ref().is_some_and(|s| !s.is_empty());
        let mut candidate_splice = None;
        let mut kind_splice = None;
        let nested_empty_list_enter = key == "enter"
            && text.is_empty()
            && matches!(node.content, BlockContent::List { .. })
            && parent_of(snap_ref, &id).is_some_and(|(parent, _)| super::page_ops::nests(parent));
        let demote = !nested_empty_list_enter
            && ((matches!(node.content, BlockContent::List { .. })
                && ((text.is_empty() && key == "enter") || (backwards && offset == 0)))
                || (backwards
                    && offset == 0
                    && matches!(node.content, BlockContent::Paragraph { kind, .. } if kind != ParagraphType::Text)));
        let demote_list_in_place =
            backwards && offset == 0 && matches!(node.content, BlockContent::List { .. });
        let last_nested = backwards
            && offset == 0
            && !demote_list_in_place
            && parent_of(snap_ref, &id).is_some_and(|(parent, pos)| {
                matches!(
                    parent.content,
                    BlockContent::List { .. } | BlockContent::Paragraph { .. }
                ) && pos + 1 == parent.children.len()
            });
        let commit = if last_nested || nested_empty_list_enter {
            self.page_mut()?.dedent_block(&id, now)?
        } else if demote {
            if matches!(node.content, BlockContent::Paragraph { .. }) {
                kind_splice = self.paragraph_kind_splice_candidate(snap_ref, &paragraph(), || {
                    parent_of(snap_ref, &id)
                });
            }
            let fresh = self.fresh_block_id();
            if node.flavour != "affine:paragraph" {
                focus = DocPoint::new(&fresh, offset);
            }
            let reset_following = (key == "enter"
                && matches!(node.content, BlockContent::List { .. }))
            .then(|| parent_of(snap_ref, &id).map(|(p, slot)| (p.id.clone(), slot + 1)))
            .flatten();
            let page = self.page_mut()?;
            if reset_following.is_none() {
                page.convert_block_flavour(&id, &fresh, paragraph(), now)?
            } else {
                page.structural_edit(now, |page| {
                    page.convert_block_flavour(&id, &fresh, paragraph(), now)?;
                    if let Some((ref parent_id, next_slot)) = reset_following {
                        page.correct_numbered_order_from(parent_id, next_slot, 1)?;
                    }
                    Ok(())
                })?
            }
        } else if key == "enter" {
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
            let commit = if let Some((start, length, attrs)) = link {
                page.structural_edit(now, |page| {
                    page.format_text(&id, "prop:text", start, length, attrs, now)?;
                    split(page)?;
                    Ok(())
                })?
            } else {
                let commit = split(page)?;
                if commit.is_some()
                    && !locally_collapsed
                    && crate::layout_splice::is_unfolded_leaf_node(node, &self.flow.local_collapsed)
                    && let Some((parent_id, slot)) =
                        crate::layout_splice::top_level_note_slot(snap_ref, &id)
                {
                    candidate_splice = Some((
                        parent_id,
                        slot,
                        crate::layout_splice::FlowSpliceOp::Split {
                            edited_id: id.clone(),
                            new_id: new_id.clone(),
                        },
                    ));
                }
                commit
            };
            if commit.is_some() {
                self.record_split_local_collapse(&id, &new_id, offset, node);
            }
            commit
        } else {
            let Some(root) = snap_ref.root.as_ref() else {
                return Ok(());
            };
            let scope = self.active_content_scope();
            let show_title = match scope {
                super::ContentScope::Page => !self.page_slots.replaces_title(),
                super::ContentScope::SpatialBlock(active_id) => {
                    self.edgeless.authoring.editing_spatial_block() == Some((active_id, true))
                        && scope.holds(snap_ref, &root.id)
                }
            };
            use BlockContent::{List, Page, Paragraph};
            let (mut found, mut adjacent) = (false, None);
            let _ = self
                .flow
                .visit_visible_nodes(snap_ref, &scope, show_title, |node| {
                    if found {
                        adjacent = Some(node);
                        return ControlFlow::Break(());
                    }
                    if node.id == id {
                        found = true;
                        if backwards {
                            return ControlFlow::Break(());
                        }
                    } else if backwards {
                        adjacent = Some(node);
                    }
                    ControlFlow::Continue(())
                });
            let Some(adjacent) = adjacent.filter(|_| found) else {
                return Ok(());
            };
            let nesting = parent_of(snap_ref, &id)
                .is_some_and(|(p, _)| matches!(p.content, Paragraph { .. } | List { .. }));
            let mergeable = !code
                && matches!(
                    adjacent.content,
                    Page { .. } | Paragraph { .. } | List { .. }
                );
            if backwards && !mergeable && nesting {
                self.page_mut()?.dedent_block(&id, now)?
            } else if !mergeable {
                if code {
                    return Ok(());
                }
                let remove_empty = (backwards
                    && text.is_empty()
                    && parent_of(snap_ref, &id).is_some_and(|(p, _)| p.children.len() > 1))
                .then_some(id.as_str());
                let adjacent_id = adjacent.id.clone();
                snapshot.take();
                self.try_select_adjacent_block(&adjacent_id, true, remove_empty, w, cx);
                return Ok(());
            } else {
                let (target, source) = if backwards {
                    (&adjacent.id, &id)
                } else {
                    (&id, &adjacent.id)
                };
                let Some((parent, source_slot)) = parent_of(snap_ref, source) else {
                    return Ok(());
                };
                let lock_idx = super::lock_guard::SnapshotLockIndex::new(snap_ref);
                if lock_idx.is_block_locked(target)
                    || lock_idx.is_block_locked(source)
                    || lock_idx.is_block_locked(&parent.id)
                    || snap_ref
                        .block(source)
                        .is_some_and(|n| super::lock_guard::any_locked_in_subtree(n, &lock_idx))
                {
                    return Ok(());
                }
                let next_title = if snap_ref.root.as_ref().is_some_and(|r| r.id == *target) {
                    let target_text = snap_ref.block(target).and_then(text_content).unwrap_or("");
                    let raw_source = snap_ref.block(source).and_then(text_content).unwrap_or("");
                    let normalized_source;
                    let source_text = if raw_source.contains(['\n', '\r']) {
                        normalized_source =
                            blocksuite_playground_doc::session::normalize_single_line_text(
                                raw_source,
                            );
                        normalized_source.as_str()
                    } else {
                        raw_source
                    };
                    Some(format!("{target_text}{source_text}"))
                } else {
                    None
                };
                let merge_splice =
                    (matches!(parent.content, BlockContent::Note { hidden: false, .. })
                        && !parent.is_edgeless_only()
                        && source_slot > 0
                        && parent.children[source_slot - 1].id == *target
                        && crate::layout_splice::is_unfolded_leaf_node(
                            &parent.children[source_slot],
                            &self.flow.local_collapsed,
                        )
                        && crate::layout_splice::is_unfolded_leaf_node(
                            &parent.children[source_slot - 1],
                            &self.flow.local_collapsed,
                        ))
                    .then(|| {
                        (
                            parent.id.clone(),
                            source_slot - 1,
                            crate::layout_splice::FlowSpliceOp::Merge {
                                target_id: target.clone(),
                                removed_id: source.clone(),
                            },
                        )
                    });
                let parent_id = parent.id.clone();
                let Some((join, commit)) =
                    self.with_title_preflight(next_title.as_deref(), |this| {
                        let page = this.page_mut()?;
                        let (join, commit) =
                            page.merge_with_previous_text_block(target, source, &parent_id, now)?;
                        let committed = commit.is_some();
                        Ok(((join, commit), committed))
                    })?
                else {
                    return Ok(());
                };
                let Some(commit) = commit else {
                    return Ok(());
                };
                candidate_splice = merge_splice;
                focus = DocPoint::new(target, join);
                Some(commit)
            }
        };
        snapshot.take();
        if commit.is_some() {
            self.page_mut()?.set_undo_selection_snapshot(before)?;
        }
        // A merge, a dedent, or a type change moves the caret out of its text.
        self.editor.pending_marks.clear();
        self.editor.selection = Some(DocumentSelection::caret(focus));
        self.editor.last_typing = None;
        let committed = commit.is_some();
        self.did_edit(commit, None, w, cx);
        self.arm_flow_splice_hint(old_epoch, old_doc_rev, had_dirty_text, candidate_splice);
        self.arm_paragraph_kind_splice(kind_splice, committed);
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
        let page_ro = self.is_editor_write_blocked();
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
            _ => self
                .page_title_arrow(e, w, cx)
                .transpose()
                .map(|r| r.is_some()),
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
                    && let Some((start, ..)) = sel.ordered(&layout)
                    && layout
                        .block(&start.block_id)
                        .is_some_and(|b| !matches!(b.body.kind, block_flow::FlowKind::Title))
                {
                    let block_id = start.block_id.clone();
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
            "backspace" | "delete" if !page_ro => match self.delete_with_modifiers(key, m, w, cx) {
                Ok(true) => Ok(()),
                Ok(false) => self.edit_key(key, m.shift, w, cx),
                Err(err) => Err(err),
            },
            "backspace" | "delete" => Ok(()),
            "enter" => self.handle_enter_key(m, w, cx),
            "tab" => self.edit_key(key, m.shift, w, cx),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ui::AppContext;

    use super::*;
    use crate::room_client::DocState;

    fn seed_view_state(count: usize) -> DocState {
        let mut state = DocState::new("cmd-splice", 7).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Title", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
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
        for i in 0..count {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("hello world {i}"),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }
        state
    }

    #[test]
    fn demote_at_block_start_preserves_undo_focus_and_numbering() {
        use blocksuite_playground_doc::schema::ListType;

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
        for (key, spec, keeps_id) in [
            (
                "backspace",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H2,
                    text: "Heading".into(),
                },
                true,
            ),
            ("backspace", list(ListType::Bulleted, false, None), false),
            ("enter", list(ListType::Numbered, false, Some(4)), false),
        ] {
            let mut state = seed_view_state(0);
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block("target", spec, Some("note"), None, 3)
                .unwrap();
            if key == "enter" {
                for (id, order) in [("next", 5), ("last", 6)] {
                    page.add_block(
                        id,
                        list(ListType::Numbered, false, Some(order)),
                        Some("note"),
                        None,
                        3,
                    )
                    .unwrap();
                }
            }
            let stack = page.undo_stack_id();
            page.inner_mut()
                .clear_stack_history(stack, true, true)
                .unwrap();
            assert!(page.encode_update_v1().unwrap().len() < 2 * 1024 * 1024);
            let before = page.read_page_snapshot().unwrap();
            let selection = DocumentSelection::caret(DocPoint::new("target", 0));

            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.set_document(state, cx);
                    view.editor.selection = Some(selection.clone());
                    assert!(!view.page().unwrap().has_validation_shadow());
                    view.edit_key(key, false, window, cx).unwrap();
                    assert_eq!(view.page().unwrap().has_validation_shadow(), !keeps_id);
                    let focus = &view.document_selection().unwrap().focus;
                    assert_eq!(focus.offset(), 0);
                    assert_eq!(focus.block_id == "target", keeps_id);
                    let after = view.page_snapshot().unwrap();
                    assert!(matches!(
                        after.block(&focus.block_id).unwrap().content,
                        BlockContent::Paragraph { kind: ParagraphType::Text, .. }
                    ));
                    if key == "enter" {
                        for (id, expected) in [("next", 1), ("last", 2)] {
                            assert!(matches!(
                                after.block(id).unwrap().content,
                                BlockContent::List { order: Some(order), numbered_index: Some(index), .. }
                                    if order == i64::from(expected) && index == expected
                            ));
                        }
                    }
                    view.history(false, window, cx).unwrap();
                    assert_eq!(view.page_snapshot().unwrap(), &before);
                    assert_eq!(view.document_selection(), Some(&selection));
                    assert!(!view.page().unwrap().can_undo());
                })
                .unwrap();
            });
        }
    }

    #[test]
    fn markdown_space_and_enter_keep_the_snapshot_and_restore_two_history_steps() {
        use ui::EntityInputHandler as _;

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
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                for enter in [false, true] {
                    for (prefix, kind) in [
                        ("#", ParagraphType::H1),
                        ("##", ParagraphType::H2),
                        (">", ParagraphType::Quote),
                    ] {
                        let mut seed = seed_view_state(16);
                        let page = seed.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                        page.remove_text("p10", "prop:text", 0, 14, 0).unwrap();
                        page.insert_text("p10", "prop:text", 0, prefix, 0).unwrap();
                        let mut state = DocState::new("cmd-splice", 8).unwrap();
                        state
                            .workspace
                            .create_page(HOME_PAGE_ID, "Title", 0)
                            .unwrap();
                        state
                            .workspace
                            .ensure_page(HOME_PAGE_ID)
                            .unwrap()
                            .apply_remote_update_v1(&page.encode_update_v1().unwrap())
                            .unwrap();
                        view.set_document(state, cx);
                        let ptr = Arc::as_ptr(view.snapshot.as_ref().unwrap());
                        let start = prefix.len() as u64;
                        let select =
                            |offset| DocumentSelection::caret(DocPoint::new("p10", offset));
                        view.editor.selection = Some(select(start));
                        if enter {
                            view.edit_key("enter", false, w, cx).unwrap();
                        } else {
                            view.replace_text_in_range(None, " ", w, cx);
                        }
                        assert!(!view.page().unwrap().has_validation_shadow());
                        assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr);
                        let check = |view: &PlaygroundView, kind, text: &str, offset| {
                            let node = view.page_snapshot().unwrap().block("p10").unwrap();
                            assert!(matches!(
                                &node.content,
                                BlockContent::Paragraph { kind: actual, text: rich, .. }
                                    if *actual == kind && rich.plain == text
                            ));
                            assert_eq!(view.document_selection(), Some(&select(offset)));
                        };
                        let written = format!("{prefix} ");
                        check(view, kind, "", 0);
                        view.history(false, w, cx).unwrap();
                        check(view, ParagraphType::Text, written.as_str(), start + 1);
                        view.history(false, w, cx).unwrap();
                        // The original prefix is outside the two tracked edits.
                        assert_eq!(view.block_text("p10"), Some(prefix));
                        assert!(!view.page().unwrap().can_undo());
                        view.history(true, w, cx).unwrap();
                        check(view, ParagraphType::Text, written.as_str(), start + 1);
                        view.history(true, w, cx).unwrap();
                        check(view, kind, "", 0);
                    }
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn edit_key_and_text_history_reuse_exclusive_snapshot_arc_and_respect_external_holder() {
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
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(seed_view_state(32), cx);
                let _ = view.flow_layout();
                let ptr0 = Arc::as_ptr(view.snapshot.as_ref().unwrap());

                // 1. Single-char Backspace inside p10 reuses Arc in place.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 5)));
                view.edit_key("backspace", false, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr0);

                // 2. Plain-text Undo and Redo reuse Arc in place (no full snapshot clone in history()).
                view.history(false, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr0);
                view.history(true, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr0);

                // 3. Hot Enter split reuses Arc in place via DirectTopologyPatch + cache_splice.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 4)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr0);

                // 4. Hot Backspace merge reuses Arc in place via DirectTopologyPatch + cache_splice.
                let _ = view.flow_layout();
                view.edit_key("backspace", false, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr0);

                // 5. External shared_page_snapshot() holder forces safe fallback without mutating held Arc.
                let held = view.shared_page_snapshot().unwrap();
                let held_clone = (*held).clone();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p12", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                let next = view.snapshot.as_ref().unwrap();
                assert_ne!(Arc::as_ptr(&held), Arc::as_ptr(next));
                assert_eq!(*held, held_clone);
                assert_eq!(**next, view.page().unwrap().read_page_snapshot().unwrap());
            })
            .unwrap();
        });
    }

    #[test]
    fn boundary_backspace_and_delete_merge_noop_or_select_adjacent_block() {
        use crate::{PlaygroundMode, PlaygroundOptions, tests::open};

        let para = |t: &str| BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: t.into(),
        };
        let key = |k: &str| KeyDownEvent {
            keystroke: ui::Keystroke {
                modifiers: ui::Modifiers::default(),
                key: k.into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        let open_doc = |mode: PlaygroundMode, container: &'static str, with_code: bool| {
            let session = open(
                1000,
                800,
                PlaygroundOptions {
                    hide_chrome: true,
                    ..Default::default()
                },
            );
            let mut state = DocState::new("boundary-delete", 95).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "Title", 1)
                .unwrap();
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page",
                BlockSpec::Page {
                    title: "Title".into(),
                },
                None,
                None,
                2,
            )
            .unwrap();
            page.add_block("surface", BlockSpec::Surface, Some("page"), None, 2)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note {
                    xywh: Some("[40,60,520,420]".into()),
                },
                Some("page"),
                None,
                2,
            )
            .unwrap();
            if container == "et" {
                page.add_block(
                    "et",
                    BlockSpec::EdgelessText {
                        xywh: Some("[40,600,300,200]".into()),
                    },
                    Some("surface"),
                    None,
                    2,
                )
                .unwrap();
                page.add_block("n", para("in note"), Some("note"), None, 2)
                    .unwrap();
            }
            page.add_block("p", para("alpha"), Some(container), None, 2)
                .unwrap();
            if with_code {
                page.add_block(
                    "code",
                    BlockSpec::Code {
                        text: "fn ".into(),
                        language: None,
                        caption: String::new(),
                    },
                    Some(container),
                    None,
                    2,
                )
                .unwrap();
            }
            page.add_block("q", para("omega"), Some(container), None, 2)
                .unwrap();
            page.add_block("z", para("last"), Some(container), None, 2)
                .unwrap();
            page.stop_capturing().unwrap();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.set_document(state, cx);
                        if mode == PlaygroundMode::Edgeless {
                            v.set_mode_immediate(mode, cx);
                            v.set_edgeless_camera(-100.0, -100.0, 0.8, cx);
                        }
                    })
                    .unwrap();
            });
            session.frame();
            if mode == PlaygroundMode::Edgeless {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |v, w, cx| {
                            assert!(v.edgeless_begin_inline_edit(container, w, cx));
                        })
                        .unwrap();
                });
                session.frame();
            }
            session
        };
        let texts = |session: &crate::tests::Session, container: &str| -> String {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        snap.block(container)
                            .unwrap()
                            .children
                            .iter()
                            .map(|n| text_content(n).unwrap_or_default())
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .unwrap()
            })
        };

        for (name, mode, container, with_code, action, start, want_text, want_focus) in [
            (
                "backspace merge",
                PlaygroundMode::Page,
                "note",
                false,
                "backspace",
                ("q", 0),
                "alphaomega|last",
                ("p", 5),
            ),
            (
                "delete merge",
                PlaygroundMode::Page,
                "note",
                false,
                "delete",
                ("p", 5),
                "alphaomega|last",
                ("p", 5),
            ),
            (
                "backspace at first block without title is no-op",
                PlaygroundMode::Edgeless,
                "et",
                false,
                "backspace",
                ("p", 0),
                "alpha|omega|last",
                ("p", 0),
            ),
            (
                "delete at last block is no-op",
                PlaygroundMode::Edgeless,
                "et",
                false,
                "delete",
                ("z", 4),
                "alpha|omega|last",
                ("z", 4),
            ),
            (
                "delete at end of code block is no-op",
                PlaygroundMode::Page,
                "note",
                true,
                "delete",
                ("code", 3),
                "alpha|fn |omega|last",
                ("code", 3),
            ),
        ] {
            let session = open_doc(mode, container, with_code);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new(start.0, start.1)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&key(action), w, cx);
                        let focus = &v.editor.selection.as_ref().unwrap().focus;
                        assert_eq!(
                            (focus.block_id.as_str(), focus.offset()),
                            want_focus,
                            "{name}"
                        );
                    })
                    .unwrap();
            });
            assert_eq!(texts(&session, container), want_text, "{name}");
        }

        // Empty paragraph after an unmergeable divider removes the empty paragraph and selects
        // the adjacent divider in both Page (with title) and Edgeless (without title) layouts.
        for (name, mode, container, remove_p) in [
            (
                "page with title before divider",
                PlaygroundMode::Page,
                "note",
                false,
            ),
            (
                "edgeless without title before divider",
                PlaygroundMode::Edgeless,
                "et",
                true,
            ),
        ] {
            let session = open_doc(mode, container, false);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.edit_document(cx, |state| {
                            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                            let div_slot = if remove_p {
                                page.delete_block_subtree(container, "p", 5).unwrap();
                                0
                            } else {
                                1
                            };
                            page.add_block(
                                "div",
                                BlockSpec::Divider,
                                Some(container),
                                Some(div_slot),
                                5,
                            )
                            .unwrap();
                            page.add_block(
                                "empty-p",
                                para(""),
                                Some(container),
                                Some(div_slot + 1),
                                5,
                            )
                            .unwrap();
                        });
                    })
                    .unwrap();
            });
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new("empty-p", 0)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&key("backspace"), w, cx);
                        assert!(
                            v.page_snapshot().unwrap().block("empty-p").is_none(),
                            "{name}"
                        );
                        assert_eq!(v.editor.block_selection, vec!["div".to_string()], "{name}");
                        assert!(v.editor.selection.is_none(), "{name}");
                    })
                    .unwrap();
            });
        }
    }
}

mod slash_apply;
pub(super) use slash_apply::{build_mention_chip_delta, build_reference_chips_delta};

pub(super) use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, TextAlign as BlockAlign},
    schema::ListType,
    session::{PageDocSession, SelectionSnapshot},
};
pub(super) use ui::{Context, Window};
pub(super) use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

pub(super) use crate::{
    PlaygroundView,
    block_flow::FlowKind,
    editor_session::{DocPoint, DocumentSelection},
};

pub(super) use super::*;

pub(super) fn is_inline_latex_at(page: &PageDocSession, block_id: &str, utf16_offset: u64) -> bool {
    let Ok((rich, _)) = page.read_editable_text(block_id) else {
        return false;
    };
    let mut pos = 0u64;
    for op in &rich.delta {
        match op {
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                format,
            } => {
                let len = s.encode_utf16().count() as u64;
                if utf16_offset >= pos && utf16_offset < pos + len {
                    return s.encode_utf16().nth((utf16_offset - pos) as usize) == Some(' ' as u16)
                        && format.as_ref().is_some_and(|f| f.contains_key("latex"));
                }
                pos += len;
            }
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(v),
                ..
            } => {
                pos += v.len() as u64;
            }
            _ => {}
        }
    }
    false
}

impl PlaygroundView {
    /// Snapshot of the editor's selection for the undo entry an edit creates.
    pub(crate) fn selection_snapshot(&self) -> Option<SelectionSnapshot> {
        self.editor.selection.as_ref()?.snapshot(self.page()?).ok()
    }
    fn is_doc_edit_write_blocked(&self, edit: &DocEdit) -> bool {
        if self.active_mode_readonly() {
            return true;
        }
        match edit {
            DocEdit::SetCardAlias { block_id, .. }
            | DocEdit::Bookmark { block_id, .. }
            | DocEdit::SetCalloutIcon { block_id, .. }
            | DocEdit::InsertParagraphBelow { block_id }
            | DocEdit::SetProp { block_id, .. } => self.is_block_locked_in_subtree(block_id),
            DocEdit::Slash {
                block_id, command, ..
            } => *command != SlashCommand::Copy && self.is_block_locked_in_subtree(block_id),
            DocEdit::Equation { target, .. } => self.is_block_locked_in_subtree(target.block_id()),
            DocEdit::SetReferenceAlias { anchor, .. } => self
                .find_inline(anchor)
                .is_some_and(|found| self.is_block_locked_in_subtree(&found.block_id)),
            DocEdit::ReorderMany {
                parent_id,
                child_ids,
                ..
            } => {
                let Some(snap) = self.snapshot.as_deref() else {
                    return false;
                };
                let index = crate::editor_session::SnapshotLockIndex::new(snap);
                index.is_block_locked(parent_id)
                    || child_ids.iter().any(|id| {
                        index.is_block_locked(id)
                            || snap.block(id).is_some_and(|node| {
                                crate::editor_session::any_locked_in_subtree(node, &index)
                            })
                    })
            }
            DocEdit::CreateLinkedDoc { source, .. } => {
                let Some(snap) = self.snapshot.as_deref() else {
                    return false;
                };
                let index = crate::editor_session::SnapshotLockIndex::new(snap);
                match source {
                    LinkedDocSource::Blocks(ids) | LinkedDocSource::Elements(ids) => {
                        ids.iter().any(|id| {
                            index.is_block_locked(id)
                                || snap.block(id).is_some_and(|node| {
                                    crate::editor_session::any_locked_in_subtree(node, &index)
                                })
                        })
                    }
                    LinkedDocSource::Note(id) => {
                        index.is_block_locked(id)
                            || snap.block(id).is_some_and(|node| {
                                crate::editor_session::any_locked_in_subtree(node, &index)
                            })
                    }
                }
            }
            DocEdit::FormatMore(action) => {
                !matches!(
                    action,
                    FormatMoreAction::Copy
                        | FormatMoreAction::CopyMarkdown
                        | FormatMoreAction::CopyLink
                ) && self.is_active_selection_in_locked_subtree()
            }
            DocEdit::Mark(_)
            | DocEdit::TurnInto(_)
            | DocEdit::ColorMark { .. }
            | DocEdit::Align(_)
            | DocEdit::Link { .. }
            | DocEdit::InlineEquationFromSelection
            | DocEdit::CreateLinkedDocFromSelection
            | DocEdit::CreateTableFromSelection => self.is_active_selection_in_locked_subtree(),
        }
    }

    /// Carry out one overlay edit as a single undo step and publish it.
    pub(super) fn run_overlay_edit(
        &mut self,
        edit: DocEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        // A fold that only the local view state holds open closes there: the document
        // already has it collapsed, also on a read-only page.
        if let DocEdit::SetProp {
            block_id,
            key: "prop:collapsed",
            ..
        } = &edit
            && self.flow.local_expanded.remove(block_id)
        {
            let now_ms = self.now_ms(cx);
            self.overlays
                .collapse_chevron_motion(block_id.clone(), now_ms);
            self.page_fold_visibility_changed();
            cx.notify();
            return Ok(());
        }
        if self.is_doc_edit_write_blocked(&edit) {
            return Ok(());
        }
        if self.table_cell_overlay_edit(&edit, window, cx) {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        match edit {
            DocEdit::SetCardAlias {
                block_id,
                title,
                description,
            } => self.set_media_card_alias(&block_id, title, description, window, cx),
            DocEdit::Mark(key) => self.format_mark(key, window, cx),
            DocEdit::TurnInto(command) => self.run_format_turn_into(command, window, cx),
            DocEdit::ColorMark { key, value } => self.format_color_mark(key, value, window, cx),
            DocEdit::Align(align) => {
                if self.editor.selection.is_some() {
                    self.format_selection(Some(align), None, window, cx)
                } else {
                    self.align_block_selection(align, window, cx)
                }
            }
            DocEdit::Link {
                url,
                expected_prev_url,
                expected_prev_text,
                expected_page_text,
                display_text,
                ..
            } => self.apply_link_with_display_text(
                url,
                expected_prev_url,
                expected_prev_text,
                expected_page_text,
                display_text,
                window,
                cx,
            ),
            DocEdit::InlineEquationFromSelection => {
                self.run_inline_equation_from_selection(window, cx)
            }
            DocEdit::CreateLinkedDocFromSelection => {
                self.run_create_linked_doc_from_selection(window, cx)
            }
            DocEdit::CreateLinkedDoc { source, title } => {
                self.run_create_linked_doc(source, &title, window, cx)
            }
            DocEdit::CreateTableFromSelection => self.run_create_table_from_selection(window, cx),
            DocEdit::FormatMore(action) => self.run_format_more(action, window, cx),
            DocEdit::Equation { target, latex } => {
                self.equation_snapshot = None;
                match &target {
                    EquationTarget::Block { block_id } => {
                        let alive = self
                            .page_snapshot()
                            .and_then(|s| s.block(block_id))
                            .is_some_and(|b| b.flavour == "affine:latex");
                        if !alive {
                            return Ok(());
                        }
                    }
                    EquationTarget::Inline {
                        block_id,
                        utf16_offset,
                    } => {
                        if !self
                            .page()
                            .is_some_and(|p| is_inline_latex_at(p, block_id, *utf16_offset))
                        {
                            return Ok(());
                        }
                    }
                }
                let before = self.selection_snapshot();
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let (commit, dirty_block) = match &target {
                    EquationTarget::Block { block_id } => (
                        page.set_block_prop(
                            block_id,
                            "prop:latex",
                            SessionValue::Any(Any::String(latex)),
                            now,
                        )?,
                        None,
                    ),
                    EquationTarget::Inline {
                        block_id,
                        utf16_offset,
                    } => {
                        let c = page.format_text(
                            block_id,
                            "prop:text",
                            *utf16_offset,
                            1,
                            TextAttributes::from([("latex".to_string(), Any::String(latex))]),
                            now,
                        )?;
                        (c, Some(block_id.as_str()))
                    }
                };
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                page.stop_capturing()?;
                if let EquationTarget::Inline {
                    block_id,
                    utf16_offset,
                } = &target
                {
                    self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                        block_id,
                        utf16_offset + 1,
                    )));
                }
                self.editor.last_typing = None;
                self.did_edit(commit, dirty_block, window, cx);
                Ok(())
            }
            DocEdit::Slash {
                block_id,
                command,
                typed,
            } => self.run_slash_command(&block_id, command, typed, window, cx),
            DocEdit::Bookmark {
                block_id,
                url,
                remove_empty_block,
            } => self.insert_bookmark_after_block_with(
                &block_id,
                url,
                remove_empty_block,
                window,
                cx,
            ),
            DocEdit::SetCalloutIcon { block_id, value } => {
                if !matches!(
                    self.snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.block(&block_id))
                        .map(|block| &block.content),
                    Some(BlockContent::Callout { .. })
                ) {
                    return Ok(());
                }
                let before = self.selection_snapshot();
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let commit = page.set_block_prop(&block_id, "prop:icon", value, now)?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                page.stop_capturing()?;
                self.editor.last_typing = None;
                self.did_edit(commit, None, window, cx);
                self.editor.reveal = false;
                Ok(())
            }
            DocEdit::SetReferenceAlias { anchor, alias } => {
                let Some(found) = self.find_inline(&anchor) else {
                    return Ok(());
                };
                let utf16_offset = found.range().start as u64;
                let block_id = found.block_id;
                let Some(mut ref_obj) = found.reference else {
                    return Ok(());
                };
                match alias.filter(|t| !t.is_empty()) {
                    Some(title) => {
                        ref_obj.insert("title".to_string(), Any::String(title));
                    }
                    None => {
                        ref_obj.remove("title");
                    }
                }
                let prop_key = self.editable_prop_for_block(&block_id);
                let before = self.selection_snapshot();
                let page = self.page_mut()?;
                page.stop_capturing()?;
                let commit = page.format_text(
                    &block_id,
                    prop_key,
                    utf16_offset,
                    1,
                    TextAttributes::from([(
                        "reference".to_string(),
                        Any::Object(Box::new(ref_obj)),
                    )]),
                    now,
                )?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                page.stop_capturing()?;
                self.editor.last_typing = None;
                self.did_edit(commit, Some(&block_id), window, cx);
                Ok(())
            }
            DocEdit::ReorderMany {
                parent_id,
                child_ids,
                insert_index,
            } => self.run_reorder_many(&parent_id, child_ids, insert_index, window, cx),
            DocEdit::InsertParagraphBelow { block_id } => {
                self.insert_paragraph_below(&block_id, window, cx)
            }
            DocEdit::SetProp {
                block_id,
                key,
                value,
            } => {
                let before = self.selection_snapshot();
                let page = self.page_mut()?;
                // A block control is its own undo step, never merged into typing.
                page.stop_capturing()?;
                let commit = page.set_block_prop(&block_id, key, SessionValue::Any(value), now)?;
                if commit.is_some()
                    && let Some(before) = before
                {
                    page.set_undo_selection_snapshot(before)?;
                }
                page.stop_capturing()?;
                self.editor.last_typing = None;
                self.did_edit(commit, None, window, cx);
                // The page stays where it is; the caret may be far from the control.
                self.editor.reveal = false;
                Ok(())
            }
        }
    }
    /// Align the selected paragraph and list blocks, or set or clear the link of the
    /// selected text, in one undo step.
    pub(super) fn format_selection(
        &mut self,
        align: Option<BlockAlign>,
        link: Option<(Option<String>, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.is_editor_write_blocked() {
            return Ok(());
        }
        let Some(selection) = self.editor.selection.clone() else {
            return Ok(());
        };
        let Some(layout) = self.flow_layout() else {
            return Ok(());
        };
        let Some((start, end, a, b, _)) = selection.ordered(&layout) else {
            return Ok(());
        };
        // Alignment goes on every paragraph and list block the selection touches, empty
        // ones included; a link only where there is text to carry it (including `prop:title`
        // when opened from a title link's `Edit` capsule).
        let allow_title = link.is_some() && align.is_none();
        let mut blocks: Vec<String> = Vec::new();
        let mut ranges: Vec<(String, &'static str, u64, u64)> = Vec::new();
        for block in &layout.blocks[a..=b] {
            let valid = matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_))
                || (allow_title && matches!(block.body.kind, FlowKind::Title));
            if !valid {
                continue;
            }
            let id = block.block_id.clone();
            let prop_key = self.editable_prop_for_block(&id);
            let from = if id == start.block_id {
                start.offset()
            } else {
                0
            };
            let to = if id == end.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            if align.is_some() {
                blocks.push(id.clone());
            }
            if to > from {
                if let Some((_, Some(prev_url))) = &link {
                    let sub = self
                        .page()
                        .and_then(|p| p.read_editable_text(&id).ok())
                        .map(|(doc_text, _)| {
                            super::view_link_popup::matching_link_subranges(
                                &doc_text,
                                from as usize,
                                to as usize,
                                prev_url,
                            )
                        })
                        .unwrap_or_default();
                    for (s, e) in sub {
                        ranges.push((id.clone(), prop_key, s as u64, (e - s) as u64));
                    }
                } else {
                    ranges.push((id, prop_key, from, to - from));
                }
            }
        }
        if align.is_none() && ranges.is_empty() {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let before = selection.snapshot(page)?;
        let mut props = Vec::new();
        if let Some(align) = align {
            let value = SessionValue::Any(Any::String(align.as_str().to_string()));
            props.extend(
                blocks
                    .iter()
                    .map(|id| (id.as_str(), "prop:textAlign", value.clone())),
            );
        }
        let mut formats = Vec::new();
        if let Some((url, _)) = link {
            let value = url.map_or(Any::Null, Any::String);
            let attrs = TextAttributes::from([("link".to_string(), value)]);
            formats.extend(
                ranges
                    .iter()
                    .map(|(id, key, from, len)| (id.as_str(), *key, *from, *len, attrs.clone())),
            );
        }
        let commit = page.format_text_and_props(&props, &formats, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        // Children can inherit an alignment, so an alignment needs a new layout of the page.
        let dirty = (align.is_none())
            .then(|| crate::editor_session::single_format_block(&formats))
            .flatten();
        self.did_edit(commit, dirty, window, cx);
        Ok(())
    }
    /// Record a CRDT relative snapshot for an open inline equation target so remote
    /// insertions/deletions before it keep the popover anchored and write-safe.
    pub(crate) fn capture_equation_snapshot(&mut self) {
        self.equation_snapshot = match self.overlays.equation_editor().map(|e| &e.target) {
            Some(EquationTarget::Inline {
                block_id,
                utf16_offset,
            }) => self.page().and_then(|page| {
                page.capture_selection_snapshot(block_id, *utf16_offset, block_id, *utf16_offset)
                    .ok()
            }),
            _ => None,
        };
    }

    /// Re-resolve the active equation editor target after a remote document update.
    /// Closes the editor cleanly if the target block or inline equation was deleted.
    pub(crate) fn sync_equation_target(&mut self) {
        let Some(target) = self.overlays.equation_editor().map(|e| e.target.clone()) else {
            self.equation_snapshot = None;
            return;
        };
        match target {
            EquationTarget::Block { block_id } => {
                let alive = self
                    .page_snapshot()
                    .and_then(|s| s.block(&block_id))
                    .is_some_and(|b| b.flavour == "affine:latex");
                if !alive {
                    self.overlays.close_equation_editor();
                    self.equation_snapshot = None;
                }
            }
            EquationTarget::Inline { block_id, .. } => {
                let resolved = self.equation_snapshot.as_ref().and_then(|snap| {
                    let page = self.page()?;
                    let [(offset, true), _] = super::view_link_popup::find_characters(page, snap)?
                    else {
                        return None;
                    };
                    (snap.anchor_block_id == block_id
                        && is_inline_latex_at(page, &block_id, offset))
                    .then_some(offset)
                });
                if let Some(new_offset) = resolved {
                    if let Some(editor) = self.overlays.equation_editor_mut()
                        && let EquationTarget::Inline { utf16_offset, .. } = &mut editor.target
                    {
                        *utf16_offset = new_offset;
                    }
                } else {
                    self.overlays.close_equation_editor();
                    self.equation_snapshot = None;
                }
            }
        }
    }
}

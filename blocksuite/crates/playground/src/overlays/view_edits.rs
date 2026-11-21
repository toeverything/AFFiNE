use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, TextAlign as BlockAlign},
    schema::{BlockSpec, ListType, ParagraphType},
    session::{PageDocSession, SelectionSnapshot},
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    block_flow::FlowKind,
    editor_session::{DocPoint, DocumentSelection},
};

use super::*;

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
    /// Carry out one overlay edit as a single undo step and publish it.
    pub(super) fn run_overlay_edit(
        &mut self,
        edit: DocEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if (self.mode == crate::PlaygroundMode::Page && self.page_readonly)
            || (self.mode == crate::PlaygroundMode::Edgeless && self.edgeless_readonly)
        {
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
            DocEdit::TurnInto(command)
                if matches!(command, SlashCommand::Equation | SlashCommand::Callout) =>
            {
                let ids = self.format_selection_block_ids();
                self.run_equation_or_callout_conversion(&ids, command, window, cx)
            }
            DocEdit::TurnInto(command) => {
                let Some(block_id) = self
                    .editor
                    .selection
                    .as_ref()
                    .map(|sel| sel.focus.block_id.clone())
                    .or_else(|| self.editor.block_selection.first().cloned())
                else {
                    return Ok(());
                };
                self.run_slash_command(&block_id, command, false, window, cx)
            }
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
                display_text,
                ..
            } => self.apply_link_with_display_text(
                url,
                expected_prev_url,
                expected_prev_text,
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
            DocEdit::SetCalloutIcon { block_id, unicode } => {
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
                let commit = page.set_block_prop(
                    &block_id,
                    "prop:icon",
                    blocksuite_playground_doc::schema::callout_icon_value(&unicode),
                    now,
                )?;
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
            DocEdit::SetReferenceAlias {
                block_id,
                utf16_offset,
                page_id,
                alias,
            } => {
                let Some(mut ref_obj) = self
                    .page()
                    .and_then(|p| p.read_editable_text(&block_id).ok())
                    .and_then(|(doc_text, _)| {
                        super::view_link_popup::reference_object_at(
                            &doc_text,
                            utf16_offset,
                            &page_id,
                        )
                    })
                else {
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
                    utf16_offset as u64,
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
        let commit = page.structural_edit(now, |page| {
            if let Some(align) = align {
                for id in &blocks {
                    page.set_block_prop(
                        id,
                        "prop:textAlign",
                        SessionValue::Any(Any::String(align.as_str().to_string())),
                        now,
                    )?;
                }
            }
            if let Some((url, _)) = &link {
                for (id, prop_key, from, len) in &ranges {
                    let value = url.clone().map_or(Any::Null, Any::String);
                    page.format_text(
                        id,
                        prop_key,
                        *from,
                        *len,
                        TextAttributes::from([("link".to_string(), value)]),
                        now,
                    )?;
                }
            }
            Ok(())
        })?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(())
    }
    /// Run a slash menu command on a block in one undo step, the way BlockSuite's menu
    /// does.
    ///
    /// A command typed into the block (`typed`) goes first: the `/` and the filter behind
    /// it are removed, and nothing at all happens when [`Self::typed_slash`] no longer
    /// finds them. A paragraph type, a list type or code then converts the block, with
    /// whatever text it has left, in place within a flavour and as a fresh block across
    /// flavours. A divider goes right below the block, followed by an empty paragraph to
    /// type in when the block was the last of its parent.
    pub(crate) fn run_slash_command(
        &mut self,
        block_id: &str,
        command: SlashCommand,
        typed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let (parent, slot) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, block_id))
            .ok_or_else(|| DocError::BlockNotFound(block_id.to_string()))?;
        let node = &parent.children[slot];
        let parent_id = parent.id.as_str();

        let trigger = self.editor.slash_trigger.take();
        let strip = if typed {
            let found = trigger
                .filter(|(trigger, _)| trigger == block_id)
                .and_then(|(_, position)| self.typed_slash(block_id, &position));
            // The typed command is gone or was changed under the menu: leave the text alone.
            let Some((slash, caret, _)) = found else {
                return Ok(());
            };
            Some((slash, caret - slash))
        } else {
            None
        };
        // Where the caret ends up in the block's text: where the `/` was, or where it is.
        let offset = strip.map(|(slash, _)| slash).unwrap_or_else(|| {
            self.editor
                .selection
                .as_ref()
                .filter(|selection| selection.focus.block_id == block_id)
                .map_or(0, |selection| selection.focus.offset())
        });

        if command == SlashCommand::NewDoc {
            return self.run_new_doc_slash_command(block_id, offset, strip, window, cx);
        }
        if command == SlashCommand::LinkedDoc {
            return self.run_linked_doc_slash_command(block_id, offset, strip, window, cx);
        }
        if matches!(
            command,
            SlashCommand::Image
                | SlashCommand::Bookmark
                | SlashCommand::Attachment
                | SlashCommand::Pdf
        ) {
            return self.run_media_slash_command(block_id, node, command, strip, window, cx);
        }
        if matches!(
            command,
            SlashCommand::Table | SlashCommand::Equation | SlashCommand::Database
        ) {
            return self.run_block_insert_slash_command(
                block_id, parent_id, slot, node, command, strip, window, cx,
            );
        }
        let fresh = self.fresh_block_id();
        let trailing = self.fresh_block_id();
        let text_block = |node: &BlockNode| {
            matches!(
                node.flavour.as_str(),
                "affine:paragraph" | "affine:list" | "affine:code"
            )
        };
        let plan = if command == SlashCommand::Divider {
            match parent.children.get(slot + 1) {
                None => SlashPlan::Divider {
                    trailing: true,
                    caret: DocPoint::new(&trailing, 0),
                },
                Some(next) => SlashPlan::Divider {
                    trailing: false,
                    caret: if text_block(next) || next.flavour == "affine:code" {
                        DocPoint::new(&next.id, 0)
                    } else {
                        DocPoint::new(block_id, offset)
                    },
                },
            }
        } else if text_block(node) {
            let same = command.block_spec().flavour() == node.flavour;
            SlashPlan::Convert {
                caret: DocPoint::new(if same { block_id } else { &fresh }, offset),
            }
        } else {
            // A block without text to carry over keeps what it is; the new block goes
            // below it.
            SlashPlan::Insert {
                caret: DocPoint::new(&fresh, 0),
            }
        };
        let numbered = matches!(command, SlashCommand::List(ListType::Numbered));
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            if let Some((slash, len)) = strip {
                page.remove_text(block_id, "prop:text", slash, len, now)?;
            }
            match &plan {
                SlashPlan::Convert { .. } => {
                    page.convert_block_flavour(block_id, &fresh, command.block_spec(), now)?;
                }
                SlashPlan::Insert { .. } => {
                    page.add_block(
                        &fresh,
                        command.block_spec(),
                        Some(parent_id),
                        Some(slot as u64 + 1),
                        now,
                    )?;
                    if numbered {
                        page.correct_numbered_order_from(parent_id, slot + 1, 1)?;
                    }
                }
                SlashPlan::Divider { trailing: last, .. } => {
                    page.add_block(
                        &fresh,
                        BlockSpec::Divider,
                        Some(parent_id),
                        Some(slot as u64 + 1),
                        now,
                    )?;
                    if *last {
                        page.add_block(
                            &trailing,
                            SlashCommand::Paragraph(ParagraphType::Text).block_spec(),
                            Some(parent_id),
                            Some(slot as u64 + 2),
                            now,
                        )?;
                    }
                }
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        let (SlashPlan::Convert { caret }
        | SlashPlan::Insert { caret }
        | SlashPlan::Divider { caret, .. }) = plan;
        self.editor.selection = Some(DocumentSelection::caret(caret));
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(())
    }
    /// Creates a new empty document and inserts a standard BlockSuite `LinkedPage` inline
    /// reference chip at `offset`, deleting only the typed `/query` (`strip`) and keeping
    /// surrounding text intact, in a single undoable step.
    pub(super) fn run_new_doc_slash_command(
        &mut self,
        block_id: &str,
        offset: u64,
        strip: Option<(u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let summary = self
            .doc_directory_mut()
            .create_linked_doc("Untitled", crate::directory::EditorDocMode::Page, None)
            .map_err(|err| DocError::InvalidState(err.to_string()))?;
        let now = self.now_ms(cx) as u64;
        self.ensure_workspace_page_and_broadcast(&summary, now)
            .map_err(|err| DocError::InvalidState(err.to_string()))?;
        let delete_len = strip.map_or(0, |(_, len)| len);
        self.insert_inline_reference_chip(
            block_id,
            offset,
            delete_len,
            summary.id.as_str(),
            window,
            cx,
        )
    }
    /// Replaces any typed `/query` with `@` at `offset` in a single undoable step and opens
    /// the `@` linked-document picker at the caret.
    pub(super) fn run_linked_doc_slash_command(
        &mut self,
        block_id: &str,
        offset: u64,
        strip: Option<(u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let delete_len = strip.map_or(0, |(_, len)| len);
        let mut delta = Vec::new();
        if offset > 0 {
            delta.push(y_octo::TextDeltaOp::Retain {
                retain: offset,
                format: None,
            });
        }
        if delete_len > 0 {
            delta.push(y_octo::TextDeltaOp::Delete { delete: delete_len });
        }
        delta.push(y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text("@".into()),
            format: None,
        });
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.apply_text_delta(block_id, "prop:text", &delta, now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
            block_id,
            offset + 1,
        )));
        self.editor.last_typing = None;
        self.did_edit(commit, Some(block_id), window, cx);
        self.open_typed_linked_doc_menu(block_id.to_string(), offset, cx);
        Ok(())
    }

    /// Inserts a standard BlockSuite `LinkedPage` inline reference chip (single space with
    /// `reference: { type: "LinkedPage", pageId }`) into `block_id` at UTF-16 `offset`,
    /// optionally deleting `delete_len` UTF-16 code units first, as one undo step.
    pub(crate) fn insert_inline_reference_chip(
        &mut self,
        block_id: &str,
        offset: u64,
        delete_len: u64,
        doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let attrs = TextAttributes::from([(
            "reference".to_string(),
            Any::Object(Box::new(
                [
                    ("type".to_string(), Any::String("LinkedPage".to_string())),
                    ("pageId".to_string(), Any::String(doc_id.to_string())),
                ]
                .into_iter()
                .collect(),
            )),
        )]);
        let mut delta = Vec::new();
        if offset > 0 {
            delta.push(y_octo::TextDeltaOp::Retain {
                retain: offset,
                format: None,
            });
        }
        if delete_len > 0 {
            delta.push(y_octo::TextDeltaOp::Delete { delete: delete_len });
        }
        delta.push(y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(" ".into()),
            format: Some(attrs),
        });
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.apply_text_delta(block_id, "prop:text", &delta, now)?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
            block_id,
            offset + 1,
        )));
        self.editor.last_typing = None;
        self.did_edit(commit, Some(block_id), window, cx);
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
                    let r = page.resolve_selection_snapshot(snap).ok().flatten()?;
                    (r.anchor.0 == block_id
                        && r.focus == r.anchor
                        && is_inline_latex_at(page, &block_id, r.anchor.1)
                        && page
                            .capture_selection_snapshot(
                                &block_id, r.anchor.1, &block_id, r.anchor.1,
                            )
                            .ok()
                            .as_ref()
                            == Some(snap))
                    .then_some(r.anchor.1)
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

#[derive(Clone)]
enum SlashPlan {
    Convert { caret: DocPoint },
    Insert { caret: DocPoint },
    Divider { trailing: bool, caret: DocPoint },
}

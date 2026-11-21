use super::*;

impl PlaygroundView {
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

        let strip = if typed {
            // The typed command is gone or was changed under the menu: leave the text alone.
            let Some(strip) = self.take_typed_slash_strip(block_id, window) else {
                return Ok(());
            };
            Some(strip)
        } else {
            self.editor.slash_trigger = None;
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
        let commit = if strip.is_none() && matches!(plan, SlashPlan::Convert { .. }) {
            page.convert_block_flavour(block_id, &fresh, command.block_spec(), now)?
        } else {
            page.structural_edit(now, |page| {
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
            })?
        };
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
        drop(snapshot);
        self.did_edit(commit, None, window, cx);
        Ok(())
    }
    /// Creates a new empty document and inserts a standard BlockSuite `LinkedPage` inline
    /// reference chip at `offset`, deleting only the typed `/query` (`strip`) and keeping
    /// surrounding text intact, in a single undoable step.
    pub(in crate::overlays) fn run_new_doc_slash_command(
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
    pub(in crate::overlays) fn run_linked_doc_slash_command(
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
        self.insert_inline_reference_chips(block_id, offset, delete_len, &[doc_id], window, cx)
    }

    pub(crate) fn insert_inline_reference_chips(
        &mut self,
        block_id: &str,
        offset: u64,
        delete_len: u64,
        doc_ids: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if doc_ids.is_empty() {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let (delta, inserted_u16) = build_reference_chips_delta(offset, delete_len, doc_ids);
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
            offset + inserted_u16,
        )));
        self.editor.last_typing = None;
        self.did_edit(commit, Some(block_id), window, cx);
        Ok(())
    }

    /// Inserts a standard BlockSuite inline `@mention` chip (single space with
    /// `mention: { member }`) into `block_id` at UTF-16 `offset`, optionally deleting
    /// `delete_len` UTF-16 code units first, as one undo step.
    pub(crate) fn insert_inline_mention_chip(
        &mut self,
        block_id: &str,
        offset: u64,
        delete_len: u64,
        member_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if member_id.is_empty() {
            return Ok(false);
        }
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let (delta, inserted_u16) = build_mention_chip_delta(offset, delete_len, member_id);
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let Some(commit) = page.apply_text_delta(block_id, "prop:text", &delta, now)? else {
            return Ok(false);
        };
        if let Some(before) = before {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
            block_id,
            offset + inserted_u16,
        )));
        self.editor.last_typing = None;
        self.did_edit(Some(commit), Some(block_id), window, cx);
        Ok(true)
    }
}

pub(crate) fn build_mention_chip_delta(
    offset: u64,
    delete_len: u64,
    member_id: &str,
) -> (Vec<y_octo::TextDeltaOp>, u64) {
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
    let attrs = y_octo::TextAttributes::from([(
        "mention".to_string(),
        y_octo::Any::Object(Box::new(
            [(
                "member".to_string(),
                y_octo::Any::String(member_id.to_string()),
            )]
            .into_iter()
            .collect(),
        )),
    )]);
    delta.push(y_octo::TextDeltaOp::Insert {
        insert: y_octo::TextInsert::Text(" ".into()),
        format: Some(attrs),
    });
    (delta, 1)
}

pub(crate) fn build_reference_chips_delta(
    offset: u64,
    delete_len: u64,
    doc_ids: &[&str],
) -> (Vec<y_octo::TextDeltaOp>, u64) {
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
    let mut inserted_u16 = 0u64;
    for (idx, doc_id) in doc_ids.iter().enumerate() {
        if idx > 0 {
            delta.push(y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: None,
            });
            inserted_u16 += 1;
        }
        let attrs = y_octo::TextAttributes::from([(
            "reference".to_string(),
            y_octo::Any::Object(Box::new(
                [
                    (
                        "type".to_string(),
                        y_octo::Any::String("LinkedPage".to_string()),
                    ),
                    (
                        "pageId".to_string(),
                        y_octo::Any::String((*doc_id).to_string()),
                    ),
                ]
                .into_iter()
                .collect(),
            )),
        )]);
        delta.push(y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(" ".into()),
            format: Some(attrs),
        });
        inserted_u16 += 1;
    }
    (delta, inserted_u16)
}

#[derive(Clone)]
enum SlashPlan {
    Convert { caret: DocPoint },
    Insert { caret: DocPoint },
    Divider { trailing: bool, caret: DocPoint },
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ui::EntityInputHandler;

    use super::*;
    use crate::overlays::view_slash_blocks::ime_menu_tests::{
        children, node, open_doc, plain, select, with,
    };

    const HEADING: SlashCommand = SlashCommand::Paragraph(ParagraphType::H2);

    fn clear_history(page: &mut PageDocSession) {
        let stack = page.undo_stack_id();
        page.inner_mut()
            .clear_stack_history(stack, true, true)
            .unwrap();
        assert!(page.encode_update_v1().unwrap().len() < 2 * 1024 * 1024);
        assert!(!page.has_validation_shadow());
    }

    #[test]
    fn single_block_turn_into_heading_reuses_snapshot_and_restores_reverse_selection() {
        let session = open_doc(&[("p", "Text", None)], clear_history);
        let before = DocumentSelection {
            anchor: DocPoint::new("p", 4),
            focus: DocPoint::new("p", 1),
        };
        select(&session, ("p", 4), ("p", 1));
        with(&session, |view, window, cx| {
            let snapshot = Arc::as_ptr(view.snapshot.as_ref().unwrap());
            view.run_format_turn_into(HEADING, window, cx).unwrap();
            assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), snapshot);
            assert!(!view.page().unwrap().has_validation_shadow());
        });
        assert_eq!(children(&session, "n"), ["p"]);
        assert!(matches!(
            node(&session, "p").unwrap().content,
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                ..
            }
        ));
        session.undo();
        assert!(matches!(
            node(&session, "p").unwrap().content,
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                ..
            }
        ));
        session.view(|view, _| assert_eq!(view.document_selection(), Some(&before)));
        with(&session, |view, window, cx| {
            view.history(true, window, cx).unwrap()
        });
        assert!(matches!(
            node(&session, "p").unwrap().content,
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                ..
            }
        ));
    }

    #[test]
    fn single_block_turn_into_same_heading_preserves_typing_history_boundary() {
        let session = open_doc(&[], |page| {
            page.add_block("p", HEADING.block_spec(), Some("n"), None, 3)
                .unwrap();
            clear_history(page);
        });
        select(&session, ("p", 0), ("p", 0));
        with(&session, |view, window, cx| {
            let now = view.now_ms(cx) as u64;
            view.replace_text_in_range(None, "a", window, cx);
            let before = view.page().unwrap().encode_state_vector_v1().unwrap();
            view.run_format_turn_into(HEADING, window, cx).unwrap();
            let page = view.page().unwrap();
            assert!(!page.has_validation_shadow());
            assert_eq!(page.encode_state_vector_v1().unwrap(), before);
            view.replace_text_in_range(None, "b", window, cx);
            assert_eq!(view.now_ms(cx) as u64, now);
        });
        assert_eq!(plain(&session, "p").as_deref(), Some("ab"));
        for (text, offset) in [("a", 1), ("", 0)] {
            session.undo();
            assert_eq!(plain(&session, "p").as_deref(), Some(text));
            session.view(|view, _| {
                assert_eq!(
                    view.document_selection(),
                    Some(&DocumentSelection::caret(DocPoint::new("p", offset)))
                );
            });
        }
        session.view(|view, _| assert!(!view.page().unwrap().can_undo()));
    }

    #[test]
    fn single_block_turn_into_lists_replaces_id_and_validates_numbering() {
        for (kind, expected_order, expected_index) in [
            (ListType::Bulleted, None, None),
            (ListType::Numbered, Some(1), Some(1)),
        ] {
            let session = open_doc(&[("p", "Text", None)], clear_history);
            select(&session, ("p", 4), ("p", 1));
            with(&session, |view, window, cx| {
                view.run_format_turn_into(SlashCommand::List(kind), window, cx)
                    .unwrap();
                assert!(view.page().unwrap().has_validation_shadow(), "{kind:?}");
            });
            let ids = children(&session, "n");
            let [id] = ids.as_slice() else {
                panic!("expected one converted block, got {ids:?}");
            };
            assert_ne!(id, "p");
            assert!(matches!(
                node(&session, id).unwrap().content,
                BlockContent::List { kind: actual, order, numbered_index, .. }
                    if (actual, order, numbered_index) == (kind, expected_order, expected_index)
            ));
            assert_eq!(plain(&session, id).as_deref(), Some("Text"));
            session.undo();
            assert_eq!(children(&session, "n"), ["p"]);
        }
    }

    #[test]
    fn typed_slash_heading_validates_and_undo_restores_prefix_and_type() {
        let session = open_doc(&[("p", "Text", None)], clear_history);
        select(&session, ("p", 0), ("p", 0));
        with(&session, |view, window, cx| {
            view.replace_text_in_range(None, "/h2", window, cx);
            assert!(!view.page().unwrap().has_validation_shadow());
            view.run_slash_command("p", HEADING, true, window, cx)
                .unwrap();
            assert!(view.page().unwrap().has_validation_shadow());
        });
        assert_eq!(plain(&session, "p").as_deref(), Some("Text"));
        assert!(matches!(
            node(&session, "p").unwrap().content,
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                ..
            }
        ));
        session.undo();
        assert_eq!(plain(&session, "p").as_deref(), Some("/h2Text"));
        assert!(matches!(
            node(&session, "p").unwrap().content,
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                ..
            }
        ));
    }
}

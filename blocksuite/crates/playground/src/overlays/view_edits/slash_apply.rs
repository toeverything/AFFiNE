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
        if self.is_block_write_blocked(block_id) {
            return Ok(());
        }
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
        let spec = command.block_spec();
        let splice = if matches!(plan, SlashPlan::Convert { .. }) {
            self.paragraph_kind_splice_candidate(&snapshot, &spec, || Some((parent, slot)))
        } else {
            None
        };
        let divider_splice = if let SlashPlan::Divider { trailing: last, .. } = &plan {
            let inserted_ids = if *last {
                vec![fresh.clone(), trailing.clone()]
            } else {
                vec![fresh.clone()]
            };
            self.divider_splice_candidate(&snapshot, parent, slot, false, inserted_ids)
        } else {
            None
        };
        let numbered = matches!(command, SlashCommand::List(ListType::Numbered));
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = match &plan {
            SlashPlan::Convert { .. } => match strip {
                Some(range) => {
                    page.remove_text_and_convert_block(block_id, range, &fresh, spec, now)?
                }
                None => page.convert_block_flavour(block_id, &fresh, spec, now)?,
            },
            SlashPlan::Insert { .. } => page.structural_edit(now, |page| {
                if let Some((slash, len)) = strip {
                    page.remove_text(block_id, "prop:text", slash, len, now)?;
                }
                let at = slot as u64 + 1;
                page.add_block(&fresh, spec, Some(parent_id), Some(at), now)?;
                if numbered {
                    page.correct_numbered_order_from(parent_id, slot + 1, 1)?;
                }
                Ok(())
            })?,
            SlashPlan::Divider { trailing: last, .. } => page.insert_divider_after(
                block_id,
                (parent_id, slot),
                strip,
                &fresh,
                last.then_some(trailing.as_str()),
                now,
            )?,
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
        let committed = commit.is_some();
        drop(snapshot);
        self.did_edit(commit, None, window, cx);
        self.arm_paragraph_kind_splice(splice, committed);
        self.arm_divider_splice(divider_splice, committed);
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

    use blocksuite_playground_doc::schema::ParagraphType;
    use ui::EntityInputHandler;

    use super::*;
    use crate::{
        layout_splice::FlowSpliceOp,
        overlays::{
            tests::Session,
            view_slash_blocks::ime_menu_tests::{children, node, open_doc, plain, select, with},
        },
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

    fn type_command(session: &Session, offset: u64, command: &str) {
        select(session, ("p", offset), ("p", offset));
        with(session, |view, window, cx| {
            view.replace_text_in_range(None, "/", window, cx);
            view.replace_text_in_range(None, command, window, cx);
            assert!(!view.page().unwrap().has_validation_shadow());
        });
        session.settle();
    }

    #[test]
    fn typed_slash_heading_splices_the_layout_and_undo_restores_the_command() {
        for (text, offset, typed) in [("Text", 0, "/h2Text"), ("🦀a尾", 3, "🦀a/h2尾")] {
            let session = open_doc(
                &[
                    ("before", "Before", None),
                    ("p", text, None),
                    ("after", "After", None),
                ],
                |_| {},
            );
            type_command(&session, offset, "h2");
            assert_eq!(plain(&session, "p").as_deref(), Some(typed));
            let check = |kind, text: &str, caret| {
                assert_eq!(plain(&session, "p").as_deref(), Some(text));
                assert!(matches!(
                    node(&session, "p").unwrap().content,
                    BlockContent::Paragraph { kind: actual, .. } if actual == kind
                ));
                session.view(|view, _| {
                    assert_eq!(
                        view.document_selection(),
                        Some(&DocumentSelection::caret(DocPoint::new("p", caret)))
                    );
                });
            };
            with(&session, |view, window, cx| {
                let blocks = view.layout.as_ref().unwrap().1.blocks.as_ptr();
                view.run_slash_command("p", HEADING, true, window, cx)
                    .unwrap();
                assert!(!view.page().unwrap().has_validation_shadow());
                assert!(matches!(
                    view.pending_flow_splice.as_ref().map(|hint| &hint.op),
                    Some(FlowSpliceOp::ParagraphKind { parent_id, slot: 1, block_id })
                        if parent_id == "n" && block_id == "p"
                ));
                let width = view
                    .current_page_geometry(f32::from(window.viewport_size().width))
                    .column_width;
                let layout = view.ensure_layout(width, window).unwrap();
                assert_eq!(layout.stats.laid_out, 1);
                assert_eq!(layout.blocks.as_ptr(), blocks);
            });
            check(ParagraphType::H2, text, offset);

            let capture = || {
                with(&session, |view, window, _| {
                    let layout = &view.layout.as_ref().unwrap().1;
                    let geometry: Vec<_> = layout
                        .blocks
                        .iter()
                        .map(|b| (b.block_id.clone(), b.x, b.y, b.body.width, b.body.height))
                        .collect();
                    let image = window.render_to_image().unwrap();
                    (layout.stats.laid_out, layout.height, geometry, image)
                })
            };
            session.settle();
            let (_, height, geometry, image) = capture();
            with(&session, |view, _, cx| {
                view.layout = None;
                view.flow = crate::block_flow::BlockFlow::new();
                cx.notify();
            });
            session.frame();
            let (laid_out, cold_height, cold_geometry, cold_image) = capture();
            assert_eq!(laid_out, cold_geometry.len());
            assert_eq!((height, geometry), (cold_height, cold_geometry));
            assert!(
                image == cold_image,
                "{text}: the cold layout has equal pixels"
            );

            session.undo();
            check(ParagraphType::Text, typed, offset + 3);
            with(&session, |view, window, cx| {
                view.history(true, window, cx).unwrap();
            });
            check(ParagraphType::H2, text, offset);
        }
    }

    #[test]
    fn typed_slash_divider_places_the_caret_and_restores_history_without_validation() {
        for last in [false, true] {
            let blocks = if last {
                [("other", "Other", None), ("p", "🦀a尾", None)]
            } else {
                [("p", "🦀a尾", None), ("other", "Other", None)]
            };
            let session = open_doc(&blocks, |_| {});
            type_command(&session, 3, "divider");
            let before = children(&session, "n");
            with(&session, |view, window, cx| {
                view.run_slash_command("p", SlashCommand::Divider, true, window, cx)
                    .unwrap();
                assert!(!view.page().unwrap().has_validation_shadow());
            });
            let after = children(&session, "n");
            let caret = if last {
                let [other, p, divider, trailing] = after.as_slice() else {
                    panic!("expected a divider and a paragraph, got {after:?}");
                };
                assert_eq!([other, p], ["other", "p"]);
                assert_ne!(divider, trailing);
                assert_eq!(plain(&session, trailing).as_deref(), Some(""));
                trailing
            } else {
                let [p, _, other] = after.as_slice() else {
                    panic!("expected one divider, got {after:?}");
                };
                assert_eq!([p, other], ["p", "other"]);
                other
            };
            let divider = &after[if last { 2 } else { 1 }];
            let check_inserted = || {
                assert_eq!(children(&session, "n"), after);
                assert_eq!(plain(&session, "p").as_deref(), Some("🦀a尾"));
                assert!(matches!(
                    node(&session, divider).unwrap().content,
                    BlockContent::Divider
                ));
            };
            check_inserted();
            session.view(|view, _| {
                assert_eq!(
                    view.document_selection(),
                    Some(&DocumentSelection::caret(DocPoint::new(caret, 0)))
                );
            });

            session.undo();
            assert_eq!(children(&session, "n"), before);
            assert_eq!(plain(&session, "p").as_deref(), Some("🦀a/divider尾"));
            session.view(|view, _| {
                assert_eq!(
                    view.document_selection(),
                    Some(&DocumentSelection::caret(DocPoint::new("p", 11)))
                );
            });
            with(&session, |view, window, cx| {
                view.history(true, window, cx).unwrap();
            });
            check_inserted();
        }
    }
}

use y_octo::{Any, SessionReadValue, SessionValue};

use crate::{
    DocError, DocResult,
    schema::{BlockSpec, ListType},
};

#[cfg(test)]
use super::{HistoryGroupId, ResolvedSelection};
use super::{PageCommit, PageDocSession, block_target, child_values, children_target};

enum DirectConvert {
    Committed(PageCommit),
    Fallback,
}

impl PageDocSession {
    pub fn convert_block_flavour(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.convert_with_initial_order(id, replacement_id, spec, 1, now_ms)
    }

    /// A typed numbered prefix supplies its starting order when no numbered sibling precedes it.
    pub fn convert_markdown_block(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let initial = match &spec {
            BlockSpec::List { order: Some(n), .. } => *n,
            _ => 1,
        };
        self.convert_with_initial_order(id, replacement_id, spec, initial, now_ms)
    }

    fn verify_mounted_in_clean_topology(&self, id: &str) -> DocResult<bool> {
        if let Some(graph) = self.clean_topology.borrow().as_ref() {
            if !graph.is_clean_single_parent() {
                return Ok(false);
            }
            graph.parent_slot(id)?;
            return Ok(true);
        }
        let graph = self.build_child_graph(true)?;
        if !graph.is_clean_single_parent() {
            return Ok(false);
        }
        let res = graph.parent_slot(id).map(|_| true);
        if self.session.tx_depth() == 0 {
            self.clean_topology.replace(Some(graph));
        }
        res
    }

    fn try_convert_same_flavour_type_direct(
        &mut self,
        id: &str,
        spec: &BlockSpec,
        now_ms: u64,
    ) -> DocResult<DirectConvert> {
        if self.session.tx_depth() > 0 || self.session.client_required() {
            return Ok(DirectConvert::Fallback);
        }
        let (target_flavour, target_type, check_list_defaults) = match spec {
            BlockSpec::Paragraph { paragraph_type, .. } => {
                ("affine:paragraph", paragraph_type.as_str(), false)
            }
            BlockSpec::List {
                list_type: list_type @ (ListType::Bulleted | ListType::Toggle),
                checked: false,
                order: None,
                ..
            } => ("affine:list", list_type.as_str(), true),
            _ => return Ok(DirectConvert::Fallback),
        };
        if self.block_flavour(id)? != target_flavour {
            return Ok(DirectConvert::Fallback);
        }
        let block = block_target(id);
        let current_type = self.session.get_map_value(&block, "prop:type")?;
        if check_list_defaults {
            if matches!(
                &current_type,
                Some(SessionReadValue::Any(Any::String(t)))
                    if t == "numbered" || t == "todo"
            ) {
                return Ok(DirectConvert::Fallback);
            }
            if self.session.get_map_value(&block, "prop:checked")?
                != Some(SessionReadValue::Any(Any::False))
                || self.session.get_map_value(&block, "prop:order")?
                    != Some(SessionReadValue::Any(Any::Null))
            {
                return Ok(DirectConvert::Fallback);
            }
        }
        if !self.verify_mounted_in_clean_topology(id)? {
            return Ok(DirectConvert::Fallback);
        }
        if current_type == Some(SessionReadValue::Any(Any::String(target_type.to_owned()))) {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(DirectConvert::Committed(None));
        }
        let commit = self.single_map_set_undo_step(
            None,
            id,
            &block,
            "prop:type".to_owned(),
            SessionValue::Any(Any::String(target_type.to_owned())),
            now_ms,
        )?;
        Ok(DirectConvert::Committed(commit))
    }

    fn convert_with_initial_order(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        initial: i32,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if let DirectConvert::Committed(commit) =
            self.try_convert_same_flavour_type_direct(id, &spec, now_ms)?
        {
            return Ok(commit);
        }
        let accepts_children = matches!(
            spec,
            BlockSpec::Paragraph { .. }
                | BlockSpec::List { .. }
                | BlockSpec::Callout { .. }
                | BlockSpec::Note { .. }
                | BlockSpec::Frame { .. }
                | BlockSpec::EdgelessText { .. }
                | BlockSpec::Page { .. }
        );
        let numbered = matches!(
            spec,
            BlockSpec::List {
                list_type: ListType::Numbered,
                ..
            }
        );
        let old_flavour = self.block_flavour(id)?;
        let same = old_flavour == spec.flavour();
        if !same
            && self
                .session
                .get_map_value(&self.blocks_target, replacement_id)?
                .is_some()
        {
            return Err(DocError::InvalidState(
                "replacement id must be fresh".into(),
            ));
        }
        let topology = if !same || numbered {
            Some(self.with_child_graph(true, |g| {
                let (old_children, _) = if same {
                    (Vec::new(), false)
                } else {
                    self.children_in(g, id)?
                };
                let (parent, slot) = g.parent_slot(id)?;
                Ok((old_children, parent.to_owned(), slot, g.had_dups(parent)))
            })?)
        } else {
            if self.session.tx_depth() > 0 || !self.verify_mounted_in_clean_topology(id)? {
                self.with_child_graph(true, |g| g.parent_slot(id).map(|_| ()))?;
            }
            None
        };
        self.structural_edit_keeping_graph(now_ms, move |page| {
            if same {
                for (key, value) in spec.into_yblock_entries(id) {
                    if matches!(
                        key.as_str(),
                        "prop:type" | "prop:checked" | "prop:order" | "prop:language"
                    ) && let SessionValue::Any(v) = &value
                        && page.session.get_map_value(&block_target(id), &key)?
                            != Some(SessionReadValue::Any(v.clone()))
                    {
                        page.session.map_set(&block_target(id), key, value)?;
                    }
                }
            } else {
                let (old_children, parent, slot, parent_had_dups) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing conversion topology".into()))?;
                let slot = *slot;
                let delta = if matches!(
                    spec,
                    BlockSpec::Paragraph { .. } | BlockSpec::List { .. } | BlockSpec::Code { .. }
                ) {
                    page.read_editable_text(id)?.0.delta
                } else {
                    Vec::new()
                };
                let align = page
                    .session
                    .get_map_value(&block_target(id), "prop:textAlign")?;
                if *parent_had_dups {
                    page.dedup_children_in_tx(parent)?;
                }
                page.add_block(replacement_id, spec, Some(parent), Some(slot), now_ms)?;
                if !delta.is_empty() {
                    page.apply_text_delta(replacement_id, "prop:text", &delta, now_ms)?;
                }
                if let Some(SessionReadValue::Any(value)) = align {
                    page.set_block_prop(
                        replacement_id,
                        "prop:textAlign",
                        SessionValue::Any(value),
                        now_ms,
                    )?;
                }
                page.session
                    .array_remove(&children_target(parent), slot + 1, 1)?;
                page.session.map_remove(&page.blocks_target, id)?;
                if !old_children.is_empty() {
                    if accepts_children {
                        page.session.array_push(
                            &children_target(replacement_id),
                            child_values(old_children),
                        )?;
                    } else {
                        page.session.array_insert(
                            &children_target(parent),
                            slot + 1,
                            child_values(old_children),
                        )?;
                    }
                }
                let (old, new) = ((slot as usize + 1, id), replacement_id);
                let children = (&old_children[..], accepts_children);
                page.update_tx_child_graph(|g| g.replace_block(parent, old, new, children));
            }
            if numbered {
                let (_, parent, slot, _) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing numbered topology".into()))?;
                page.correct_numbered_order_from(parent, *slot as usize, initial)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue};

    use super::{HistoryGroupId, PageDocSession, ResolvedSelection, children_target};
    use crate::{
        DocError, DocResult,
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
    };

    fn para(paragraph_type: ParagraphType, text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type,
            text: text.into(),
        }
    }

    fn list(list_type: ListType, text: &str, checked: bool, order: Option<i32>) -> BlockSpec {
        BlockSpec::List {
            list_type,
            text: text.into(),
            checked,
            order,
        }
    }

    fn seeded_page() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("convert-page", 1)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p1",
            para(ParagraphType::Text, "hello world"),
            Some("note"),
            None,
            1,
        )?;
        page.add_block(
            "l1",
            list(ListType::Bulleted, "item one", false, None),
            Some("note"),
            None,
            1,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        Ok(page)
    }

    fn assert_matches_cold_read(page: &PageDocSession) -> DocResult {
        let live = page.read_page_snapshot()?;
        let bytes = page.encode_update_v1()?;
        let mut cold = PageDocSession::new("convert-page", 99)?;
        cold.apply_remote_update_v1(&bytes)?;
        assert_eq!(live, cold.read_page_snapshot()?);
        Ok(())
    }

    #[test]
    fn direct_same_flavour_paragraph_and_list_preserves_shadow_topology_and_undo() -> DocResult {
        let mut page = seeded_page()?;
        let cases: &[(&str, BlockSpec, &str)] = &[
            ("p1", para(ParagraphType::H2, ""), "h2"),
            ("p1", para(ParagraphType::Quote, ""), "quote"),
            ("p1", para(ParagraphType::Text, ""), "text"),
            ("l1", list(ListType::Toggle, "", false, None), "toggle"),
            ("l1", list(ListType::Bulleted, "", false, None), "bulleted"),
        ];

        for (step, (id, spec, expected_type)) in cases.iter().enumerate() {
            let now = 100 + step as u64 * 10;
            let sel = page.capture_selection_snapshot(id, 1, id, 4)?;
            let commit = page.convert_block_flavour(id, id, spec.clone(), now)?;
            assert!(commit.is_some(), "step {step} should commit");
            assert!(
                !page.has_validation_shadow(),
                "step {step} should bypass validation shadow"
            );
            assert!(
                page.clean_topology.borrow().is_some(),
                "step {step} should keep clean_topology warm"
            );
            assert_eq!(
                page.resolve_selection_snapshot(&sel)?,
                Some(ResolvedSelection {
                    anchor: ((*id).to_owned(), 1),
                    focus: ((*id).to_owned(), 4),
                })
            );
            assert_matches_cold_read(&page)?;

            let snap = page.read_page_snapshot()?;
            let node = snap
                .root
                .as_ref()
                .unwrap()
                .walk()
                .find(|n| n.id == *id)
                .unwrap();
            match &node.content {
                BlockContent::Paragraph { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                BlockContent::List { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                other => panic!("unexpected content: {other:?}"),
            }
        }

        // Single-step undo/redo round-trip.
        let before_undo = page.read_page_snapshot()?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_page_snapshot()?, before_undo);
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_writes_nothing() -> DocResult {
        let mut page = seeded_page()?;
        page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?;
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        for (id, spec) in [
            ("p1", para(ParagraphType::H2, "")),
            ("l1", list(ListType::Bulleted, "", false, None)),
        ] {
            let commit = page.convert_block_flavour(id, id, spec, 20)?;
            assert!(commit.is_none());
            assert_eq!(page.encode_update_v1()?, before_bytes);
            assert_eq!(page.local_commits(), before_commits);
            assert!(!page.has_validation_shadow());
            assert!(page.clean_topology.borrow().is_some());
        }
        // Only the single real H2 conversion should be on the undo stack.
        assert!(page.undo()?.is_some());
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_isolates_same_ms_typing_and_closes_history_group() -> DocResult {
        // 1. Same-ms typing around a same-value conversion stays split into two undo steps.
        let mut page = seeded_page()?;
        page.insert_text("p1", "prop:text", 11, "a", 100)?;
        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 100)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.has_validation_shadow());
        page.insert_text("p1", "prop:text", 12, "b", 100)?;

        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello worlda");
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello world");
        assert!(!page.can_undo());

        // 2. An open history group is closed by a same-value conversion without cloning a shadow.
        let mut page = seeded_page()?;
        let group = HistoryGroupId::next();
        page.structural_edit_checked(
            10,
            Some(group),
            |p| {
                p.insert_text("p1", "prop:text", 11, "a", 10)?;
                Ok(())
            },
            |_, _| Ok(()),
        )?;
        *page.validation_shadow.get_mut() = None;
        assert!(page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());

        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 11)?
                .is_none()
        );
        assert!(!page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_rejects_orphan_and_missing_blocks() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block("orphan", para(ParagraphType::H2, "detached"), None, None, 2)?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        // Missing block -> BlockNotFound.
        assert!(matches!(
            page.convert_block_flavour("missing", "missing", para(ParagraphType::H2, ""), 10),
            Err(DocError::BlockNotFound(ref id)) if id == "missing"
        ));

        // Orphan block with cold clean_topology -> InvalidState("block orphan has no parent").
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::Quote, ""), 11),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));
        // Orphan block with warm clean_topology, including same-value H2 -> H2.
        assert!(page.clean_topology.borrow().is_some());
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::H2, ""), 12),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));

        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.can_undo());
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_with_children_and_adjacent_numbered_list() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block(
            "child1",
            para(ParagraphType::Text, "nested"),
            Some("p1"),
            None,
            2,
        )?;
        page.add_block(
            "n1",
            list(ListType::Numbered, "first", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "p2",
            para(ParagraphType::Text, "between"),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "n2",
            list(ListType::Numbered, "second", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        // Paragraph with children -> H2 takes direct path and preserves child subtree.
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        let snap = page.read_page_snapshot()?;
        let p1 = snap
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|n| n.id == "p1")
            .unwrap();
        assert_eq!(p1.children.len(), 1);
        assert_eq!(p1.children[0].id, "child1");

        // Non-numbered block adjacent to numbered items takes direct path.
        assert!(
            page.convert_block_flavour("p2", "p2", para(ParagraphType::H2, ""), 20)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        assert_matches_cold_read(&page)?;

        // Converting a numbered item itself or into numbered falls back to structural_edit.
        assert!(
            page.convert_block_flavour("n1", "n1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;

        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Numbered, "", false, None), 40)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn fallback_paths_cross_flavour_todo_and_dirty_topology() -> DocResult {
        // 1. Cross-flavour: Paragraph -> Code and Paragraph -> List.
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour(
                "p1",
                "code1",
                BlockSpec::Code {
                    text: String::new(),
                    language: Some("rust".into()),
                    caption: String::new(),
                },
                10,
            )?
            .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;

        // 2. Todo fallback: Bulleted -> Todo (and checked Todo -> Bulleted).
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Todo, "", true, None), 20)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;

        // 3. Dirty topology (duplicate child ID in sys:children) falls back cleanly.
        let mut page = seeded_page()?;
        page.inner_mut().array_push(
            &children_target("note"),
            vec![SessionValue::Any(Any::String("p1".into()))],
        )?;
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 40)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        Ok(())
    }
}

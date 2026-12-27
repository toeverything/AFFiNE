use y_octo::{Any, SessionReadValue, SessionValue, StateVector, TypeTarget};

use crate::{
    DocError, DocResult, read::DirectTopologyHint, session::history_origin::HistorySpliceOrigin,
};

use super::{
    PageCommit, PageDocSession, TxChildGraph, block_target, child_values, children_target,
};

struct DirectReparent {
    old_children: TypeTarget,
    new_children: TypeTarget,
    new_parent: TypeTarget,
    index: u64,
    uncollapse: bool,
}

impl PageDocSession {
    /// Check that the current child graph has no repeated or shared children.
    pub fn has_clean_single_parent_topology(&self) -> DocResult<bool> {
        if self.session.tx_depth() != 0 {
            return Ok(false);
        }
        let Some(graph) = self.take_clean_topology()? else {
            return Ok(false);
        };
        self.store_clean_topology(graph);
        Ok(true)
    }

    fn mounted_page<'a>(&self, graph: &'a TxChildGraph, mut id: &'a str) -> Option<&'a str> {
        for _ in 0..graph.block_count() {
            if !graph.is_referenced(id) {
                return (self.block_flavour(id).ok().as_deref() == Some("affine:page"))
                    .then_some(id);
            }
            id = graph.parent_slot(id).ok()?.0;
        }
        None
    }

    fn direct_reparent_plan(
        &self,
        graph: &TxChildGraph,
        block_id: &str,
        old_parent: &str,
        new_parent: &str,
        new_index: u64,
        item_limit: u64,
    ) -> DocResult<Option<DirectReparent>> {
        let index = graph.child_slot(old_parent, block_id)?;
        let new_siblings = graph
            .children(new_parent)
            .ok_or_else(|| DocError::BlockNotFound(new_parent.into()))?;
        let same_parent = old_parent == new_parent;
        if new_index > new_siblings.len() as u64 - u64::from(same_parent)
            || graph.is_descendant(block_id, new_parent)
        {
            return Err(DocError::InvalidState("invalid block destination".into()));
        }
        // A clean single-parent graph and a valid source slot exclude a duplicate destination.
        if graph.had_dups(old_parent)
            || (!same_parent && graph.had_dups(new_parent))
            || !self
                .mounted_page(graph, old_parent)
                .is_some_and(|root| same_parent || graph.is_descendant(root, new_parent))
            || !graph.contains_block(block_id)
        {
            return Ok(None);
        }
        let Some(old_siblings) = graph.children(old_parent) else {
            return Ok(None);
        };
        let src = index as usize;
        let dst = new_index as usize;
        if !matches!(self.numbered_order(block_id), Ok(None))
            || !matches!(
                self.adjacent_has_numbered(old_siblings, src.checked_sub(1), src + 1),
                Ok(false)
            )
            || ((!same_parent || dst < src)
                && !matches!(
                    self.adjacent_has_numbered(new_siblings, dst.checked_sub(1), dst),
                    Ok(false)
                ))
            || (same_parent
                && dst > src
                && !matches!(
                    self.adjacent_has_numbered(new_siblings, Some(dst), dst + 1),
                    Ok(false)
                ))
        {
            return Ok(None);
        }

        let resolve = |id| -> DocResult<Option<(TypeTarget, TypeTarget)>> {
            let Some(SessionReadValue::Map(map)) =
                self.session.get_map_value(&self.blocks_target, id)?
            else {
                return Ok(None);
            };
            let block = TypeTarget::Identity(map);
            let Some(SessionReadValue::Array(array)) =
                self.session.get_map_value(&block, "sys:children")?
            else {
                return Ok(None);
            };
            Ok(Some((block, TypeTarget::Identity(array))))
        };
        let old = resolve(old_parent)?;
        let new = if same_parent {
            old.clone()
        } else {
            resolve(new_parent)?
        };
        let (Some((_, old_children)), Some((new_block, new_children))) = (old, new) else {
            return Ok(None);
        };
        let old_len = old_siblings.len() as u64;
        if (!same_parent && old_children == new_children)
            || !self
                .session
                .verify_array_str_slice(&old_children, old_len, index, &[block_id])?
        {
            return Ok(None);
        }
        let uncollapse = if same_parent {
            let last = old_siblings.len() - 1;
            if src != last
                && !self.session.verify_array_str_slice(
                    &old_children,
                    old_len,
                    last as u64,
                    &old_siblings[last..],
                )?
            {
                return Ok(None);
            }
            false
        } else {
            if self.session.read_array_len(&new_children)? != new_siblings.len() as u64 {
                return Ok(None);
            }
            matches!(
                self.session.get_map_value(&new_block, "prop:collapsed")?,
                Some(SessionReadValue::Any(Any::True))
            )
        };
        let collapse_items = u64::from(uncollapse);
        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        // Removing one entry can split a span twice. Inserting can split the target once.
        // The state vector sums the clocks, which bound the allocated items.
        let enough_items = state
            .iter()
            .try_fold(4 + collapse_items, |sum, (_, clock)| {
                sum.checked_add(*clock)
            })
            .is_some_and(|sum| sum <= item_limit);
        if !enough_items
            || state
                .get(&self.client_id())
                .checked_add(1 + collapse_items)
                .is_none()
        {
            return Ok(None);
        }
        Ok(Some(DirectReparent {
            old_children,
            new_children,
            new_parent: new_block,
            index,
            uncollapse,
        }))
    }

    fn try_reparent_direct_with_limit(
        &mut self,
        block_id: &str,
        old_parent: &str,
        new_parent: &str,
        new_index: u64,
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<Option<PageCommit>> {
        if self.session.tx_depth() != 0
            || self.session.client_required()
            || (old_parent == new_parent
                && (self.had_raw_inner_mut || self.had_failed_remote_apply))
        {
            return Ok(None);
        }
        let Some(mut graph) = self.take_clean_topology()? else {
            return Ok(None);
        };
        let plan = self.direct_reparent_plan(
            &graph, block_id, old_parent, new_parent, new_index, item_limit,
        );
        let plan = match plan {
            Ok(Some(plan)) => plan,
            other => {
                self.store_clean_topology(graph);
                return other.map(|_| None);
            }
        };

        let src = plan.index as usize;
        let dst = new_index as usize;
        let hint = (!plan.uncollapse).then(|| DirectTopologyHint::Reparent {
            old_parent_id: old_parent.into(),
            new_parent_id: new_parent.into(),
            moved_id: block_id.into(),
            old_slot: src,
            new_slot: dst,
        });
        // `dst` counts the children without the moved block, so undo can use both slots as they are.
        let origin = (hint.is_some()
            && old_parent == new_parent
            && src != dst
            && self.open_history_group.is_none())
        .then(|| HistorySpliceOrigin::Reorder {
            parent_id: old_parent.into(),
            block_id: block_id.into(),
            before_slot: src,
            after_slot: dst,
        });
        let commit = self.run_direct_undo_step(now_ms, hint, |session, _| {
            session.array_remove(&plan.old_children, plan.index, 1)?;
            session.array_insert(
                &plan.new_children,
                new_index,
                vec![SessionValue::Any(Any::String(block_id.into()))],
            )?;
            if plan.uncollapse {
                session.map_set(
                    &plan.new_parent,
                    "prop:collapsed".into(),
                    SessionValue::Any(Any::False),
                )?;
            }
            Ok(())
        })?;
        if commit.is_some() {
            let mut origins = self.history_splice_origins.borrow_mut();
            match origin {
                Some(origin) => origins.push_direct(origin),
                None => origins.clear(),
            }
        }
        if commit.is_some()
            && graph.move_child(
                block_id,
                old_parent,
                plan.index as usize,
                new_parent,
                new_index as usize,
            )
        {
            self.store_clean_topology(graph);
        }
        Ok(Some(commit))
    }

    pub fn dedent_block(&mut self, id: &str, now_ms: u64) -> DocResult<PageCommit> {
        if self.session.tx_depth() == 0
            && !self.session.client_required()
            && let Some(graph) = self.take_clean_topology()?
        {
            let destination = (|| {
                let (parent, slot) = graph.parent_slot(id).ok()?;
                let siblings = graph.children(parent)?;
                if slot + 1 != siblings.len() as u64
                    || !graph.contains_block(id)
                    || !matches!(
                        self.block_flavour(parent).ok()?.as_str(),
                        "affine:paragraph" | "affine:list"
                    )
                {
                    return None;
                }
                let (grandparent, parent_slot) = graph.parent_slot(parent).ok()?;
                Some((parent.to_owned(), grandparent.to_owned(), parent_slot + 1))
            })();
            self.store_clean_topology(graph);
            if let Some((parent, grandparent, slot)) = destination {
                return self.reparent_block(id, &parent, &grandparent, slot, now_ms);
            }
        }
        let (
            parent,
            slot,
            parent_had_dups,
            tail,
            (p_child_count, id_had_dups),
            grandparent,
            parent_slot,
        ) = self.with_child_graph(true, |g| {
            let (parent, slot) = g.parent_slot(id)?;
            if !matches!(
                self.block_flavour(parent)?.as_str(),
                "affine:paragraph" | "affine:list"
            ) {
                return Err(DocError::InvalidState(
                    "cannot outdent from this parent".into(),
                ));
            }
            let tail = g
                .children(parent)
                .and_then(|c| c.get(slot as usize + 1..))
                .unwrap_or_default()
                .iter()
                .map(|c| c.as_ref().to_owned())
                .collect::<Vec<String>>();
            let (id_children, id_had_dups) = self.children_in(g, id)?;
            let (grandparent, parent_slot) = g.parent_slot(parent)?;
            Ok((
                parent.to_owned(),
                slot,
                g.had_dups(parent),
                tail,
                (id_children.len(), id_had_dups),
                grandparent.to_owned(),
                parent_slot,
            ))
        })?;
        self.structural_edit_keeping_graph(now_ms, |page| {
            if parent_had_dups {
                page.dedup_children_in_tx(&parent)?;
            }
            if id_had_dups {
                page.dedup_children_in_tx(id)?;
            }
            if !tail.is_empty() {
                page.session.array_remove(
                    &children_target(&parent),
                    slot + 1,
                    tail.len() as u64,
                )?;
                page.session
                    .array_push(&children_target(id), child_values(&tail))?;
                page.update_tx_child_graph(|g| g.move_tail(&parent, slot as usize + 1, id));
                page.correct_numbered_order_from(id, p_child_count, 1)?;
            }
            page.reparent_block(id, &parent, &grandparent, parent_slot + 1, now_ms)?;
            Ok(())
        })
    }

    pub fn reparent_block(
        &mut self,
        block_id: &str,
        old_parent_id: &str,
        new_parent_id: &str,
        new_index: u64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if let Some(commit) = self.try_reparent_direct_with_limit(
            block_id,
            old_parent_id,
            new_parent_id,
            new_index,
            now_ms,
            u32::MAX.into(),
        )? {
            return Ok(commit);
        }
        let (index, old_had_dups, new_had_dups) = self.with_child_graph(true, |g| {
            let index = g.child_slot(old_parent_id, block_id)?;
            let siblings = g
                .children(new_parent_id)
                .ok_or_else(|| DocError::BlockNotFound(new_parent_id.into()))?;
            if new_index > siblings.len() as u64 - u64::from(old_parent_id == new_parent_id)
                || (old_parent_id != new_parent_id
                    && siblings.iter().any(|s| s.as_ref() == block_id))
                || g.is_descendant(block_id, new_parent_id)
            {
                return Err(DocError::InvalidState("invalid block destination".into()));
            }
            Ok((index, g.had_dups(old_parent_id), g.had_dups(new_parent_id)))
        })?;
        // When moving strictly upward within the same parent, the post-insert old gap shifts right by 1.
        let old_gap_after = if old_parent_id == new_parent_id && new_index < index {
            index as usize + 1
        } else {
            index as usize
        };
        self.structural_edit_keeping_graph(now_ms, move |page| {
            let is_numbered = page.numbered_order(block_id)?.is_some();
            if old_had_dups {
                page.dedup_children_in_tx(old_parent_id)?;
            }
            if new_parent_id != old_parent_id && new_had_dups {
                page.dedup_children_in_tx(new_parent_id)?;
            }
            page.session
                .array_remove(&children_target(old_parent_id), index, 1)?;
            page.session.array_insert(
                &children_target(new_parent_id),
                new_index,
                vec![SessionValue::Any(Any::String(block_id.into()))],
            )?;
            page.update_tx_child_graph(|g| {
                g.move_child(
                    block_id,
                    old_parent_id,
                    index as usize,
                    new_parent_id,
                    new_index as usize,
                )
            });
            if new_parent_id != old_parent_id
                && matches!(
                    page.session
                        .get_map_value(&block_target(new_parent_id), "prop:collapsed")?,
                    Some(SessionReadValue::Any(Any::True))
                )
            {
                page.session.map_set(
                    &block_target(new_parent_id),
                    "prop:collapsed".into(),
                    SessionValue::Any(Any::False),
                )?;
            }
            if is_numbered {
                page.correct_numbered_order_from(old_parent_id, old_gap_after, 1)?;
                page.correct_numbered_order_from(new_parent_id, new_index as usize, 1)?;
            } else {
                if old_gap_after > 0
                    && page
                        .numbered_child_order(old_parent_id, old_gap_after - 1)?
                        .is_some()
                    && page
                        .numbered_child_order(old_parent_id, old_gap_after)?
                        .is_some_and(|o| o <= 1)
                {
                    page.correct_numbered_order_from(old_parent_id, old_gap_after, 1)?;
                }
                let dst = new_index as usize;
                if dst > 0
                    && page.numbered_child_order(new_parent_id, dst - 1)?.is_some()
                    && page.numbered_child_order(new_parent_id, dst + 1)?.is_some()
                {
                    page.correct_numbered_order_from(new_parent_id, dst + 1, 1)?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use y_octo::SessionTxOrigin;

    use crate::schema::{BlockSpec, ListType, ParagraphType};

    use super::*;

    fn paragraph() -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "text".into(),
        }
    }

    fn imported_seed(collapsed: bool) -> DocResult<PageDocSession> {
        let mut writer = PageDocSession::new("reparent", 11)?;
        writer.add_block("root", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        writer.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            0,
        )?;
        for (id, parent) in [
            ("dest", "note"),
            ("move", "note"),
            ("after", "note"),
            ("before-child", "dest"),
            ("after-child", "dest"),
        ] {
            writer.add_block(id, paragraph(), Some(parent), None, 0)?;
        }
        // Write both lists as spans before the second client imports the document.
        let session = writer.inner_mut();
        session.begin_tx(SessionTxOrigin::Untracked)?;
        for (id, children) in [
            ("note", &["dest", "move", "after"][..]),
            ("dest", &["before-child", "after-child"][..]),
        ] {
            let target = children_target(id);
            session.array_remove(&target, 0, children.len() as u64)?;
            session.array_insert(
                &target,
                0,
                children
                    .iter()
                    .map(|id| SessionValue::Any(Any::String((*id).into())))
                    .collect(),
            )?;
        }
        if collapsed {
            session.map_set(
                &block_target("dest"),
                "prop:collapsed".into(),
                SessionValue::Any(Any::True),
            )?;
        }
        session.commit_tx()?;
        Ok(writer)
    }

    fn replica(writer: &PageDocSession, client: u64) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new(writer.guid(), client)?;
        page.apply_remote_update_v1(&writer.encode_update_v1()?)?;
        Ok(page)
    }

    #[test]
    fn reparent_direct_matches_compound_updates_snapshots_and_remote_replay() -> DocResult {
        for collapsed in [false, true] {
            let writer = imported_seed(collapsed)?;
            let mut direct = replica(&writer, 22)?;
            let mut slow = replica(&writer, 22)?;
            let mut peer = replica(&writer, 33)?;
            for page in [&direct, &slow, &peer] {
                page.read_page_snapshot()?;
            }
            let a = direct
                .reparent_block("move", "note", "dest", 1, 10)?
                .unwrap();
            let b = slow
                .structural_edit(10, |page| {
                    page.reparent_block("move", "note", "dest", 1, 10).map(drop)
                })?
                .unwrap();
            assert_eq!(a.update, b.update);
            assert!(direct.clean_topology.borrow().is_some());
            assert!(!direct.has_validation_shadow());
            peer.apply_remote_update_v1(&a.update)?;
            let snapshot = direct.read_page_snapshot_uncached()?;
            assert_eq!(direct.read_page_snapshot()?, snapshot);
            assert_eq!(slow.read_page_snapshot_uncached()?, snapshot);
            assert_eq!(peer.read_page_snapshot_uncached()?, snapshot);
            assert_eq!(snapshot.block("dest").unwrap().children[1].id, "move");
            assert_eq!(
                snapshot.block("move"),
                Some(&snapshot.block("dest").unwrap().children[1])
            );
            let from_live = direct.build_child_graph(true)?;
            assert_eq!(from_live.parent_slot("move")?, ("dest", 1));
            assert_eq!(direct.clean_topology.borrow().as_ref(), Some(&from_live));

            if collapsed {
                assert_eq!(
                    direct
                        .inner()
                        .get_map_value(&block_target("dest"), "prop:collapsed")?,
                    Some(SessionReadValue::Any(Any::False))
                );
                direct.undo()?.unwrap();
                assert_eq!(
                    direct
                        .inner()
                        .get_map_value(&block_target("dest"), "prop:collapsed")?,
                    Some(SessionReadValue::Any(Any::True))
                );
            }
        }
        Ok(())
    }

    #[test]
    fn reparent_and_last_child_dedent_keep_history_steps_and_warm_shadow_in_sync() -> DocResult {
        let mut page = replica(&imported_seed(false)?, 22)?;
        page.structural_edit(1, |p| {
            p.insert_text("move", "prop:text", 4, "!", 1).map(drop)
        })?;
        assert!(page.has_validation_shadow());
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        page.insert_text("move", "prop:text", 5, "a", 10)?;
        let selection = page.capture_selection_snapshot("move", 5, "move", 6)?;
        assert!(
            page.reparent_block("move", "note", "dest", 2, 10)?
                .is_some()
        );
        assert!(page.set_undo_selection_snapshot(selection.clone())?);
        assert!(page.dedent_block("move", 10)?.is_some());
        assert!(page.set_undo_selection_snapshot(selection)?);
        assert!(page.clean_topology.borrow().is_some() && page.has_validation_shadow());
        page.insert_text("move", "prop:text", 6, "b", 10)?;

        page.undo()?.unwrap();
        assert_eq!(page.read_editable_text("move")?.0.plain, "text!a");
        for parent in ["dest", "note"] {
            let commit = page.undo()?.unwrap();
            let resolved = page
                .resolve_selection_snapshot(&commit.selection_meta.unwrap())?
                .unwrap();
            assert_eq!(resolved.anchor, ("move".into(), 5));
            assert_eq!(resolved.focus, ("move".into(), 6));
            assert_eq!(page.build_child_graph(true)?.parent_slot("move")?.0, parent);
        }
        page.undo()?.unwrap();
        assert_eq!(page.read_editable_text("move")?.0.plain, "text!");
        assert!(!page.can_undo());
        for _ in 0..4 {
            page.redo()?.unwrap();
        }
        assert!(!page.can_redo());
        assert_eq!(page.read_editable_text("move")?.0.plain, "text!ab");

        // Validate again with a warm shadow, and inspect both passes of the next edit.
        page.structural_edit(11, |p| {
            p.insert_text("move", "prop:text", 7, "c", 11).map(drop)
        })?;
        page.reparent_block("move", "note", "dest", 2, 12)?;
        assert!(page.has_validation_shadow());
        page.structural_edit(13, |p| {
            assert_eq!(p.build_child_graph(true)?.parent_slot("move")?, ("dest", 2));
            p.add_block("new", paragraph(), Some("dest"), None, 13)
                .map(drop)
        })?;
        Ok(())
    }

    #[test]
    fn reparent_subtree_across_notes_matches_compound_edit_and_keeps_topology() -> DocResult {
        let mut seed = imported_seed(false)?;
        seed.add_block(
            "other-note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        seed.add_block("other-text", paragraph(), Some("other-note"), None, 1)?;
        seed.add_block("child", paragraph(), Some("move"), None, 1)?;
        seed.add_block("grandchild", paragraph(), Some("child"), None, 1)?;
        let mut direct = replica(&seed, 22)?;
        let mut slow = replica(&seed, 22)?;
        assert!(direct.has_clean_single_parent_topology()?);

        let a = direct
            .reparent_block("move", "note", "other-note", 1, 10)?
            .unwrap();
        let b = slow
            .structural_edit(10, |p| {
                p.reparent_block("move", "note", "other-note", 1, 10)
                    .map(drop)
            })?
            .unwrap();

        assert_eq!(a.update, b.update);
        assert_eq!(
            direct.read_page_snapshot_uncached()?,
            slow.read_page_snapshot_uncached()?
        );
        let topology = direct.clean_topology.borrow();
        let graph = topology.as_ref().expect("warm topology");
        assert_eq!(graph, &direct.build_child_graph(true)?);
        assert_eq!(graph.parent_slot("move")?, ("other-note", 1));
        assert_eq!(graph.parent_slot("child")?, ("move", 0));
        assert_eq!(graph.parent_slot("grandchild")?, ("child", 0));
        Ok(())
    }

    #[test]
    fn reparent_preflight_preserves_topology_on_errors_and_at_capacity_boundary() -> DocResult {
        let seed = imported_seed(true)?;
        let mut page = replica(&seed, 22)?;
        assert!(page.has_clean_single_parent_topology()?);
        let before = page.encode_update_v1()?;
        let check = [
            ("missing", "note", "dest", 0),
            ("move", "dest", "note", 0),
            ("move", "note", "missing", 0),
            ("move", "note", "dest", 3),
            ("dest", "note", "before-child", 0),
        ];
        for (id, from, to, slot) in check {
            assert!(page.reparent_block(id, from, to, slot, 10).is_err());
            assert_eq!(page.encode_update_v1()?, before);
            assert!(!page.can_undo());
            assert!(page.clean_topology.borrow().is_some());
        }
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        let sum: u64 = state.iter().map(|(_, clock)| *clock).sum();
        assert!(
            page.try_reparent_direct_with_limit("move", "note", "dest", 1, 10, sum + 4)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(page.clean_topology.borrow().is_some());
        assert!(
            page.try_reparent_direct_with_limit("move", "note", "dest", 1, 10, sum + 5)?
                .flatten()
                .is_some()
        );
        assert!(page.clean_topology.borrow().is_some());
        Ok(())
    }

    #[test]
    fn reparent_numbered_neighbors_and_dedent_tail_use_compound_edits() -> DocResult {
        for (id, from, to, slot, parent) in [
            ("move", "note", "dest", 1, None),
            ("move", "note", "dest", 1, Some("note")),
            ("move", "note", "dest", 1, Some("dest")),
        ] {
            let mut page = replica(&imported_seed(false)?, 22)?;
            if let Some(parent) = parent {
                let number = BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: "".into(),
                    checked: false,
                    order: Some(1),
                };
                for (id, slot) in [("number1", 1), ("number2", 3)] {
                    page.add_block(id, number.clone(), Some(parent), Some(slot), 1)?;
                }
            } else {
                let block = block_target(id);
                let session = page.inner_mut();
                session.begin_tx(SessionTxOrigin::Untracked)?;
                for (key, value) in [("sys:flavour", "affine:list"), ("prop:type", "numbered")] {
                    session.map_set(
                        &block,
                        key.into(),
                        SessionValue::Any(Any::String(value.into())),
                    )?;
                }
                session.commit_tx()?;
            }
            page.reparent_block(id, from, to, slot, 10)?.unwrap();
            assert!(page.has_validation_shadow());
        }
        let mut page = replica(&imported_seed(false)?, 22)?;
        page.dedent_block("before-child", 10)?.unwrap();
        assert!(page.has_validation_shadow());
        let graph = page.build_child_graph(true)?;
        assert_eq!(graph.parent_slot("before-child")?, ("note", 1));
        assert_eq!(graph.parent_slot("after-child")?, ("before-child", 0));
        Ok(())
    }
    #[test]
    fn same_parent_reparent_matches_compound_commit_v1_and_history() -> DocResult {
        for slot in [0, 1, 2] {
            let seed = imported_seed(false)?;
            let mut direct = replica(&seed, 22)?;
            let mut slow = replica(&seed, 22)?;
            let initial = direct.export_doc_json()?;
            let a = direct
                .reparent_block("move", "note", "note", slot, 10)?
                .unwrap();
            let b = slow
                .structural_edit(10, |page| {
                    page.reparent_block("move", "note", "note", slot, 10)
                        .map(drop)
                })?
                .unwrap();
            assert_eq!(a.update, b.update, "slot {slot}");
            assert_eq!(a.changed, b.changed, "slot {slot}");
            assert!(!direct.has_validation_shadow());
            let from_live = direct.build_child_graph(true)?;
            assert_eq!(from_live.parent_slot("move")?, ("note", slot));
            assert_eq!(direct.clean_topology.borrow().as_ref(), Some(&from_live));
            let moved = direct.export_doc_json()?;
            assert_eq!(moved, slow.export_doc_json()?);
            assert_eq!(direct.encode_update_v1()?, slow.encode_update_v1()?);
            assert_eq!(direct.undo()?.unwrap().update, slow.undo()?.unwrap().update);
            assert_eq!(direct.encode_update_v1()?, slow.encode_update_v1()?);
            assert_eq!(direct.export_doc_json()?, initial);
            assert_eq!(direct.redo()?.unwrap().update, slow.redo()?.unwrap().update);
            assert_eq!(direct.encode_update_v1()?, slow.encode_update_v1()?);
            assert_eq!(direct.export_doc_json()?, moved);
        }
        Ok(())
    }

    #[test]
    fn same_parent_reparent_checks_numbered_gaps_in_both_directions() -> DocResult {
        for (slot, numbered_slots, id) in [
            (0, [0, 4], "move"),
            (1, [0, 3], "move"),
            (3, [0, 4], "move"),
            (0, [0, 4], "number0"),
        ] {
            let mut seed = imported_seed(false)?;
            for (i, index) in numbered_slots.into_iter().enumerate() {
                seed.add_block(
                    format!("number{i}"),
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "".into(),
                        checked: false,
                        order: Some(1),
                    },
                    Some("note"),
                    Some(index),
                    1,
                )?;
            }
            let mut page = replica(&seed, 22)?;
            assert!(page.has_clean_single_parent_topology()?);
            let before = page.encode_update_v1()?;
            assert!(
                page.try_reparent_direct_with_limit(id, "note", "note", slot, 10, u64::MAX)?
                    .is_none()
            );
            assert_eq!(page.encode_update_v1()?, before);
            assert!(page.clean_topology.borrow().is_some());
            assert!(page.reparent_block(id, "note", "note", slot, 10)?.is_some());
            assert!(page.has_validation_shadow());
        }
        Ok(())
    }

    #[test]
    fn same_parent_reparent_preflight_keeps_topology_on_rejection() -> DocResult {
        use y_octo::{CrdtWriter, RawEncoder};

        let mut page = replica(&imported_seed(false)?, 22)?;
        assert!(page.has_clean_single_parent_topology()?);
        let before = page.encode_update_v1()?;
        assert!(page.reparent_block("move", "note", "note", 3, 10).is_err());
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        let sum: u64 = state.iter().map(|(_, clock)| *clock).sum();
        assert!(
            page.try_reparent_direct_with_limit("move", "note", "note", 2, 10, sum + 3)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(!page.can_undo());
        assert!(page.clean_topology.borrow().is_some());
        assert!(
            page.try_reparent_direct_with_limit("move", "note", "note", 2, 10, sum + 4)?
                .flatten()
                .is_some()
        );
        assert!(page.clean_topology.borrow().is_some());

        let mut page = replica(&imported_seed(false)?, 22)?;
        let _ = page.inner_mut();
        assert!(page.has_clean_single_parent_topology()?);
        let before = page.encode_update_v1()?;
        assert!(
            page.try_reparent_direct_with_limit("move", "note", "note", 2, 10, u64::MAX)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(page.clean_topology.borrow().is_some());

        let mut seed = imported_seed(false)?;
        seed.add_block("foreign", paragraph(), None, None, 1)?;
        let children = children_target("note");
        let left = seed
            .session
            .create_relative_position(&children, 2, 0)?
            .item
            .unwrap();
        let mut update = RawEncoder::default();
        for word in [1, 1, 99, 0] {
            update.write_var_u64(word)?;
        }
        // Insert one string item in the array. Its clock spans multiple slots.
        update.write_info(0x84)?;
        update.write_item_id(&left)?;
        update.write_var_string("foreign")?;
        update.write_var_u64(0)?;
        seed.apply_remote_update_v1(&update.into_inner())?;
        let mut page = replica(&seed, 22)?;
        assert!(page.has_clean_single_parent_topology()?);
        assert_eq!(page.session.read_array(&children)?.len(), 4);
        assert!(page.session.read_array_at(&children, 4)?.is_some());
        let before = page.encode_update_v1()?;
        assert!(
            page.try_reparent_direct_with_limit("dest", "note", "note", 1, 10, u64::MAX)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(page.clean_topology.borrow().is_some());
        Ok(())
    }
}

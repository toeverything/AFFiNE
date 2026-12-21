use std::collections::{BTreeSet, HashSet};

use y_octo::{Any, SessionReadValue, StateVector, TextDeltaOp, TextInsert, TypeTarget};

use crate::{DocError, DocResult, read::DirectTopologyHint};

use super::{
    ChildGraph, PageCommit, PageDocSession, TxChildGraph, child_values, children_target,
    descendants, sanitize_single_line_delta, split_delta,
};

struct DirectDeleteRange {
    parent_id: String,
    parent_children: TypeTarget,
    first_remove_slot: u64,
    start_text: TypeTarget,
    delta: Vec<TextDeltaOp>,
}

impl PageDocSession {
    fn is_mounted_on_page<'a>(&self, graph: &'a TxChildGraph, mut id: &'a str) -> bool {
        for _ in 0..graph.graph().len() {
            if !graph.is_referenced(id) {
                return self.block_flavour(id).ok().as_deref() == Some("affine:page");
            }
            let Ok((parent, _)) = graph.parent_slot(id) else {
                return false;
            };
            id = parent;
        }
        false
    }

    fn direct_delete_range_plan(
        &self,
        graph: &TxChildGraph,
        start: (&str, u64),
        end: (&str, u64),
        removed: &[String],
        item_limit: u64,
    ) -> DocResult<Option<DirectDeleteRange>> {
        if !self.is_mounted_on_page(graph, start.0) {
            return Ok(None);
        }
        let Ok((parent_id, start_slot)) = graph.parent_slot(start.0) else {
            return Ok(None);
        };
        let Some(parent_siblings) = graph.children(parent_id) else {
            return Ok(None);
        };
        let Some(first_remove) = (start_slot as usize).checked_add(1) else {
            return Ok(None);
        };
        let Some(end_remove) = first_remove.checked_add(removed.len()) else {
            return Ok(None);
        };
        if parent_siblings.get(first_remove..end_remove) != Some(removed) {
            return Ok(None);
        }
        if removed.iter().any(|id| graph.children(id) != Some(&[])) {
            return Ok(None);
        }

        let start_text = self.editable_text_target(start.0)?;
        let end_text = self.editable_text_target(end.0)?;
        if start_text == end_text {
            return Ok(None);
        }
        let start_delta = self.session.read_text_delta(&start_text)?;
        split_delta(&start_delta, start.1)?;
        let start_len = self.session.read_text_len(&start_text)?;
        let Some(delete_len) = start_len.checked_sub(start.1) else {
            return Err(DocError::InvalidState("text offset outside block".into()));
        };
        let end_delta = self.session.read_text_delta(&end_text)?;
        let (_, tail) = split_delta(&end_delta, end.1)?;
        let tail_text = match tail.as_slice() {
            [] => None,
            [
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format: None,
                },
            ] => (!s.is_empty()).then(|| s.clone()),
            _ => return Ok(None),
        };

        let Some(SessionReadValue::Map(parent_map)) =
            self.session.get_map_value(&self.blocks_target, parent_id)?
        else {
            return Ok(None);
        };
        let Some(SessionReadValue::Array(arr_id)) = self
            .session
            .get_map_value(&TypeTarget::Identity(parent_map), "sys:children")?
        else {
            return Ok(None);
        };
        let parent_children = TypeTarget::Identity(arr_id);
        let len = parent_siblings.len() as u64;
        if self.session.read_array_at(&parent_children, len)?.is_some()
            || (len > 0
                && self
                    .session
                    .read_array_at(&parent_children, len - 1)?
                    .is_none())
        {
            return Ok(None);
        }
        if !matches!(
            self.session.read_array_at(&parent_children, start_slot)?,
            Some(SessionReadValue::Any(Any::String(s))) if s == start.0
        ) {
            return Ok(None);
        }
        for (offset, expected_id) in removed.iter().enumerate() {
            let slot = start_slot + 1 + offset as u64;
            if !matches!(
                self.session.read_array_at(&parent_children, slot)?,
                Some(SessionReadValue::Any(Any::String(s))) if s == *expected_id
            ) {
                return Ok(None);
            }
        }

        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        let Some(sum_clocks) = state
            .iter()
            .try_fold(0u64, |sum, (_, clock)| sum.checked_add(*clock))
        else {
            return Ok(None);
        };
        let has_insert = u64::from(tail_text.is_some());
        let insert_utf16 = tail_text
            .as_deref()
            .map_or(0u64, |s| s.encode_utf16().count() as u64);
        let two_s = sum_clocks.checked_mul(2);
        let insert_overhead = two_s
            .and_then(|v| v.checked_add(2))
            .and_then(|v| v.checked_mul(has_insert));
        let total_items = sum_clocks
            .checked_add(4)
            .and_then(|v| insert_overhead.and_then(|o| v.checked_add(o)));
        let local_clock_ok = two_s
            .and_then(|v| v.checked_mul(has_insert))
            .and_then(|v| insert_utf16.checked_add(v))
            .and_then(|need| state.get(&self.client_id()).checked_add(need))
            .is_some();
        if !total_items.is_some_and(|total| total <= item_limit) || !local_clock_ok {
            return Ok(None);
        }

        let mut delta = Vec::new();
        if delete_len > 0 || tail_text.is_some() {
            if start.1 > 0 {
                delta.push(TextDeltaOp::Retain {
                    retain: start.1,
                    format: None,
                });
            }
            if delete_len > 0 {
                delta.push(TextDeltaOp::Delete { delete: delete_len });
            }
            if let Some(s) = tail_text {
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format: None,
                });
            }
        }

        Ok(Some(DirectDeleteRange {
            parent_id: parent_id.to_owned(),
            parent_children,
            first_remove_slot: first_remove as u64,
            start_text,
            delta,
        }))
    }

    fn try_delete_cross_block_range_direct_with_limit(
        &mut self,
        start: (&str, u64),
        end: (&str, u64),
        intermediate: &[String],
        survivors: &[String],
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<Option<PageCommit>> {
        if self.session.tx_depth() != 0
            || self.session.client_required()
            || !survivors.is_empty()
            || start.0 == end.0
        {
            return Ok(None);
        }
        let mut removed = Vec::with_capacity(intermediate.len() + 1);
        removed.extend(intermediate.iter().cloned());
        removed.push(end.0.to_owned());

        let mut seen = HashSet::with_capacity(removed.len() + 1);
        seen.insert(start.0);
        for id in &removed {
            if !seen.insert(id.as_str()) {
                return Ok(None);
            }
        }
        if !matches!(
            self.session.get_map_value(&self.blocks_target, start.0)?,
            Some(SessionReadValue::Map(_))
        ) {
            return Ok(None);
        }
        for id in &removed {
            if !matches!(
                self.session.get_map_value(&self.blocks_target, id)?,
                Some(SessionReadValue::Map(_))
            ) {
                return Ok(None);
            }
        }
        if self.block_flavour(start.0)? == "affine:page" {
            return Ok(None);
        }

        let Some(mut graph) = self.take_clean_topology()? else {
            return Ok(None);
        };
        let plan = match self.direct_delete_range_plan(&graph, start, end, &removed, item_limit) {
            Ok(Some(plan)) => plan,
            other => {
                self.store_clean_topology(graph);
                return other.map(|_| None);
            }
        };

        let removed_sorted: BTreeSet<&str> = removed.iter().map(String::as_str).collect();
        let hint = DirectTopologyHint::DeleteRange {
            parent_id: plan.parent_id.clone(),
            edited_id: (!plan.delta.is_empty()).then(|| start.0.to_owned()),
            removed_ids: removed.clone(),
        };
        let commit = self.run_direct_undo_step(now_ms, Some(hint), |session, blocks_target| {
            if !plan.delta.is_empty() {
                session.text_apply_delta(&plan.start_text, &plan.delta)?;
            }
            session.array_remove(
                &plan.parent_children,
                plan.first_remove_slot,
                removed.len() as u64,
            )?;
            for id in &removed_sorted {
                session.map_remove(blocks_target, id)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && graph.remove_contiguous_leaves(
                &plan.parent_id,
                plan.first_remove_slot as usize,
                &removed,
            )
        {
            self.store_clean_topology(graph);
        }
        Ok(Some(commit))
    }

    /// Endpoints are in document order. The caller supplies the intervening blocks in
    /// page-content pre-order, including collapsed descendants, and the roots of surviving subtrees.
    pub fn delete_cross_block_range(
        &mut self,
        start: (&str, u64),
        end: (&str, u64),
        intermediate: &[String],
        survivors: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if let Some(commit) = self.try_delete_cross_block_range_direct_with_limit(
            start,
            end,
            intermediate,
            survivors,
            now_ms,
            u32::MAX.into(),
        )? {
            return Ok(commit);
        }
        let (graph, dup_parents) = self.child_graph_with_dups()?;
        let mut removed = intermediate.to_vec();
        removed.push(end.0.to_owned());
        self.join_range(
            &graph,
            &dup_parents,
            start.0,
            start.1,
            end.0,
            end.1,
            &removed,
            survivors,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn join_range(
        &mut self,
        graph: &ChildGraph,
        dup_parents: &BTreeSet<String>,
        start: &str,
        from: u64,
        end: &str,
        to: u64,
        removed: &[String],
        moved: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let candidates = descendants(graph, removed.iter().cloned());
        let protected = descendants(graph, moved.iter().cloned());
        if moved.iter().any(|id| !candidates.contains(id))
            || removed.iter().any(|id| protected.contains(id))
        {
            return Err(DocError::InvalidState("invalid surviving subtree".into()));
        }
        let ids: BTreeSet<_> = candidates.difference(&protected).cloned().collect();
        if ids
            .iter()
            .any(|id| id.as_str() == start || !graph.contains_key(id))
            || !graph.contains_key(start)
        {
            return Err(DocError::InvalidState("invalid joined block range".into()));
        }
        let target = self.editable_text_target(start)?;
        let source = self.editable_text_target(end)?;
        split_delta(&self.session.read_text_delta(&target)?, from)?;
        let (_, tail) = split_delta(&self.session.read_text_delta(&source)?, to)?;
        let flavour = self.read_unknown_block(start)?.flavour;
        let title = flavour == "affine:page";
        let tail = if title {
            sanitize_single_line_delta(tail)
        } else {
            tail
        };
        let mut delta = vec![TextDeltaOp::Retain {
            retain: from,
            format: None,
        }];
        let len = self.session.read_text_len(&target)? - from;
        if len > 0 {
            delta.push(TextDeltaOp::Delete { delete: len });
        }
        delta.extend(tail);
        let dest = if title && !moved.is_empty() {
            self.read_page_snapshot()?
                .root
                .and_then(|root| {
                    root.children
                        .into_iter()
                        .find(|node| node.is_page_visible_note())
                })
                .map(|node| node.id)
                .ok_or_else(|| DocError::InvalidState("title has no visible note".into()))?
        } else {
            start.to_owned()
        };
        if moved
            .iter()
            .any(|id| descendants(graph, [id.clone()]).contains(start))
        {
            return Err(DocError::InvalidState("join would create a cycle".into()));
        }
        self.structural_edit(now_ms, |page| {
            page.session.text_apply_delta(&target, &delta)?;
            for (id, children) in graph.iter().filter(|(id, _)| !ids.contains(id.as_str())) {
                let to_remove: Vec<u64> = children
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, cid)| ids.contains(cid.as_str()))
                    .map(|(index, _)| index as u64)
                    .collect();
                if !to_remove.is_empty() {
                    if dup_parents.contains(id.as_str()) {
                        page.dedup_children_in_tx(id)?;
                    }
                    for index in to_remove {
                        page.session.array_remove(&children_target(id), index, 1)?;
                    }
                }
            }
            if !moved.is_empty() {
                if title {
                    if dup_parents.contains(dest.as_str()) {
                        page.dedup_children_in_tx(&dest)?;
                    }
                    page.session
                        .array_insert(&children_target(&dest), 0, child_values(moved))?;
                } else if crate::schema::is_leaf_flavour(&flavour) {
                    let (parent, slot, parent_had_dups) = page.parent_slot_with_dups(start)?;
                    if parent_had_dups {
                        page.dedup_children_in_tx(&parent)?;
                    }
                    page.session.array_insert(
                        &children_target(&parent),
                        slot + 1,
                        child_values(moved),
                    )?;
                } else {
                    if dup_parents.contains(dest.as_str()) {
                        page.dedup_children_in_tx(&dest)?;
                    }
                    page.session
                        .array_push(&children_target(&dest), child_values(moved))?;
                }
            }
            for id in ids {
                page.session.map_remove(&page.blocks_target, &id)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{SessionTxOrigin, SessionValue, TextAttributes};

    use crate::schema::{BlockSpec, ParagraphType};

    use super::*;

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    fn seed_paragraphs(count: usize, packed: bool) -> DocResult<PageDocSession> {
        let mut writer = PageDocSession::new("delete-range", 11)?;
        writer.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            0,
        )?;
        writer.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            0,
        )?;
        let ids: Vec<String> = (0..count).map(|i| format!("p{i}")).collect();
        for (i, id) in ids.iter().enumerate() {
            writer.add_block(
                id,
                paragraph(&format!("para-{i}-body")),
                Some("note"),
                None,
                0,
            )?;
        }
        if packed {
            let session = writer.inner_mut();
            session.begin_tx(SessionTxOrigin::Untracked)?;
            let target = children_target("note");
            session.array_remove(&target, 0, ids.len() as u64)?;
            session.array_insert(
                &target,
                0,
                ids.iter()
                    .map(|id| SessionValue::Any(Any::String(id.clone())))
                    .collect(),
            )?;
            session.commit_tx()?;
            // Create middle tombstones from a second client before replicas import.
            if count >= 6 {
                let mut peer = PageDocSession::new("delete-range", 12)?;
                peer.apply_remote_update_v1(&writer.encode_update_v1()?)?;
                let tomb_id = "tomb-mid";
                peer.add_block(tomb_id, paragraph("gone"), Some("note"), Some(3), 1)?;
                peer.delete_block_subtree("note", tomb_id, 2)?;
                writer.apply_remote_update_v1(&peer.encode_update_v1()?)?;
            }
        }
        Ok(writer)
    }

    fn replica(writer: &PageDocSession, client: u64) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new(writer.guid(), client)?;
        page.apply_remote_update_v1(&writer.encode_update_v1()?)?;
        Ok(page)
    }

    #[test]
    fn direct_delete_range_matches_slow_path_across_sizes_tails_packed_and_concurrency() -> DocResult
    {
        for (k, empty_tail, packed) in [
            (1usize, false, false),
            (1, true, true),
            (49, false, false),
            (50, false, true),
            (50, true, true),
        ] {
            let count = k + 4;
            let writer = seed_paragraphs(count, packed)?;
            let mut direct = replica(&writer, 22)?;
            let mut slow = replica(&writer, 22)?;
            let mut peer = replica(&writer, 33)?;
            for page in [&direct, &slow, &peer] {
                page.read_page_snapshot()?;
            }

            let start_id = "p1";
            let end_id = format!("p{}", 1 + k);
            let intermediate: Vec<String> = (2..1 + k).map(|i| format!("p{i}")).collect();
            let start_off = 5;
            let end_plain = direct.read_editable_text(&end_id)?.0.plain;
            let end_off = if empty_tail {
                end_plain.encode_utf16().count() as u64
            } else {
                5
            };

            let sel_direct =
                direct.capture_selection_snapshot(start_id, start_off, &end_id, end_off)?;
            let sel_slow =
                slow.capture_selection_snapshot(start_id, start_off, &end_id, end_off)?;

            let a = direct
                .delete_cross_block_range(
                    (start_id, start_off),
                    (&end_id, end_off),
                    &intermediate,
                    &[],
                    10,
                )?
                .unwrap();
            assert!(direct.set_undo_selection_snapshot(sel_direct)?);
            let b = slow
                .structural_edit(10, |p| {
                    p.delete_cross_block_range(
                        (start_id, start_off),
                        (&end_id, end_off),
                        &intermediate,
                        &[],
                        10,
                    )
                    .map(drop)
                })?
                .unwrap();
            assert!(slow.set_undo_selection_snapshot(sel_slow)?);

            assert_eq!(
                a.update, b.update,
                "k={k} empty_tail={empty_tail} packed={packed}"
            );
            assert!(!direct.has_validation_shadow());
            assert!(direct.has_clean_topology());
            assert_eq!(
                direct.clean_topology.borrow().as_ref(),
                Some(&direct.build_child_graph(true)?)
            );

            // Concurrent peer edit + bidirectional replay.
            let peer_commit = peer
                .add_block(
                    "peer-new",
                    paragraph("concurrent"),
                    Some("note"),
                    Some(0),
                    11,
                )?
                .unwrap();
            peer.apply_remote_update_v1(&a.update)?;
            direct.apply_remote_update_v1(&peer_commit.update)?;
            slow.apply_remote_update_v1(&peer_commit.update)?;

            let snap = direct.read_page_snapshot_uncached()?;
            assert_eq!(direct.read_page_snapshot()?, snap);
            assert_eq!(slow.read_page_snapshot_uncached()?, snap);
            assert_eq!(peer.read_page_snapshot_uncached()?, snap);

            // Single-step Undo restores selection and all deleted blocks; Redo re-deletes.
            let undo_a = direct.undo()?.unwrap();
            let undo_b = slow.undo()?.unwrap();
            let res_a = direct
                .resolve_selection_snapshot(&undo_a.selection_meta.unwrap())?
                .unwrap();
            let res_b = slow
                .resolve_selection_snapshot(&undo_b.selection_meta.unwrap())?
                .unwrap();
            assert_eq!(res_a, res_b);
            assert_eq!(res_a.anchor, (start_id.to_owned(), start_off));
            assert_eq!(res_a.focus, (end_id.clone(), end_off));
            assert_eq!(
                direct.read_page_snapshot_uncached()?,
                slow.read_page_snapshot_uncached()?
            );

            direct.redo()?.unwrap();
            slow.redo()?.unwrap();
            assert_eq!(
                direct.read_page_snapshot_uncached()?,
                slow.read_page_snapshot_uncached()?
            );
        }
        Ok(())
    }

    #[test]
    fn direct_delete_range_chains_with_warm_shadow_split_and_history_origins() -> DocResult {
        // 1. Warm validation_shadow stays in sync across direct delete + subsequent structural_edit.
        let mut page = replica(&seed_paragraphs(8, true)?, 22)?;
        page.structural_edit(1, |p| p.insert_text("p0", "prop:text", 0, "!", 1).map(drop))?;
        assert!(page.has_validation_shadow());
        let mid: Vec<String> = (2..5).map(|i| format!("p{i}")).collect();
        page.delete_cross_block_range(("p1", 4), ("p5", 5), &mid, &[], 10)?
            .unwrap();
        assert!(page.has_validation_shadow());
        assert!(page.has_clean_topology());
        let passes = std::cell::Cell::new(0usize);
        page.structural_edit(11, |p| {
            passes.set(passes.get() + 1);
            let graph = p.build_child_graph(true)?;
            assert_eq!(
                graph.children("note"),
                Some(&["p0".into(), "p1".into(), "p6".into(), "p7".into()][..])
            );
            p.insert_text("p1", "prop:text", 0, ">", 11).map(drop)
        })?;
        assert_eq!(passes.get(), 2);

        // 2. Direct delete followed immediately by Enter split reuses clean_topology without shadow.
        let mut page2 = replica(&seed_paragraphs(8, true)?, 22)?;
        page2
            .delete_cross_block_range(("p1", 4), ("p5", 5), &mid, &[], 10)?
            .unwrap();
        assert!(page2.has_clean_topology());
        assert!(!page2.has_validation_shadow());
        page2
            .split_text_block("p1", "p1-split", 4, paragraph(""), 11)?
            .unwrap();
        assert!(page2.has_clean_topology());
        assert!(!page2.has_validation_shadow());
        assert_eq!(
            page2.read_page_snapshot()?,
            page2.read_page_snapshot_uncached()?
        );

        // 3. direct split -> cross-block delete -> Undo -> Undo never mis-hits stale HistorySpliceOrigin.
        let mut page3 = replica(&seed_paragraphs(6, false)?, 22)?;
        page3
            .split_text_block("p1", "p1b", 4, paragraph(""), 10)?
            .unwrap();
        page3
            .delete_cross_block_range(("p1b", 2), ("p3", 4), &["p2".into()], &[], 20)?
            .unwrap();
        page3.undo()?.unwrap();
        assert!(page3.take_last_history_topology_patch().is_none());
        assert_eq!(
            page3.read_page_snapshot()?,
            page3.read_page_snapshot_uncached()?
        );
        page3.undo()?.unwrap();
        assert!(page3.take_last_history_topology_patch().is_none());
        assert_eq!(
            page3.read_page_snapshot()?,
            page3.read_page_snapshot_uncached()?
        );
        Ok(())
    }

    #[test]
    fn direct_delete_range_fallbacks_errors_and_capacity_boundary() -> DocResult {
        // Error paths: out-of-bounds offset and UTF-16 surrogate pair midpoint preserve doc + topology.
        let mut err_page = replica(&seed_paragraphs(4, false)?, 22)?;
        err_page.insert_text("p1", "prop:text", 0, "😀", 1)?;
        err_page
            .session
            .clear_stack_history(err_page.undo_stack_id, true, true)?;
        assert!(err_page.has_clean_single_parent_topology()?);
        let before = err_page.encode_update_v1()?;
        for (start, end) in [
            (("p1", 999), ("p2", 0)),
            (("p1", 1), ("p2", 0)),
            (("p1", 0), ("p2", 999)),
        ] {
            assert!(
                err_page
                    .delete_cross_block_range(start, end, &[], &[], 10)
                    .is_err()
            );
            assert_eq!(err_page.encode_update_v1()?, before);
            assert!(!err_page.can_undo());
            assert!(err_page.has_clean_topology());
        }

        // Capacity boundary for both empty tail (S + 4) and non-empty unformatted tail (S + 4 + 2 + 2*S).
        for empty_tail in [true, false] {
            let mut page = replica(&seed_paragraphs(5, true)?, 22)?;
            assert!(page.has_clean_single_parent_topology()?);
            let before = page.encode_update_v1()?;
            let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
            let sum: u64 = state.iter().map(|(_, clock)| *clock).sum();
            let exact_limit = if empty_tail {
                sum + 4
            } else {
                sum + 4 + 2 + 2 * sum
            };
            let end_off = if empty_tail {
                page.read_editable_text("p3")?
                    .0
                    .plain
                    .encode_utf16()
                    .count() as u64
            } else {
                4
            };
            assert!(
                page.try_delete_cross_block_range_direct_with_limit(
                    ("p1", 4),
                    ("p3", end_off),
                    &["p2".into()],
                    &[],
                    10,
                    exact_limit - 1,
                )?
                .is_none()
            );
            assert_eq!(page.encode_update_v1()?, before);
            assert!(page.has_clean_topology());
            assert!(
                page.try_delete_cross_block_range_direct_with_limit(
                    ("p1", 4),
                    ("p3", end_off),
                    &["p2".into()],
                    &[],
                    10,
                    exact_limit,
                )?
                .flatten()
                .is_some()
            );
            assert!(page.has_clean_topology());
            assert!(!page.has_validation_shadow());
        }

        // Fallbacks: formatted tail, inline embed tail, survivors, deleted child, cross-note,
        // affine:page title start, non-contiguous intermediate.
        let mut fmt_page = replica(&seed_paragraphs(4, false)?, 22)?;
        let mut bold = TextAttributes::new();
        bold.insert("bold".into(), Any::True);
        fmt_page.format_text("p2", "prop:text", 0, 11, bold, 1)?;
        fmt_page.delete_cross_block_range(("p1", 2), ("p2", 2), &[], &[], 10)?;
        assert!(fmt_page.has_validation_shadow());

        let mut embed_page = replica(&seed_paragraphs(4, false)?, 22)?;
        embed_page.apply_text_delta(
            "p2",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 5,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::Integer(1)]),
                    format: None,
                },
            ],
            1,
        )?;
        embed_page.delete_cross_block_range(("p1", 2), ("p2", 2), &[], &[], 10)?;
        assert!(embed_page.has_validation_shadow());

        let mut surv_page = replica(&seed_paragraphs(4, false)?, 22)?;
        surv_page.add_block("child", paragraph("c"), Some("p2"), None, 1)?;
        surv_page.delete_cross_block_range(("p1", 2), ("p2", 2), &[], &["child".into()], 10)?;
        assert!(surv_page.has_validation_shadow());

        let mut nested_page = replica(&seed_paragraphs(4, false)?, 22)?;
        nested_page.add_block("child", paragraph("c"), Some("p2"), None, 1)?;
        nested_page.delete_cross_block_range(("p1", 2), ("p2", 2), &[], &[], 10)?;
        assert!(nested_page.has_validation_shadow());

        let mut xnote_page = replica(&seed_paragraphs(3, false)?, 22)?;
        xnote_page.add_block(
            "note2",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        xnote_page.add_block("q0", paragraph("other"), Some("note2"), None, 1)?;
        xnote_page.delete_cross_block_range(("p2", 2), ("q0", 2), &[], &[], 10)?;
        assert!(xnote_page.has_validation_shadow());

        let mut title_page = replica(&seed_paragraphs(3, false)?, 22)?;
        title_page.delete_cross_block_range(("root", 2), ("p0", 2), &[], &[], 10)?;
        assert!(title_page.has_validation_shadow());

        let mut gap_page = replica(&seed_paragraphs(5, false)?, 22)?;
        gap_page.delete_cross_block_range(("p1", 2), ("p3", 2), &[], &[], 10)?;
        assert!(gap_page.has_validation_shadow());

        Ok(())
    }
}

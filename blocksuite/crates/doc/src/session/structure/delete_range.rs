use std::collections::{BTreeSet, HashSet};

use y_octo::{SessionReadValue, StateVector, TextDeltaOp, TextInsert, TypeTarget};

use crate::{
    DocError, DocResult,
    read::DirectTopologyHint,
    schema::{BlockSpec, ParagraphType},
};

use super::{
    ChildGraph, HistorySpliceOrigin, PageCommit, PageDocSession, TxChildGraph, child_values,
    children_target, descendants, sanitize_single_line_delta, split_delta,
};

struct DirectDeleteRange {
    parent_id: String,
    parent_children: TypeTarget,
    first_remove_slot: u64,
    start_text: TypeTarget,
    delta: Vec<TextDeltaOp>,
}

/// Consecutive leaf blocks of one parent, in slot order.
struct SelectedLeaves {
    parent_id: String,
    parent_children: TypeTarget,
    first_slot: usize,
    removed: Vec<String>,
    /// Adjacent surviving leaf `(anchor_id, anchor_before)` for history splice.
    anchor: Option<(String, bool)>,
}

/// Larger selections also require every child ID in the parent to be nonempty.
const MAX_SELECTION_WITH_EMPTY_SIBLING: usize = 4;

impl PageDocSession {
    fn is_mounted_on_page<'a>(&self, graph: &'a TxChildGraph, mut id: &'a str) -> bool {
        for _ in 0..graph.block_count() {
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
        if !parent_siblings
            .get(first_remove..end_remove)
            .is_some_and(|s| s.iter().zip(removed).all(|(a, b)| a.as_ref() == b.as_str()))
        {
            return Ok(None);
        }
        if removed
            .iter()
            .any(|id| graph.children(id).is_none_or(|c| !c.is_empty()))
        {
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
        if !self.session.verify_array_str_slice(
            &parent_children,
            parent_siblings.len() as u64,
            start_slot,
            &parent_siblings[start_slot as usize..end_remove],
        )? {
            return Ok(None);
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
        for id in std::iter::once(start.0).chain(removed.iter().map(String::as_str)) {
            if !matches!(
                self.session.get_map_value(&self.blocks_target, id)?,
                Some(SessionReadValue::Map(_))
            ) || matches!(
                self.block_flavour(id)?.as_str(),
                "affine:page" | "affine:surface"
            ) {
                return Ok(None);
            }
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
        let edited_id = (!plan.delta.is_empty()).then(|| start.0.to_owned());
        let origin = self
            .open_history_group
            .is_none()
            .then(|| HistorySpliceOrigin::BatchDelete {
                parent_id: plan.parent_id.clone(),
                edited_id: edited_id.clone(),
                removed_ids: removed.clone(),
                anchor_id: start.0.to_owned(),
                anchor_before: false,
            });
        let hint = DirectTopologyHint::DeleteRange {
            parent_id: plan.parent_id.clone(),
            edited_id,
            removed_ids: removed.clone(),
            edited_after: false,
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
        if commit.is_some() {
            let mut origins = self.history_splice_origins.borrow_mut();
            match origin {
                Some(origin) => origins.push_direct(origin),
                None => origins.clear(),
            }
        }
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

    /// Check the selection against the document. Reads only.
    fn selected_leaves(
        &self,
        graph: &TxChildGraph,
        selection: &[(String, String)],
        item_limit: u64,
    ) -> DocResult<Option<SelectedLeaves>> {
        let Some((parent_id, anchor_id)) = selection.first() else {
            return Ok(None);
        };
        if graph.had_dups(parent_id) {
            return Ok(None);
        }
        let ids: HashSet<&str> = selection.iter().map(|(_, id)| id.as_str()).collect();
        let Some(siblings) = graph.children(parent_id) else {
            return Ok(None);
        };
        let Some(anchor_slot) = siblings
            .iter()
            .position(|id| id.as_ref() == anchor_id.as_str())
        else {
            return Ok(None);
        };
        let before = siblings[..anchor_slot]
            .iter()
            .rev()
            .take_while(|id| ids.contains(id.as_ref()))
            .count();
        let first_slot = anchor_slot - before;
        let slots = first_slot..first_slot + selection.len();
        let Some(removed) = siblings.get(slots.clone()) else {
            return Ok(None);
        };
        // The graph lists each child once, so equal counts make the slots consecutive.
        if ids.len() != selection.len()
            || selection.iter().any(|(parent, _)| parent != parent_id)
            || !removed.iter().all(|id| ids.contains(id.as_ref()))
        {
            return Ok(None);
        }
        for id in removed {
            if graph.children(id).is_none_or(|c| !c.is_empty())
                || !matches!(
                    self.session.get_map_value(&self.blocks_target, id)?,
                    Some(SessionReadValue::Map(_))
                )
                || self.block_flavour(id)? == "affine:page"
                || self.numbered_order(id)?.is_some()
            {
                return Ok(None);
            }
        }

        let Some(SessionReadValue::Map(parent_map)) =
            self.session.get_map_value(&self.blocks_target, parent_id)?
        else {
            return Ok(None);
        };
        let Some(SessionReadValue::Array(array)) = self
            .session
            .get_map_value(&TypeTarget::Identity(parent_map), "sys:children")?
        else {
            return Ok(None);
        };
        let parent_children = TypeTarget::Identity(array);
        // The clean graph already checks for duplicate IDs and irregular children.
        if removed.len() > MAX_SELECTION_WITH_EMPTY_SIBLING && siblings.iter().any(|s| s.is_empty())
        {
            return Ok(None);
        }
        let len = siblings.len() as u64;
        if !self.session.verify_array_str_slice(
            &parent_children,
            len,
            first_slot as u64,
            removed,
        )? {
            return Ok(None);
        }
        let last = siblings.len() - 1;
        if !slots.contains(&last)
            && !self.session.verify_array_str_slice(
                &parent_children,
                len,
                last as u64,
                &siblings[last..],
            )?
        {
            return Ok(None);
        }

        // The array removal can split two items. The map removals add none.
        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        if !state
            .iter()
            .try_fold(2_u64, |sum, (_, clock)| sum.checked_add(*clock))
            .is_some_and(|items| items <= item_limit)
        {
            return Ok(None);
        }
        let anchor = if first_slot > 0 {
            siblings
                .get(first_slot - 1)
                .map(|id| (id.as_ref().to_owned(), false))
        } else {
            siblings
                .get(first_slot + removed.len())
                .map(|id| (id.as_ref().to_owned(), true))
        };
        Ok(Some(SelectedLeaves {
            parent_id: parent_id.clone(),
            parent_children,
            first_slot,
            removed: removed.iter().map(|id| id.as_ref().to_owned()).collect(),
            anchor,
        }))
    }

    pub(super) fn try_delete_selected_blocks_direct(
        &mut self,
        selection: &[(String, String)],
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<Option<PageCommit>> {
        if selection.is_empty()
            || self.session.tx_depth() != 0
            || self.session.client_required()
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
        {
            return Ok(None);
        }
        let Ok(Some(mut graph)) = self.take_clean_topology() else {
            return Ok(None);
        };
        // The structural edit skips a block that it cannot remove, so a read error also
        // leaves the selection to it.
        let Ok(Some(leaves)) = self.selected_leaves(&graph, selection, item_limit) else {
            self.store_clean_topology(graph);
            return Ok(None);
        };
        let SelectedLeaves {
            parent_id,
            parent_children,
            first_slot,
            removed,
            anchor,
        } = leaves;
        let origin = self
            .open_history_group
            .is_none()
            .then_some(anchor)
            .flatten()
            .map(
                |(anchor_id, anchor_before)| HistorySpliceOrigin::BatchDelete {
                    parent_id: parent_id.clone(),
                    edited_id: None,
                    removed_ids: removed.clone(),
                    anchor_id,
                    anchor_before,
                },
            );
        let hint = DirectTopologyHint::DeleteRange {
            parent_id: parent_id.clone(),
            edited_id: None,
            removed_ids: removed.clone(),
            edited_after: false,
        };
        let commit = self.run_direct_undo_step(now_ms, Some(hint), |session, blocks_target| {
            session.array_remove(&parent_children, first_slot as u64, removed.len() as u64)?;
            for id in &removed {
                session.map_remove(blocks_target, id)?;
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
        if commit.is_some() && graph.remove_contiguous_leaves(&parent_id, first_slot, &removed) {
            self.store_clean_topology(graph);
        }
        Ok(Some(commit))
    }

    /// Delete the `(parent, block)` pairs of a block selection with their subtrees in one undo
    /// step. No pair is under another one. `fallback_insert` is the `(id, parent, slot)` of an
    /// empty paragraph to add in the same step.
    pub fn delete_selected_blocks(
        &mut self,
        top_selected: &[(String, String)],
        fallback_insert: Option<(&str, &str, u64)>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if fallback_insert.is_none()
            && let Some(commit) =
                self.try_delete_selected_blocks_direct(top_selected, now_ms, u32::MAX.into())?
        {
            return Ok(commit);
        }
        self.stop_capturing()?;
        self.structural_edit(now_ms, |page| {
            for (parent_id, id) in top_selected {
                let _ = page.delete_block_subtree(parent_id, id, now_ms);
            }
            if let Some((id, parent_id, slot)) = fallback_insert {
                let paragraph = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                };
                page.add_block(id, paragraph, Some(parent_id), Some(slot), now_ms)?;
            }
            Ok(())
        })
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
            .any(|id| id.as_str() == start || !graph.contains_key(id.as_str()))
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
            let mut removals: Vec<(&str, Vec<u64>)> = graph
                .iter()
                .filter(|(id, _)| !ids.contains(id.as_ref()))
                .filter_map(|(id, children)| {
                    let to_remove: Vec<u64> = children
                        .iter()
                        .enumerate()
                        .rev()
                        .filter(|(_, cid)| ids.contains(cid.as_ref()))
                        .map(|(index, _)| index as u64)
                        .collect();
                    (!to_remove.is_empty()).then_some((id.as_ref(), to_remove))
                })
                .collect();
            crate::wasm_sort::sort_unstable_by_key(&mut removals, |(id, _)| *id);
            for (id, to_remove) in removals {
                if dup_parents.contains(id) {
                    page.dedup_children_in_tx(id)?;
                }
                for index in to_remove {
                    page.session.array_remove(&children_target(id), index, 1)?;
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
    use y_octo::{Any, SessionTxOrigin, SessionValue, TextAttributes};

    use crate::schema::ListType;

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

    type Selection = Vec<(String, String)>;

    fn in_note(ids: &[&str]) -> Selection {
        ids.iter()
            .map(|id| ("note".to_owned(), (*id).to_owned()))
            .collect()
    }

    fn delete_structurally(
        page: &mut PageDocSession,
        selection: &[(String, String)],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        page.stop_capturing()?;
        page.structural_edit(now_ms, |page| {
            for (parent_id, id) in selection {
                let _ = page.delete_block_subtree(parent_id, id, now_ms);
            }
            Ok(())
        })
    }

    fn assert_same_commit(mut a: PageCommit, mut b: PageCommit, label: &str) {
        for commit in [&mut a, &mut b].into_iter().flatten() {
            commit
                .changed
                .sort_by_cached_key(|change| format!("{:?}", change.identity));
            for change in &mut commit.changed {
                change.keys.sort();
            }
        }
        assert_eq!(a, b, "{label}");
    }

    /// The note holds `p0..p3`, `div`, `p4..p8`, and `img`.
    fn seed_mixed(packed: bool) -> DocResult<PageDocSession> {
        let mut writer = seed_paragraphs(9, packed)?;
        writer.add_block("div", BlockSpec::Divider, Some("note"), Some(4), 3)?;
        let image = BlockSpec::Image {
            source_id: "blob".into(),
            caption: String::new(),
            width: 10.0,
            height: 10.0,
            xywh: None,
        };
        writer.add_block("img", image, Some("note"), None, 3)?;
        Ok(writer)
    }

    #[test]
    fn direct_selection_delete_matches_structural_updates_history_and_remote_replay() -> DocResult {
        let selections: [&[&str]; 9] = [
            &["p0"],
            &["p6"],
            &["div"],
            &["img"],
            &["p2", "p1"],
            &["p0", "p1", "p2", "p3", "div"],
            &["p2", "p3", "div", "p4", "p5"],
            &["p5", "p4", "div", "p3", "p2"],
            &["img", "p8", "p7", "p6", "p5"],
        ];
        for packed in [false, true] {
            let writer = seed_mixed(packed)?;
            for (ids, warm) in selections
                .iter()
                .flat_map(|ids| [(ids, false), (ids, true)])
            {
                let label = format!("{ids:?} packed={packed} warm={warm}");
                let selection = in_note(ids);
                let mut direct = replica(&writer, 22)?;
                let mut slow = replica(&writer, 22)?;
                let mut peers = [replica(&writer, 33)?, replica(&writer, 33)?];
                let mut typed = Vec::new();
                for page in [&mut direct, &mut slow] {
                    if warm {
                        page.structural_edit(1, |_| Ok(()))?;
                    }
                    page.read_page_snapshot()?;
                    typed.push(page.insert_text("root", "prop:title", 0, "x", 10)?.unwrap());
                }
                let before = direct.read_page_snapshot()?;

                let a = direct.delete_selected_blocks(&selection, None, 10)?;
                let b = delete_structurally(&mut slow, &selection, 10)?;
                assert_eq!(direct.has_validation_shadow(), warm, "{label}");
                assert_eq!(
                    direct.clean_topology.borrow().as_ref(),
                    Some(&direct.build_child_graph(true)?),
                    "{label}"
                );
                for ((peer, typed), commit) in peers.iter_mut().zip(&typed).zip([&a, &b]) {
                    peer.apply_remote_update_v1(&typed.update)?;
                    peer.apply_remote_update_v1(&commit.as_ref().unwrap().update)?;
                }
                assert_same_commit(a, b, &label);
                assert_eq!(
                    peers[0].encode_update_v1()?,
                    peers[1].encode_update_v1()?,
                    "{label}"
                );
                let after = direct.read_page_snapshot_uncached()?;
                assert!(ids.iter().all(|id| after.block(id).is_none()), "{label}");
                for page in [&direct, &slow, &peers[0]] {
                    assert_eq!(page.read_page_snapshot()?, after, "{label}");
                }

                // The delete is one undo step, apart from the title input at the same time.
                for (redo, expected) in [(false, &before), (true, &after), (false, &before)] {
                    for (page, peer) in [&mut direct, &mut slow].into_iter().zip(&mut peers) {
                        let commit = if redo { page.redo()? } else { page.undo()? }.unwrap();
                        peer.apply_remote_update_v1(&commit.update)?;
                        assert_eq!(&page.read_page_snapshot()?, expected, "{label}");
                        assert_eq!(&page.read_page_snapshot_uncached()?, expected, "{label}");
                        assert_eq!(&peer.read_page_snapshot()?, expected, "{label}");
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn subtree_leaf_delete_matches_structural_bytes_topology_and_history() -> DocResult {
        let seed = seed_paragraphs(4, true)?;
        let mut direct = replica(&seed, 22)?;
        let mut structural = replica(&seed, 22)?;
        for page in [&mut direct, &mut structural] {
            page.insert_text("root", "prop:title", 0, "x", 10)?;
            assert!(page.has_clean_single_parent_topology()?);
        }
        let state = direct.encode_state_vector_v1()?;
        let before = direct.read_page_snapshot()?;
        let edited = direct.delete_block_subtree("note", "p1", 10)?;
        let expected = structural.structural_edit(10, |page| {
            assert!(page.delete_block_subtree("note", "p1", 10)?.is_none());
            Ok(())
        })?;
        assert!(!direct.has_validation_shadow());
        assert_eq!(
            direct.clean_topology.borrow().as_ref(),
            Some(&direct.build_child_graph(true)?)
        );
        assert_same_commit(edited, expected, "delete subtree");
        assert_eq!(
            direct.encode_diff_v1(&state)?,
            structural.encode_diff_v1(&state)?
        );
        let after = direct.read_page_snapshot_uncached()?;
        assert!(after.block("p1").is_none());
        for (redo, snapshot) in [(false, &before), (true, &after)] {
            assert_eq!(direct.encode_update_v1()?, structural.encode_update_v1()?);
            assert_eq!(
                direct.export_doc_json()?.to_string(),
                structural.export_doc_json()?.to_string()
            );
            let (a, b) = if redo {
                (direct.redo()?, structural.redo()?)
            } else {
                (direct.undo()?, structural.undo()?)
            };
            assert_same_commit(a, b, if redo { "redo" } else { "undo" });
            assert_eq!(&direct.read_page_snapshot()?, snapshot);
            assert_eq!(&structural.read_page_snapshot()?, snapshot);
        }
        assert_eq!(direct.encode_update_v1()?, structural.encode_update_v1()?);
        assert_eq!(
            direct.export_doc_json()?.to_string(),
            structural.export_doc_json()?.to_string()
        );
        Ok(())
    }

    #[test]
    fn nested_subtree_delete_shares_the_outer_undo_step() -> DocResult {
        let mut page = replica(&seed_paragraphs(4, false)?, 22)?;
        let before = page.read_page_snapshot()?;
        let commits = page.local_commits();
        let commit = page.structural_edit(10, |page| {
            assert!(page.delete_block_subtree("note", "p1", 10)?.is_none());
            assert!(page.delete_block_subtree("note", "p2", 10)?.is_none());
            Ok(())
        })?;
        assert!(commit.is_some());
        assert_eq!(page.local_commits(), commits + 1);
        assert_eq!(page.unique_children("note")?, ["p0", "p3"]);
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_page_snapshot()?, before);
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn subtree_delete_fallback_keeps_numbering_descendants_sharing_and_errors() -> DocResult {
        let mut seed = seed_paragraphs(4, false)?;
        for (id, order) in [("one", 1), ("two", 2)] {
            seed.add_block(
                id,
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: id.into(),
                    checked: false,
                    order: Some(order),
                },
                Some("note"),
                None,
                0,
            )?;
        }
        seed.add_block("child", paragraph("child"), Some("p2"), None, 0)?;
        seed.add_block(
            "other",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            0,
        )?;

        for (id, raw, shared) in [
            ("one", false, false),
            ("p2", false, false),
            ("p1", true, false),
            ("p1", false, true),
        ] {
            let mut page = replica(&seed, 22)?;
            if shared {
                page.untracked_edit(|page| {
                    page.session.array_push(
                        &children_target("other"),
                        vec![SessionValue::Any(Any::String("p1".into()))],
                    )?;
                    Ok(())
                })?;
                page.clear_undo_history()?;
            }
            if raw {
                let _ = page.inner_mut();
            }
            let before = page.read_page_snapshot()?;
            let bytes = page.encode_update_v1()?;
            assert!(matches!(
                page.delete_block_subtree("root", id, 10),
                Err(DocError::InvalidState(_))
            ));
            assert_eq!(page.encode_update_v1()?, bytes);
            assert!(!page.can_undo());
            assert!(page.delete_block_subtree("note", id, 10)?.is_some());
            assert!(page.has_validation_shadow());
            let after = page.read_page_snapshot()?;
            assert!(
                !page
                    .unique_children("note")?
                    .iter()
                    .any(|child| child == id)
            );
            assert_eq!(after.block(id).is_some(), shared);
            if shared {
                assert_eq!(page.unique_children("other")?, ["p1"]);
            }
            if id == "one" {
                assert_eq!(page.numbered_order("two")?, Some(1));
            }
            if id == "p2" {
                assert!(after.block("child").is_none());
            }
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_snapshot()?, before);
        }
        Ok(())
    }

    /// Append the text item `aa` to the note, as a peer without array items for strings can.
    /// It takes two slots and reads as one child.
    fn append_two_unit_string_child(page: &mut PageDocSession) -> DocResult {
        page.add_block("aa", paragraph("wide"), None, None, 1)?;
        page.add_block("last", paragraph("last"), Some("note"), None, 1)?;
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        // The insert of `last` in the child array is the newest item of this client.
        let mut clock = state.get(&page.client_id()) - 1;
        let mut update = vec![1, 1, 99, 0, 0x84, page.client_id() as u8];
        while clock > 0x7f {
            update.push(clock as u8 | 0x80);
            clock >>= 7;
        }
        update.push(clock as u8);
        update.extend([2, b'a', b'a', 0]);
        page.apply_remote_update_v1(&update)?;
        assert_eq!(
            page.unique_children("note")?
                .last_chunk::<2>()
                .map(|ids| ids.each_ref().map(String::as_str)),
            Some(["last", "aa"])
        );
        Ok(())
    }

    #[test]
    fn direct_selection_delete_refuses_without_a_write_and_falls_back_to_the_structural_edit()
    -> DocResult {
        type Prepare = fn(&mut PageDocSession) -> DocResult;
        let five = ["p1", "p2", "p3", "p4", "p5"];
        let cases: Vec<(&str, Selection, Prepare)> = vec![
            ("gap", in_note(&["p1", "p3"]), |_| Ok(())),
            ("repeated id", in_note(&["p1", "p1"]), |_| Ok(())),
            ("repeated id and gap", in_note(&["p1", "p3", "p1"]), |_| {
                Ok(())
            }),
            ("missing id", in_note(&["p1", "ghost"]), |_| Ok(())),
            ("wrong parent", vec![("root".into(), "p1".into())], |_| {
                Ok(())
            }),
            ("empty selection", Vec::new(), |_| Ok(())),
            (
                "two parents",
                vec![("note".into(), "p7".into()), ("other".into(), "q".into())],
                |page| {
                    let note = BlockSpec::Note { xywh: None };
                    page.add_block("other", note, Some("root"), None, 1)?;
                    page.add_block("q", paragraph("q"), Some("other"), None, 1)?;
                    Ok(())
                },
            ),
            ("child", in_note(&["p1"]), |page| {
                page.add_block("child", paragraph("c"), Some("p1"), None, 1)?;
                Ok(())
            }),
            ("numbered", in_note(&["p1", "numbered"]), |page| {
                let list = BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: "one".into(),
                    checked: false,
                    order: Some(1),
                };
                page.add_block("numbered", list, Some("note"), Some(2), 1)?;
                Ok(())
            }),
            ("shared child", in_note(&["p1"]), |page| {
                let note = BlockSpec::Note { xywh: None };
                page.add_block("other", note, Some("root"), None, 1)?;
                page.untracked_edit(|page| {
                    let child = SessionValue::Any(Any::String("p1".into()));
                    page.session
                        .array_push(&children_target("other"), vec![child])?;
                    Ok(())
                })?;
                Ok(())
            }),
            (
                "wide string",
                in_note(&["p1"]),
                append_two_unit_string_child,
            ),
            (
                "wide string and many blocks",
                in_note(&five),
                append_two_unit_string_child,
            ),
            ("empty ID outside the selection", in_note(&five), |page| {
                page.untracked_edit(|page| {
                    page.session
                        .array_push(&children_target("note"), vec![SessionValue::Any("".into())])?;
                    Ok(())
                })?;
                Ok(())
            }),
            ("raw access", in_note(&["p1"]), |page| {
                let _ = page.inner_mut();
                Ok(())
            }),
            ("failed remote update", in_note(&["p1"]), |page| {
                assert!(page.apply_remote_update_v1(&[0xff, 0xff, 0xff]).is_err());
                Ok(())
            }),
        ];
        let writer = seed_paragraphs(8, false)?;
        for (name, selection, prepare) in cases {
            for warm_topology in [false, true] {
                let mut page = replica(&writer, 22)?;
                prepare(&mut page)?;
                page.session
                    .clear_stack_history(page.undo_stack_id, true, true)?;
                let clean = page.build_child_graph(true)?.is_clean_single_parent();
                if warm_topology {
                    assert_eq!(page.has_clean_single_parent_topology()?, clean, "{name}");
                } else {
                    page.clear_clean_topology();
                }
                let mut slow = replica(&page, 44)?;
                let mut peer = replica(&page, 44)?;
                let bytes = page.encode_update_v1()?;
                let commits = page.local_commits();
                assert!(
                    page.try_delete_selected_blocks_direct(&selection, 10, u32::MAX.into())?
                        .is_none(),
                    "{name}"
                );
                assert_eq!(page.encode_update_v1()?, bytes, "{name}");
                assert_eq!(page.local_commits(), commits, "{name}");
                assert!(!page.can_undo(), "{name}");
                if warm_topology && clean {
                    assert!(page.has_clean_topology(), "{name}");
                }

                delete_structurally(&mut slow, &selection, 10)?;
                if let Some(commit) = page.delete_selected_blocks(&selection, None, 10)? {
                    peer.apply_remote_update_v1(&commit.update)?;
                }
                let expected = slow.read_page_snapshot()?;
                assert_eq!(page.read_page_snapshot()?, expected, "{name}");
                assert_eq!(peer.read_page_snapshot()?, expected, "{name}");
                if name == "shared child" {
                    assert!(expected.block("p1").is_some());
                    assert_eq!(page.unique_children("other")?, ["p1"]);
                    assert!(!page.unique_children("note")?.contains(&"p1".to_owned()));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn selection_delete_with_a_fallback_paragraph_is_one_structural_undo_step() -> DocResult {
        let mut page = replica(&seed_paragraphs(2, false)?, 22)?;
        let before = page.read_page_snapshot()?;
        page.delete_selected_blocks(&in_note(&["p0", "p1"]), Some(("new", "note", 0)), 10)?
            .unwrap();
        assert!(page.has_validation_shadow());
        assert_eq!(page.unique_children("note")?, ["new"]);
        assert_eq!(page.read_editable_text("new")?.0.plain, "");
        page.undo()?.unwrap();
        assert_eq!(page.read_page_snapshot()?, before);
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn direct_selection_delete_fits_at_the_exact_item_limit_and_refuses_one_below() -> DocResult {
        let selection = in_note(&["p1", "p2"]);
        let mut page = replica(&seed_paragraphs(8, true)?, 22)?;
        assert!(page.has_clean_single_parent_topology()?);
        let before = page.encode_update_v1()?;
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        let limit = state.iter().map(|(_, clock)| *clock).sum::<u64>() + 2;
        assert!(
            page.try_delete_selected_blocks_direct(&selection, 10, limit - 1)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(page.has_clean_topology());
        assert!(
            page.try_delete_selected_blocks_direct(&selection, 10, limit)?
                .flatten()
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn direct_selection_delete_updates_an_unshared_snapshot_in_place_and_keeps_topology()
    -> DocResult {
        let writer = seed_paragraphs(60, true)?;
        for (first, count) in [(1, 1), (30, 1), (59, 1), (5, 50)] {
            for shared in [false, true] {
                let label = format!("first={first} count={count} shared={shared}");
                let mut page = replica(&writer, 22)?;
                let snapshot = page.read_page_snapshot_arc()?;
                let old = std::sync::Arc::as_ptr(&snapshot);
                let held = shared.then(|| snapshot.clone());
                drop(snapshot);
                let selection: Selection = (first..first + count)
                    .map(|i| ("note".to_owned(), format!("p{i}")))
                    .collect();
                page.delete_selected_blocks(&selection, None, 10)?.unwrap();
                assert!(!page.has_validation_shadow(), "{label}");
                assert!(page.has_clean_topology(), "{label}");
                let new = page.read_page_snapshot_arc()?;
                assert_eq!(std::sync::Arc::as_ptr(&new) == old, !shared, "{label}");
                assert_eq!(*new, page.read_page_snapshot_uncached()?, "{label}");
                drop((held, new));

                // The next delete starts from the kept topology.
                page.delete_selected_blocks(&in_note(&["p0"]), None, 11)?
                    .unwrap();
                assert!(!page.has_validation_shadow(), "{label}");
                assert_eq!(
                    page.read_page_snapshot()?,
                    page.read_page_snapshot_uncached()?,
                    "{label}"
                );
            }
        }
        Ok(())
    }
}

mod transaction;

use std::collections::BTreeSet;

use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp};

use crate::{DocError, DocResult, schema::BlockSpec};

use super::{
    ChildGraph, PageCommit, PageDocSession, SelectionSnapshot, any_to_normalized_json,
    block_target, child_values, children_target, descendants, split_delta,
};

impl PageDocSession {
    fn child_slot(graph: &ChildGraph, parent: &str, child: &str) -> DocResult<u64> {
        graph
            .get(parent)
            .and_then(|v| v.iter().position(|id| id == child))
            .map(|i| i as u64)
            .ok_or_else(|| DocError::InvalidState(format!("{child} is not a child of {parent}")))
    }

    pub fn delete_block_subtree(
        &mut self,
        parent_id: &str,
        block_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let (index, parent_had_dups, removed) = self.with_child_graph(true, |g| {
            let index = Self::child_slot(g.graph(), parent_id, block_id)?;
            let removed = g.removed_subtree(parent_id, index as usize, block_id);
            Ok((index, g.had_dups(parent_id), removed))
        })?;
        let was_numbered = self.numbered_order(block_id)?.is_some();
        self.structural_edit_keeping_graph(now_ms, move |page| {
            if parent_had_dups {
                page.dedup_children_in_tx(parent_id)?;
            }
            page.session
                .array_remove(&children_target(parent_id), index, 1)?;
            for id in &removed {
                page.session.map_remove(&page.blocks_target, id)?;
            }
            page.update_tx_child_graph(|g| g.remove_subtree(parent_id, index as usize, &removed));
            if was_numbered {
                page.correct_numbered_order_from(parent_id, index as usize, 1)?;
            }
            Ok(())
        })
    }

    fn parent_slot_with_dups(&self, id: &str) -> DocResult<(String, u64, bool)> {
        self.with_child_graph(false, |g| {
            let (p, slot) = g.parent_slot(id)?;
            Ok((p.to_owned(), slot, g.had_dups(p)))
        })
    }

    fn heading_level(&self, id: &str) -> DocResult<Option<u8>> {
        let block = block_target(id);
        if !matches!(
            self.session.get_map_value(&block, "sys:flavour")?,
            Some(SessionReadValue::Any(Any::String(f))) if f == "affine:paragraph"
        ) {
            return Ok(None);
        }
        Ok(match self.session.get_map_value(&block, "prop:type")? {
            Some(SessionReadValue::Any(Any::String(t))) => {
                crate::schema::ParagraphType::heading_level_str(&t)
            }
            _ => None,
        })
    }

    pub(super) fn numbered_order(&self, id: &str) -> DocResult<Option<i32>> {
        let block = block_target(id);
        let string_is = |key, expected: &str| -> DocResult<bool> {
            Ok(
                matches!(self.session.get_map_value(&block, key)?, Some(SessionReadValue::Any(Any::String(s))) if s == expected),
            )
        };
        if !string_is("sys:flavour", "affine:list")? || !string_is("prop:type", "numbered")? {
            return Ok(None);
        }
        let value = match self.session.get_map_value(&block, "prop:order")? {
            Some(SessionReadValue::Any(n)) => any_to_normalized_json(&n).as_f64().map(|n| n as i32),
            _ => None,
        };
        Ok(Some(value.unwrap_or(0)))
    }

    /// Renumber the run of numbered list items of `parent` starting at child `slot`, continuing
    /// a numbered item right before it or starting at `initial`.
    pub fn correct_numbered_order_from(
        &mut self,
        parent: &str,
        slot: usize,
        initial: i32,
    ) -> DocResult {
        let list = self.uncached_children(parent)?;
        let child = |page: &Self, i| page.child_at(parent, list.as_deref(), i);
        let Some(first) = child(self, slot) else {
            return Ok(());
        };
        if self.numbered_order(&first)?.is_none() {
            return Ok(());
        }
        let mut order = initial;
        if let Some(prev) = slot.checked_sub(1).and_then(|i| child(self, i))
            && let Some(previous) = self.numbered_order(&prev)?
        {
            if previous == 0 {
                self.session.map_set(
                    &block_target(&prev),
                    "prop:order".into(),
                    SessionValue::Any(Any::Integer(1)),
                )?;
            }
            order = previous.max(1).saturating_add(1);
        }
        let mut i = slot;
        while let Some(id) = child(self, i) {
            let Some(existing) = self.numbered_order(&id)? else {
                break;
            };
            if existing != order {
                self.session.map_set(
                    &block_target(&id),
                    "prop:order".into(),
                    SessionValue::Any(Any::Integer(order)),
                )?;
            }
            order = order.saturating_add(1);
            i += 1;
        }
        Ok(())
    }

    pub(super) fn numbered_child_order(&self, parent: &str, slot: usize) -> DocResult<Option<i32>> {
        let list = self.uncached_children(parent)?;
        let child = self.child_at(parent, list.as_deref(), slot);
        child.map_or(Ok(None), |id| self.numbered_order(&id))
    }

    pub fn dedent_block(&mut self, id: &str, now_ms: u64) -> DocResult<PageCommit> {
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
                .to_vec();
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

    pub fn remove_lifting_children(&mut self, id: &str, now_ms: u64) -> DocResult<PageCommit> {
        let (parent, index, parent_had_dups) = self.parent_slot_with_dups(id)?;
        let children = self.unique_children(id)?;
        let was_numbered = self.numbered_order(id)?.is_some();
        self.structural_edit(now_ms, move |page| {
            if parent_had_dups {
                page.dedup_children_in_tx(&parent)?;
            }
            page.session
                .array_remove(&children_target(&parent), index, 1)?;
            if !children.is_empty() {
                page.session.array_insert(
                    &children_target(&parent),
                    index,
                    child_values(&children),
                )?;
            }
            page.session.map_remove(&page.blocks_target, id)?;
            if was_numbered {
                page.correct_numbered_order_from(&parent, index as usize, 1)?;
            }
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
        let (index, old_had_dups, new_had_dups) = self.with_child_graph(true, |g| {
            let index = Self::child_slot(g.graph(), old_parent_id, block_id)?;
            let siblings = g
                .children(new_parent_id)
                .ok_or_else(|| DocError::BlockNotFound(new_parent_id.into()))?;
            if new_index > siblings.len() as u64 - u64::from(old_parent_id == new_parent_id)
                || (old_parent_id != new_parent_id && siblings.iter().any(|s| s == block_id))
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

    pub fn split_text_block(
        &mut self,
        block_id: &str,
        new_block_id: &str,
        split_utf16: u64,
        new_spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.split_text_block_with_collapsed(
            block_id,
            new_block_id,
            split_utf16,
            new_spec,
            false,
            now_ms,
        )
    }

    pub fn split_text_block_with_collapsed(
        &mut self,
        block_id: &str,
        new_block_id: &str,
        split_utf16: u64,
        new_spec: BlockSpec,
        locally_collapsed: bool,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let (graph, dup_parents) = self.child_graph_with_dups()?;
        if graph.contains_key(new_block_id) {
            return Err(DocError::InvalidState("duplicate block id".into()));
        }
        let children = graph
            .get(block_id)
            .ok_or_else(|| DocError::BlockNotFound(block_id.into()))?;
        let collapsed = locally_collapsed
            || matches!(
                self.session
                    .get_map_value(&block_target(block_id), "prop:collapsed")?,
                Some(SessionReadValue::Any(Any::True))
            );
        let is_page = matches!(self.session.get_map_value(&block_target(block_id),"sys:flavour")?,Some(SessionReadValue::Any(Any::String(f))) if f=="affine:page");
        let (parent, index) = if is_page {
            let mut note = None;
            for id in children {
                let b = block_target(id);
                if matches!(self.session.get_map_value(&b,"sys:flavour")?,Some(SessionReadValue::Any(Any::String(f))) if f=="affine:note")
                    && !matches!(self.session.get_map_value(&b,"prop:displayMode")?,Some(SessionReadValue::Any(Any::String(mode))) if mode=="edgeless")
                    && !matches!(
                        self.session.get_map_value(&b, "prop:hidden")?,
                        Some(SessionReadValue::Any(Any::True))
                    )
                {
                    note = Some(id.as_str());
                    break;
                }
            }
            (
                note.ok_or_else(|| {
                    DocError::InvalidState("page has no visible note to receive title text".into())
                })?,
                0,
            )
        } else if split_utf16 > 0 && !children.is_empty() && !collapsed {
            (block_id, 0)
        } else {
            let (parent, mut index) = graph
                .iter()
                .find_map(|(parent, children)| {
                    children
                        .iter()
                        .position(|id| id == block_id)
                        .map(|i| (parent.as_str(), i + 1))
                })
                .ok_or_else(|| DocError::InvalidState("split block has no parent".into()))?;
            if collapsed
                && let Some(level) = self.heading_level(block_id)?
                && let Some(siblings) = graph.get(parent)
            {
                while let Some(sib_id) = siblings.get(index) {
                    if self
                        .heading_level(sib_id)?
                        .is_some_and(|next| next <= level)
                    {
                        break;
                    }
                    index += 1;
                }
            }
            (parent, index)
        };
        let target = self.editable_text_target(block_id)?;
        let length = self.session.read_text_len(&target)?;
        let (_, tail) = split_delta(&self.session.read_text_delta(&target)?, split_utf16)?;
        let mut entries = new_spec.into_yblock_entries(new_block_id);
        let text = entries
            .iter_mut()
            .find(|(key, _)| key == "prop:text")
            .ok_or_else(|| DocError::InvalidState("split requires a text block".into()))?;
        text.1 = SessionValue::Text(tail);
        let parent_had_dups = dup_parents.contains(parent);
        let block_had_dups = dup_parents.contains(block_id);
        self.structural_edit(now_ms, |page| {
            if length > split_utf16 {
                page.session
                    .text_remove(&target, split_utf16, length - split_utf16)?;
            }
            page.session.map_set(
                &page.blocks_target,
                new_block_id.to_owned(),
                SessionValue::Map(entries),
            )?;
            if parent_had_dups {
                page.dedup_children_in_tx(parent)?;
            }
            page.session.array_insert(
                &children_target(parent),
                index as u64,
                vec![SessionValue::Any(Any::String(new_block_id.into()))],
            )?;
            if split_utf16 == 0 && !is_page && !children.is_empty() && !collapsed {
                if block_had_dups {
                    page.dedup_children_in_tx(block_id)?;
                }
                page.session
                    .array_remove(&children_target(block_id), 0, children.len() as u64)?;
                page.session
                    .array_push(&children_target(new_block_id), child_values(children))?;
            }
            page.correct_numbered_order_from(parent, index, 1)
        })
    }

    pub fn merge_with_previous_text_block(
        &mut self,
        target_id: &str,
        source_id: &str,
        source_parent_id: &str,
        now_ms: u64,
    ) -> DocResult<(u64, PageCommit)> {
        let graph = self.child_graph()?;
        Self::child_slot(&graph, source_parent_id, source_id)?;
        let join = self
            .session
            .read_text_len(&self.editable_text_target(target_id)?)?;
        let target = self.editable_text_target(target_id)?;
        let source = self.editable_text_target(source_id)?;
        let delta = self.session.read_text_delta(&source)?;
        let source_len = self.session.read_text_len(&source)?;
        let parent_flavour = self.read_unknown_block(source_parent_id)?.flavour;
        let target_is_page = self.read_unknown_block(target_id)?.flavour == "affine:page";
        let delta = if target_is_page {
            super::sanitize_single_line_delta(delta)
        } else {
            delta
        };
        let keep = target_is_page
            && parent_flavour == "affine:note"
            && graph[source_parent_id].len() == 1
            && graph[source_id].is_empty();
        let frame_children = (parent_flavour == "affine:edgeless-text"
            && graph[source_parent_id].iter().any(|id| id == target_id))
        .then_some(graph[source_parent_id].as_slice());
        let commit =
            self.join_paragraphs_with_capture(target_id, frame_children, now_ms, |page, time| {
                let mut append = vec![TextDeltaOp::Retain {
                    retain: join,
                    format: None,
                }];
                append.extend(delta);
                page.session.text_apply_delta(&target, &append)?;
                if keep {
                    page.session.text_remove(&source, 0, source_len)?;
                } else {
                    page.remove_lifting_children(source_id, time)?;
                }
                Ok(())
            })?;
        Ok((join, commit))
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
            super::sanitize_single_line_delta(tail)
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

    fn convert_with_initial_order(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        initial: i32,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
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
                list_type: crate::schema::ListType::Numbered,
                ..
            }
        );
        let old_flavour = self.block_flavour(id)?;
        let (old_children, parent, slot, parent_had_dups) = self.with_child_graph(true, |g| {
            let (old_children, _) = self.children_in(g, id)?;
            let (parent, slot) = g.parent_slot(id)?;
            Ok((old_children, parent.to_owned(), slot, g.had_dups(parent)))
        })?;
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
        self.structural_edit_keeping_graph(now_ms, |page| {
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
                if parent_had_dups {
                    page.dedup_children_in_tx(&parent)?;
                }
                page.add_block(replacement_id, spec, Some(&parent), Some(slot), now_ms)?;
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
                    .array_remove(&children_target(&parent), slot + 1, 1)?;
                page.session.map_remove(&page.blocks_target, id)?;
                if !old_children.is_empty() {
                    if accepts_children {
                        page.session.array_push(
                            &children_target(replacement_id),
                            child_values(&old_children),
                        )?;
                    } else {
                        page.session.array_insert(
                            &children_target(&parent),
                            slot + 1,
                            child_values(&old_children),
                        )?;
                    }
                }
                let (old, new) = ((slot as usize + 1, id), replacement_id);
                let children = (&old_children[..], accepts_children);
                page.update_tx_child_graph(|g| g.replace_block(&parent, old, new, children));
            }
            if numbered {
                page.correct_numbered_order_from(&parent, slot as usize, initial)?;
            }
            Ok(())
        })
    }
}

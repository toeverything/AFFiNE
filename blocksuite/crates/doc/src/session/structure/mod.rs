mod convert;
mod delete_range;
mod direct;
#[cfg(test)]
mod direct_tests;
mod paste_direct;
mod reparent;
#[cfg(test)]
mod tests_validation_undo;
mod text_batch;
mod transaction;

pub use paste_direct::LeafPaste;
use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp};

use crate::{DocError, DocResult, schema::BlockSpec};

use super::{
    ChildGraph, PageCommit, PageDocSession, SelectionSnapshot, TxChildGraph,
    any_to_normalized_json, block_target, child_values, children_target, descendants,
    history_origin::{DirectHistoryOp, HistorySpliceOrigin},
    sanitize_single_line_delta, split_delta,
};
#[cfg(test)]
use super::{HistoryGroupId, ResolvedSelection};

impl PageDocSession {
    fn child_slot(graph: &ChildGraph, parent: &str, child: &str) -> DocResult<u64> {
        graph
            .get(parent)
            .and_then(|v| v.iter().position(|id| id.as_ref() == child))
            .map(|i| i as u64)
            .ok_or_else(|| DocError::InvalidState(format!("{child} is not a child of {parent}")))
    }

    pub fn delete_block_subtree(
        &mut self,
        parent_id: &str,
        block_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() == 0
            && let Some(commit) = self.try_delete_selected_blocks_direct(
                &[(parent_id.to_owned(), block_id.to_owned())],
                now_ms,
                u32::MAX.into(),
            )?
        {
            return Ok(commit);
        }
        let (index, parent_had_dups, removed) = self.with_child_graph(true, |g| {
            let index = g.child_slot(parent_id, block_id)?;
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
        let new_spec = match self.try_split_text_block_direct(
            block_id,
            new_block_id,
            split_utf16,
            new_spec,
            locally_collapsed,
            now_ms,
        )? {
            direct::DirectOutcome::Committed(commit) => return Ok(commit),
            direct::DirectOutcome::Fallback(spec) => spec,
        };
        let (graph, dup_parents) = self.child_graph_with_dups()?;
        if graph.contains_key(new_block_id) {
            return Err(DocError::InvalidState("duplicate block id".into()));
        }
        let children = graph
            .get(block_id)
            .ok_or_else(|| DocError::BlockNotFound(block_id.into()))?;
        let prop_collapsed = matches!(
            self.session
                .get_map_value(&block_target(block_id), "prop:collapsed")?,
            Some(SessionReadValue::Any(Any::True))
        );
        let collapsed = locally_collapsed || prop_collapsed;
        let is_page = matches!(self.session.get_map_value(&block_target(block_id),"sys:flavour")?,Some(SessionReadValue::Any(Any::String(f))) if f=="affine:page");
        let heading_level = if is_page {
            None
        } else {
            self.heading_level(block_id)?
        };
        let is_collapsed_heading = collapsed && heading_level.is_some();
        let move_children_on_start_split =
            split_utf16 == 0 && !is_page && !children.is_empty() && !is_collapsed_heading;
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
                    note = Some(id.as_ref());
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
                .filter_map(|(parent, children)| {
                    children
                        .iter()
                        .position(|id| id.as_ref() == block_id)
                        .map(|i| (parent.as_ref(), i + 1))
                })
                .min_by_key(|(parent, _)| *parent)
                .ok_or_else(|| DocError::InvalidState("split block has no parent".into()))?;
            if collapsed
                && let Some(level) = heading_level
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
        if move_children_on_start_split && prop_collapsed {
            if let Some((_, value)) = entries.iter_mut().find(|(key, _)| key == "prop:collapsed") {
                *value = SessionValue::Any(Any::True);
            } else {
                entries.push(("prop:collapsed".into(), SessionValue::Any(Any::True)));
            }
        }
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
            if move_children_on_start_split {
                if block_had_dups {
                    page.dedup_children_in_tx(block_id)?;
                }
                page.session
                    .array_remove(&children_target(block_id), 0, children.len() as u64)?;
                page.session
                    .array_push(&children_target(new_block_id), child_values(children))?;
                if prop_collapsed {
                    page.session.map_set(
                        &block_target(block_id),
                        "prop:collapsed".into(),
                        SessionValue::Any(Any::False),
                    )?;
                }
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
        if let Some(result) = self.try_merge_with_previous_text_block_direct(
            target_id,
            source_id,
            source_parent_id,
            now_ms,
        )? {
            return Ok(result);
        }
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
            && graph[source_parent_id]
                .iter()
                .any(|id| id.as_ref() == target_id))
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
}

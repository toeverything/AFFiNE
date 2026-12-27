use std::{collections::BTreeSet, sync::Arc};

use y_octo::{
    Any, DocSession, PathSegment, SessionCommit, SessionOriginKind, SessionReadValue,
    SessionTxOrigin, SessionValue, TextDeltaOp, TypeTarget,
};

use crate::{
    DocError, DocResult,
    read::{DirectTopologyHint, DirectTopologyPatch},
    schema::{BlockSpec, ListType},
};

use super::{
    DirectHistoryOp, HistorySpliceOrigin, PageCommit, PageDocSession, SelectionSnapshot,
    TxChildGraph, block_target, split_delta,
};

pub(super) enum DirectOutcome<T, F> {
    Committed(T),
    Fallback(F),
}

fn commits_preserve_topology(commits: &[SessionCommit<SelectionSnapshot>]) -> bool {
    commits.iter().all(|commit| {
        matches!(
            commit.origin_kind,
            SessionOriginKind::LocalTransact
                | SessionOriginKind::Undo { .. }
                | SessionOriginKind::Redo { .. }
        ) && !commit.changed.is_empty()
            && commit.changed.iter().all(|change| {
                let Some(path) = change.path.as_ref() else {
                    return false;
                };
                if path.root != "blocks" {
                    return true;
                }
                match path.segments.as_slice() {
                    [PathSegment::Key(_), PathSegment::Key(field), ..] => field != "sys:children",
                    [PathSegment::Key(_)] => {
                        !change.keys.is_empty() && change.keys.iter().all(|k| k != "sys:children")
                    }
                    _ => false,
                }
            })
    })
}

impl PageDocSession {
    #[cfg(test)]
    pub(crate) fn has_clean_topology(&self) -> bool {
        self.clean_topology.borrow().is_some()
    }

    pub(in crate::session) fn clear_clean_topology(&self) {
        self.clean_topology.take();
        self.history_splice_origins.borrow_mut().clear();
    }

    pub(in crate::session) fn invalidate_clean_topology_for_commits(
        &self,
        commits: &[SessionCommit<SelectionSnapshot>],
    ) {
        if self.in_direct_topology_commit.get() {
            return;
        }
        self.history_splice_origins.borrow_mut().clear();
        if !commits_preserve_topology(commits) {
            self.clean_topology.take();
        }
    }

    pub(in crate::session) fn apply_topology_patch_to_clean_topology(
        &self,
        patch: &DirectTopologyPatch,
    ) {
        let mut slot = self.clean_topology.borrow_mut();
        let Some(graph) = slot.as_mut() else {
            return;
        };
        let ok = match patch {
            DirectTopologyPatch::Split {
                parent_id,
                slot,
                new_id,
                ..
            } => graph.add_block(new_id, Some(parent_id), Some((*slot + 1) as u64)),
            DirectTopologyPatch::Merge {
                source_parent_id,
                source_slot,
                source_id,
                ..
            } => graph.remove_subtree(
                source_parent_id,
                *source_slot,
                &BTreeSet::from([source_id.clone()]),
            ),
            DirectTopologyPatch::Reorder {
                parent_id,
                old_slot,
                new_slot,
            } => {
                let moved = graph
                    .children(parent_id)
                    .and_then(|children| children.get(*old_slot))
                    .cloned();
                moved.is_some_and(|id| {
                    graph.move_child(&id, parent_id, *old_slot, parent_id, *new_slot)
                })
            }
            DirectTopologyPatch::DeleteRange {
                parent_id,
                slot,
                edited_id,
                removed_ids,
                edited_after,
            } => {
                let first_remove = *slot + usize::from(edited_id.is_some() && !*edited_after);
                graph.remove_contiguous_leaves(parent_id, first_remove, removed_ids)
            }
            DirectTopologyPatch::InsertBatch {
                parent_id,
                slot,
                inserted_ids,
                before,
                ..
            } => {
                let first_insert = if *before { *slot } else { *slot + 1 };
                (first_insert as u64..)
                    .zip(inserted_ids)
                    .all(|(at, id)| graph.add_block(id, Some(parent_id), Some(at)))
            }
        };
        if !ok || !graph.is_clean_single_parent() {
            *slot = None;
        }
    }

    pub(super) fn take_clean_topology(&self) -> DocResult<Option<TxChildGraph>> {
        if let Some(graph) = self.clean_topology.take() {
            return Ok(Some(graph));
        }
        let graph = self.build_child_graph(true)?;
        Ok(graph.is_clean_single_parent().then_some(graph))
    }

    pub(super) fn store_clean_topology(&self, graph: TxChildGraph) {
        if self.session.tx_depth() == 0 && graph.is_clean_single_parent() {
            self.clean_topology.replace(Some(graph));
        }
    }

    pub(super) fn adjacent_has_numbered(
        &self,
        siblings: &[Arc<str>],
        prev_slot: Option<usize>,
        next_slot: usize,
    ) -> DocResult<bool> {
        for id in [
            prev_slot.and_then(|i| siblings.get(i)),
            siblings.get(next_slot),
        ]
        .into_iter()
        .flatten()
        {
            match self.numbered_order(id) {
                Ok(Some(_))
                | Err(DocError::Codec(
                    y_octo::JwstCodecError::ParentNotFound | y_octo::JwstCodecError::InvalidParent,
                )) => return Ok(true),
                Ok(None) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(false)
    }

    pub(in crate::session) fn run_direct_undo_step(
        &mut self,
        now_ms: u64,
        topology_hint: Option<DirectTopologyHint>,
        write: impl FnOnce(&mut DocSession<SelectionSnapshot>, &TypeTarget) -> DocResult,
    ) -> DocResult<PageCommit> {
        self.stop_capturing()?;
        self.advance_time(now_ms)?;
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let result = write(&mut self.session, &self.blocks_target);
        let commit = self.session.commit_tx();
        let stop_result = self.stop_capturing();
        if result.is_err() || commit.is_err() || stop_result.is_err() {
            *self.validation_shadow.get_mut() = None;
            if self.session.tx_depth() == 0 {
                self.registration_order.get_mut().raw_mutation = true;
            }
            self.invalidate_after_inner_mut();
        }
        stop_result?;
        result?;
        let commit = commit?;
        let preserve_history_origins = commit.is_some()
            && match &topology_hint {
                Some(DirectTopologyHint::History(_))
                | Some(DirectTopologyHint::DeleteRange { .. })
                | Some(DirectTopologyHint::InsertBatch { .. }) => true,
                Some(DirectTopologyHint::Reparent {
                    old_parent_id,
                    new_parent_id,
                    ..
                }) => old_parent_id == new_parent_id,
                _ => false,
            };
        if commit.is_some()
            && let Some(patch) = topology_hint
        {
            if !preserve_history_origins {
                self.history_splice_origins.borrow_mut().clear();
            }
            self.snapshot_cache
                .get_mut()
                .arm_direct_topology_hint(patch);
        }
        if preserve_history_origins {
            self.in_direct_topology_commit.set(true);
        }
        let recorded = self.record_commit(commit);
        self.in_direct_topology_commit.set(false);
        self.snapshot_cache.get_mut().clear_direct_topology_hint();
        Ok(recorded)
    }

    pub(super) fn try_split_text_block_direct(
        &mut self,
        block_id: &str,
        new_block_id: &str,
        split_utf16: u64,
        new_spec: BlockSpec,
        locally_collapsed: bool,
        now_ms: u64,
    ) -> DocResult<DirectOutcome<PageCommit, BlockSpec>> {
        if self.session.tx_depth() > 0
            || locally_collapsed
            || matches!(
                new_spec,
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    ..
                }
            )
        {
            return Ok(DirectOutcome::Fallback(new_spec));
        }
        if self
            .session
            .get_map_value(&self.blocks_target, new_block_id)?
            .is_some()
        {
            return Err(DocError::InvalidState("duplicate block id".into()));
        }
        if !matches!(
            self.session.get_map_value(&self.blocks_target, block_id)?,
            Some(SessionReadValue::Map(_))
        ) {
            return Ok(DirectOutcome::Fallback(new_spec));
        }
        if matches!(
            self.session
                .get_map_value(&block_target(block_id), "prop:collapsed")?,
            Some(SessionReadValue::Any(Any::True))
        ) || self.block_flavour(block_id)? == "affine:page"
            || self.numbered_order(block_id)?.is_some()
        {
            return Ok(DirectOutcome::Fallback(new_spec));
        }
        let Some(mut graph) = self.take_clean_topology()? else {
            return Ok(DirectOutcome::Fallback(new_spec));
        };
        let (parent, slot) = match graph.parent_slot(block_id) {
            Ok((parent, slot)) if graph.children(block_id).is_some_and(<[Arc<str>]>::is_empty) => {
                (parent.to_owned(), slot)
            }
            _ => {
                self.store_clean_topology(graph);
                return Ok(DirectOutcome::Fallback(new_spec));
            }
        };
        let insert_index = slot + 1;
        let siblings = graph.children(&parent).unwrap_or(&[]);
        if self.adjacent_has_numbered(
            siblings,
            (slot as usize).checked_sub(1),
            insert_index as usize,
        )? {
            self.store_clean_topology(graph);
            return Ok(DirectOutcome::Fallback(new_spec));
        }
        let Some(SessionReadValue::Array(arr_id)) = self
            .session
            .get_map_value(&block_target(&parent), "sys:children")?
        else {
            self.store_clean_topology(graph);
            return Ok(DirectOutcome::Fallback(new_spec));
        };
        let parent_children_target = TypeTarget::Identity(arr_id);
        let prep = (|| -> DocResult<_> {
            let target = self.editable_text_target(block_id)?;
            let length = self.session.read_text_len(&target)?;
            let (_, tail) = split_delta(&self.session.read_text_delta(&target)?, split_utf16)?;
            if split_utf16 > length {
                return Err(DocError::InvalidState("text offset outside block".into()));
            }
            let mut entries = new_spec.into_yblock_entries(new_block_id);
            let text = entries
                .iter_mut()
                .find(|(key, _)| key == "prop:text")
                .ok_or_else(|| DocError::InvalidState("split requires a text block".into()))?;
            text.1 = SessionValue::Text(tail);
            Ok((target, length, entries))
        })();
        let (target, length, entries) = match prep {
            Ok(prepared) => prepared,
            Err(err) => {
                self.store_clean_topology(graph);
                return Err(err);
            }
        };
        let can_record_origin = self.open_history_group.is_none();
        let hint = (!graph.is_referenced(new_block_id)).then(|| DirectTopologyPatch::Split {
            parent_id: parent.clone(),
            slot: slot as usize,
            edited_id: block_id.to_owned(),
            new_id: new_block_id.to_owned(),
        });
        let has_hint = hint.is_some();
        let commit = self.run_direct_undo_step(
            now_ms,
            hint.map(DirectTopologyHint::History),
            |session, blocks_target| {
                if length > split_utf16 {
                    session.text_remove(&target, split_utf16, length - split_utf16)?;
                }
                session.map_set(
                    blocks_target,
                    new_block_id.to_owned(),
                    SessionValue::Map(entries),
                )?;
                session.array_insert(
                    &parent_children_target,
                    insert_index,
                    vec![SessionValue::Any(Any::String(new_block_id.to_owned()))],
                )?;
                Ok(())
            },
        )?;
        if commit.is_some() {
            if can_record_origin && has_hint {
                self.history_splice_origins.borrow_mut().push_direct(
                    HistorySpliceOrigin::SplitMerge {
                        transient_id: new_block_id.to_owned(),
                        parent_id: parent.clone(),
                        survivor_id: block_id.to_owned(),
                        expected_op: DirectHistoryOp::Merge,
                    },
                );
            } else {
                self.history_splice_origins.borrow_mut().clear();
            }
        }
        if commit.is_some()
            && self.session.tx_depth() == 0
            && graph.add_block(new_block_id, Some(&parent), Some(insert_index))
        {
            self.store_clean_topology(graph);
        }
        Ok(DirectOutcome::Committed(commit))
    }

    pub(super) fn try_merge_with_previous_text_block_direct(
        &mut self,
        target_id: &str,
        source_id: &str,
        source_parent_id: &str,
        now_ms: u64,
    ) -> DocResult<Option<(u64, PageCommit)>> {
        if self.session.tx_depth() > 0 || target_id == source_id {
            return Ok(None);
        }
        let Ok(parent_flavour) = self.block_flavour(source_parent_id) else {
            return Ok(None);
        };
        if parent_flavour == "affine:edgeless-text" {
            return Ok(None);
        }
        let Ok(target_flavour) = self.block_flavour(target_id) else {
            return Ok(None);
        };
        if target_flavour == "affine:page" || self.numbered_order(source_id)?.is_some() {
            return Ok(None);
        }
        let Some(mut graph) = self.take_clean_topology()? else {
            return Ok(None);
        };
        let slot = match graph.parent_slot(source_id) {
            Ok((parent, slot))
                if parent == source_parent_id
                    && graph
                        .children(source_id)
                        .is_some_and(<[Arc<str>]>::is_empty) =>
            {
                slot
            }
            _ => {
                self.store_clean_topology(graph);
                return Ok(None);
            }
        };
        let siblings = graph.children(source_parent_id).unwrap_or(&[]);
        if self.adjacent_has_numbered(
            siblings,
            (slot as usize).checked_sub(1),
            slot as usize + 1,
        )? {
            self.store_clean_topology(graph);
            return Ok(None);
        }
        let Some(SessionReadValue::Array(arr_id)) = self
            .session
            .get_map_value(&block_target(source_parent_id), "sys:children")?
        else {
            self.store_clean_topology(graph);
            return Ok(None);
        };
        let parent_children_target = TypeTarget::Identity(arr_id);
        let prep = (|| -> DocResult<_> {
            let target = self.editable_text_target(target_id)?;
            let source = self.editable_text_target(source_id)?;
            let join = self.session.read_text_len(&target)?;
            let delta = self.session.read_text_delta(&source)?;
            Ok((target, join, delta))
        })();
        let (target, join, delta) = match prep {
            Ok(prepared) => prepared,
            Err(err) => {
                self.store_clean_topology(graph);
                return Err(err);
            }
        };
        if !delta
            .iter()
            .all(|op| matches!(op, TextDeltaOp::Insert { .. }))
        {
            self.store_clean_topology(graph);
            return Ok(None);
        }
        let append = if delta.is_empty() {
            Vec::new()
        } else {
            let mut ops = Vec::with_capacity(delta.len() + 1);
            if join > 0 {
                ops.push(TextDeltaOp::Retain {
                    retain: join,
                    format: None,
                });
            }
            ops.extend(delta);
            ops
        };
        let can_record_origin = self.open_history_group.is_none();
        let hint = DirectTopologyPatch::Merge {
            target_id: target_id.to_owned(),
            source_parent_id: source_parent_id.to_owned(),
            source_slot: slot as usize,
            source_id: source_id.to_owned(),
        };
        let commit = self.run_direct_undo_step(
            now_ms,
            Some(DirectTopologyHint::History(hint)),
            |session, blocks_target| {
                if !append.is_empty() {
                    session.text_apply_delta(&target, &append)?;
                }
                session.array_remove(&parent_children_target, slot, 1)?;
                session.map_remove(blocks_target, source_id)?;
                Ok(())
            },
        )?;
        if commit.is_some() {
            if can_record_origin {
                self.history_splice_origins.borrow_mut().push_direct(
                    HistorySpliceOrigin::SplitMerge {
                        transient_id: source_id.to_owned(),
                        parent_id: source_parent_id.to_owned(),
                        survivor_id: target_id.to_owned(),
                        expected_op: DirectHistoryOp::Split,
                    },
                );
            } else {
                self.history_splice_origins.borrow_mut().clear();
            }
        }
        if commit.is_some()
            && self.session.tx_depth() == 0
            && graph.remove_subtree(
                source_parent_id,
                slot as usize,
                &BTreeSet::from([source_id.to_owned()]),
            )
        {
            self.store_clean_topology(graph);
        }
        Ok(Some((join, commit)))
    }
}

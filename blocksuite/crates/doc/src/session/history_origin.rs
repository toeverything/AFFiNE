//! Records of direct edits whose undo and redo can reuse the cached snapshot.

use std::collections::VecDeque;

use y_octo::SessionCommit;

use crate::read::{DirectTopologyPatch, SnapshotReadCache};

use super::{PageDocSession, SelectionSnapshot};

const MAX_HISTORY_SPLICE_ORIGINS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) enum DirectHistoryOp {
    Split,
    Merge,
}

impl DirectHistoryOp {
    pub(in crate::session) fn inverse(self) -> Self {
        match self {
            Self::Split => Self::Merge,
            Self::Merge => Self::Split,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::session) enum HistorySpliceOrigin {
    SplitMerge {
        transient_id: String,
        parent_id: String,
        survivor_id: String,
        expected_op: DirectHistoryOp,
    },
    /// The first edit moved `block_id` from `before_slot` to `after_slot` in `parent_id`.
    Reorder {
        parent_id: String,
        block_id: String,
        before_slot: usize,
        after_slot: usize,
    },
    /// The first edit inserted `inserted_ids` beside `anchor_id` in `parent_id`.
    BatchInsert {
        parent_id: String,
        anchor_id: String,
        inserted_ids: Vec<String>,
        anchor_changed: bool,
        before: bool,
    },
    /// The first edit removed `removed_ids` from `parent_id`.
    /// `anchor_id` is the surviving adjacent leaf (`anchor_before == true` when `removed_ids`
    /// started at slot 0 and `anchor_id` was the following sibling).
    BatchDelete {
        parent_id: String,
        edited_id: Option<String>,
        removed_ids: Vec<String>,
        anchor_id: String,
        anchor_before: bool,
    },
}

impl HistorySpliceOrigin {
    /// Classify a batch history step (`BatchInsert` or `BatchDelete`) against `commit` and
    /// live CRDT state in `page`.
    pub(in crate::session) fn classify_batch(
        &self,
        cache: &SnapshotReadCache,
        page: &PageDocSession,
        commit: &SessionCommit<SelectionSnapshot>,
        redo: bool,
    ) -> Option<DirectTopologyPatch> {
        match self {
            Self::BatchInsert {
                parent_id,
                anchor_id,
                inserted_ids,
                anchor_changed,
                before,
            } => {
                if redo {
                    let slot = cache.matches_history_insert_batch(
                        page,
                        commit,
                        parent_id,
                        anchor_id,
                        inserted_ids,
                        *anchor_changed,
                        *before,
                    )?;
                    Some(DirectTopologyPatch::InsertBatch {
                        parent_id: parent_id.clone(),
                        slot,
                        anchor_id: anchor_id.clone(),
                        inserted_ids: inserted_ids.clone(),
                        anchor_changed: *anchor_changed,
                        before: *before,
                    })
                } else {
                    let edited_id = anchor_changed.then(|| anchor_id.clone());
                    let edited_after = *before && *anchor_changed;
                    let slot = cache.matches_history_delete_range(
                        page,
                        commit,
                        parent_id,
                        edited_id.as_deref(),
                        inserted_ids,
                        edited_after,
                    )?;
                    Some(DirectTopologyPatch::DeleteRange {
                        parent_id: parent_id.clone(),
                        slot,
                        edited_id,
                        removed_ids: inserted_ids.clone(),
                        edited_after,
                    })
                }
            }
            Self::BatchDelete {
                parent_id,
                edited_id,
                removed_ids,
                anchor_id,
                anchor_before,
            } => {
                if redo {
                    let slot = cache.matches_history_delete_range(
                        page,
                        commit,
                        parent_id,
                        edited_id.as_deref(),
                        removed_ids,
                        false,
                    )?;
                    Some(DirectTopologyPatch::DeleteRange {
                        parent_id: parent_id.clone(),
                        slot,
                        edited_id: edited_id.clone(),
                        removed_ids: removed_ids.clone(),
                        edited_after: false,
                    })
                } else {
                    let anchor_changed = edited_id.is_some();
                    if *anchor_before && anchor_changed {
                        return None;
                    }
                    let slot = cache.matches_history_insert_batch(
                        page,
                        commit,
                        parent_id,
                        anchor_id,
                        removed_ids,
                        anchor_changed,
                        *anchor_before,
                    )?;
                    Some(DirectTopologyPatch::InsertBatch {
                        parent_id: parent_id.clone(),
                        slot,
                        anchor_id: anchor_id.clone(),
                        inserted_ids: removed_ids.clone(),
                        anchor_changed,
                        before: *anchor_before,
                    })
                }
            }
            Self::SplitMerge { .. } | Self::Reorder { .. } => None,
        }
    }
}

#[derive(Default)]
pub(in crate::session) struct HistorySpliceOriginTable {
    undo_origins: VecDeque<HistorySpliceOrigin>,
    redo_origins: VecDeque<HistorySpliceOrigin>,
}

impl HistorySpliceOriginTable {
    fn push_bounded(stack: &mut VecDeque<HistorySpliceOrigin>, origin: HistorySpliceOrigin) {
        stack.push_back(origin);
        while stack.len() > MAX_HISTORY_SPLICE_ORIGINS {
            stack.pop_front();
        }
    }

    pub(in crate::session) fn push_direct(&mut self, origin: HistorySpliceOrigin) {
        Self::push_bounded(&mut self.undo_origins, origin);
        self.redo_origins.clear();
    }

    pub(in crate::session) fn pop_for_history(
        &mut self,
        redo: bool,
    ) -> Option<HistorySpliceOrigin> {
        if redo {
            self.redo_origins.pop_back()
        } else {
            self.undo_origins.pop_back()
        }
    }

    pub(in crate::session) fn push_after_history(
        &mut self,
        redo: bool,
        origin: HistorySpliceOrigin,
    ) {
        let target = if redo {
            &mut self.undo_origins
        } else {
            &mut self.redo_origins
        };
        Self::push_bounded(target, origin);
    }

    pub(in crate::session) fn clear(&mut self) {
        self.undo_origins.clear();
        self.redo_origins.clear();
    }
}

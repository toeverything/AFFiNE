//! Descriptions of the direct structural commits that the snapshot cache can apply.

/// A checked change of one child list that a caller can also apply to its own layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectTopologyPatch {
    Split {
        parent_id: String,
        slot: usize,
        edited_id: String,
        new_id: String,
    },
    Merge {
        target_id: String,
        source_parent_id: String,
        source_slot: usize,
        source_id: String,
    },
    /// One leaf moved between two slots of its parent. `new_slot` counts the children
    /// without the moved leaf.
    Reorder {
        parent_id: String,
        old_slot: usize,
        new_slot: usize,
    },
    /// A contiguous range of leaves removed from one parent.
    /// When `edited_id` is `Some` and `edited_after` is `false`, `edited_id` sits at `slot`
    /// and `removed_ids` followed it.
    /// When `edited_id` is `Some` and `edited_after` is `true`, `removed_ids` started at `slot`
    /// and `edited_id` immediately followed `removed_ids` (shifting to `slot` after removal).
    /// When `edited_id` is `None`, `removed_ids` started at `slot`.
    DeleteRange {
        parent_id: String,
        slot: usize,
        edited_id: Option<String>,
        removed_ids: Vec<String>,
        edited_after: bool,
    },
    /// A batch of leaves inserted before or after `anchor_id`, which sat at `slot` before the edit.
    InsertBatch {
        parent_id: String,
        slot: usize,
        anchor_id: String,
        inserted_ids: Vec<String>,
        anchor_changed: bool,
        before: bool,
    },
}

// The cache applies `Reorder`, `DeleteRange`, and `InsertBatch` patches from history through
// their dedicated direct hints.
pub(crate) enum DirectTopologyHint {
    History(DirectTopologyPatch),
    DeleteRange {
        parent_id: String,
        edited_id: Option<String>,
        removed_ids: Vec<String>,
        edited_after: bool,
    },
    Reparent {
        old_parent_id: String,
        new_parent_id: String,
        moved_id: String,
        old_slot: usize,
        new_slot: usize,
    },
    InsertBatch {
        parent_id: String,
        anchor_id: String,
        inserted_ids: Vec<String>,
        anchor_changed: bool,
        before: bool,
    },
}

impl DirectTopologyHint {
    pub(in crate::read) fn expects_new_split(&self, id: &str) -> bool {
        matches!(self, Self::History(DirectTopologyPatch::Split { new_id, .. }) if new_id == id)
    }
}

impl DirectTopologyPatch {
    pub(super) fn parent_id(&self) -> &str {
        match self {
            Self::Split { parent_id, .. }
            | Self::Reorder { parent_id, .. }
            | Self::DeleteRange { parent_id, .. }
            | Self::InsertBatch { parent_id, .. } => parent_id,
            Self::Merge {
                source_parent_id, ..
            } => source_parent_id,
        }
    }
}

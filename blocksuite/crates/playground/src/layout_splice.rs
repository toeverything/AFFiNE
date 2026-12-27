//! One-shot structural splice hints for Page-mode [`FlowLayout`] updates.

use std::{collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::BlockSpec,
};
use ui::Window;

use crate::{
    PlaygroundView,
    block_flow::{FlowInput, FlowLayout, FlowStructuralSplice, TextPreedit},
    layout_cache::LayoutKey,
};

#[cfg(test)]
thread_local! {
    pub(crate) static DELETE_RANGE_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static REORDER_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REPARENT_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARAGRAPH_KIND_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static INSERT_BATCH_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlowSpliceOp {
    Split {
        edited_id: String,
        new_id: String,
    },
    Merge {
        target_id: String,
        removed_id: String,
    },
    DeleteRange {
        edited_id: Option<String>,
        removed_ids: Vec<String>,
        edited_after: bool,
    },
    Reparent {
        inner_id: String,
        block_id: String,
        indented: bool,
    },
    ParagraphKind {
        parent_id: String,
        slot: usize,
        block_id: String,
    },
    InsertBatch {
        anchor_id: String,
        inserted_ids: Vec<String>,
        before: bool,
    },
    Reorder {
        old_slot: usize,
        new_slot: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowSpliceHint {
    pub(crate) epoch: u64,
    pub(crate) old_doc_rev: u64,
    pub(crate) new_doc_rev: u64,
    pub(crate) parent_id: String,
    pub(crate) slot: usize,
    pub(crate) op: FlowSpliceOp,
}

impl FlowSpliceHint {
    pub(crate) fn as_flow_splice(&self) -> FlowStructuralSplice<'_> {
        match &self.op {
            FlowSpliceOp::Split { edited_id, new_id } => FlowStructuralSplice::Split {
                parent_id: &self.parent_id,
                slot: self.slot,
                edited_id,
                new_id,
            },
            FlowSpliceOp::Merge {
                target_id,
                removed_id,
            } => FlowStructuralSplice::Merge {
                parent_id: &self.parent_id,
                slot: self.slot,
                target_id,
                removed_id,
            },
            FlowSpliceOp::DeleteRange {
                edited_id,
                removed_ids,
                edited_after,
            } => FlowStructuralSplice::DeleteRange {
                parent_id: &self.parent_id,
                slot: self.slot,
                edited_id: edited_id.as_deref(),
                removed_ids,
                edited_after: *edited_after,
            },
            FlowSpliceOp::Reparent {
                inner_id,
                block_id,
                indented,
            } => FlowStructuralSplice::Reparent {
                note_id: &self.parent_id,
                inner_id,
                block_id,
                inner_slot: self.slot,
                indented: *indented,
            },
            FlowSpliceOp::ParagraphKind {
                parent_id,
                slot,
                block_id,
            } => FlowStructuralSplice::ParagraphKind {
                parent_id,
                slot: *slot,
                block_id,
            },
            FlowSpliceOp::InsertBatch {
                anchor_id,
                inserted_ids,
                before,
            } => FlowStructuralSplice::InsertBatch {
                parent_id: &self.parent_id,
                slot: self.slot,
                anchor_id,
                inserted_ids,
                before: *before,
            },
            FlowSpliceOp::Reorder { old_slot, new_slot } => FlowStructuralSplice::Reorder {
                parent_id: &self.parent_id,
                old_slot: *old_slot,
                new_slot: *new_slot,
            },
        }
    }
}

/// Report whether `node` is an unfolded leaf block eligible for a structural splice hint.
pub(crate) fn is_unfolded_leaf_node(node: &BlockNode, local_collapsed: &BTreeSet<String>) -> bool {
    node.children.is_empty() && is_unfolded_node(node, local_collapsed)
}

fn is_unfolded_node(node: &BlockNode, local_collapsed: &BTreeSet<String>) -> bool {
    !local_collapsed.contains(&node.id)
        && !matches!(
            node.content,
            BlockContent::Paragraph {
                collapsed: true,
                ..
            } | BlockContent::List {
                collapsed: true,
                ..
            }
        )
}

/// Locate a direct child `block_id` of a top-level Page-visible `affine:note`.
pub(crate) fn top_level_note_slot(
    snapshot: &PageSnapshot,
    block_id: &str,
) -> Option<(String, usize)> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if child.is_edgeless_only()
            || !matches!(child.content, BlockContent::Note { hidden: false, .. })
        {
            continue;
        }
        if let Some(slot) = child.children.iter().position(|n| n.id == block_id) {
            return Some((child.id.clone(), slot));
        }
    }
    None
}

/// Build a one-shot `DeleteRange` layout splice candidate when `start_id`, `intermediate`, and
/// `end_id` are contiguous unfolded leaf children of the same top-level Page-visible `affine:note`.
pub(crate) fn delete_range_splice_candidate(
    snapshot: &PageSnapshot,
    local_collapsed: &BTreeSet<String>,
    start_id: &str,
    end_id: &str,
    intermediate: &[String],
) -> Option<(String, usize, FlowSpliceOp)> {
    if start_id == end_id {
        return None;
    }
    let root = snapshot.root.as_ref()?;
    for note in &root.children {
        if note.is_edgeless_only()
            || !matches!(note.content, BlockContent::Note { hidden: false, .. })
        {
            continue;
        }
        let Some(slot) = note.children.iter().position(|n| n.id == start_id) else {
            continue;
        };
        let removed_len = intermediate.len().checked_add(1)?;
        let range_end = slot.checked_add(1)?.checked_add(removed_len)?;
        if range_end > note.children.len() {
            return None;
        }
        if !is_unfolded_leaf_node(&note.children[slot], local_collapsed) {
            return None;
        }
        let mut removed_ids = Vec::with_capacity(removed_len);
        for (offset, mid_id) in intermediate.iter().enumerate() {
            let child = &note.children[slot + 1 + offset];
            if child.id != *mid_id || !is_unfolded_leaf_node(child, local_collapsed) {
                return None;
            }
            removed_ids.push(mid_id.clone());
        }
        let end_child = &note.children[slot + 1 + intermediate.len()];
        if end_child.id != end_id || !is_unfolded_leaf_node(end_child, local_collapsed) {
            return None;
        }
        removed_ids.push(end_id.to_owned());
        return Some((
            note.id.clone(),
            slot,
            FlowSpliceOp::DeleteRange {
                edited_id: Some(start_id.to_owned()),
                removed_ids,
                edited_after: false,
            },
        ));
    }
    None
}

/// Hold only the IDs needed to find the same blocks after the edit.
pub(crate) fn reparent_splice_candidate(
    root: &BlockNode,
    parent: &BlockNode,
    grandparent: Option<&BlockNode>,
    slot: usize,
    outdent: bool,
    local_collapsed: &BTreeSet<String>,
) -> Option<(String, usize, FlowSpliceOp)> {
    let (note, inner, inner_slot) = if outdent {
        if slot + 1 != parent.children.len() {
            return None;
        }
        let note = grandparent?;
        let inner_slot = note.children.iter().position(|node| node.id == parent.id)?;
        (note, parent, inner_slot)
    } else {
        let inner_slot = slot.checked_sub(1)?;
        (parent, parent.children.get(inner_slot)?, inner_slot)
    };
    let block = parent.children.get(slot)?;
    if !note.is_page_visible_note()
        || !root.children.iter().any(|node| node.id == note.id)
        || !is_unfolded_node(inner, local_collapsed)
        || !is_unfolded_leaf_node(block, local_collapsed)
    {
        return None;
    }
    Some((
        note.id.clone(),
        inner_slot,
        FlowSpliceOp::Reparent {
            inner_id: inner.id.clone(),
            block_id: block.id.clone(),
            indented: !outdent,
        },
    ))
}

impl LayoutKey {
    pub(crate) fn same_except_doc_rev(&self, other: &Self) -> bool {
        self.draft_hash == other.draft_hash
            && self.db_revision == other.db_revision
            && self.table_focus_hash == other.table_focus_hash
            && self.images_rev == other.images_rev
            && self.members_key == other.members_key
            && self.slots == other.slots
            && self.environment == other.environment
    }
}

/// The view revisions before a Page edit.
#[derive(Clone, Copy)]
pub(crate) struct SpliceBase {
    epoch: u64,
    doc_rev: u64,
    env_rev: u64,
    had_dirty_text: bool,
}

pub(crate) struct ParagraphKindSplice {
    base: SpliceBase,
    op: FlowSpliceOp,
}

pub(crate) struct DeleteSelectionSplice {
    base: SpliceBase,
    parent_id: String,
    slot: usize,
    removed_ids: Vec<String>,
    old_children_len: usize,
    old_title: String,
    expected_prev_id: Option<String>,
    expected_next_id: Option<String>,
}

pub(crate) struct ReorderSplice {
    base: SpliceBase,
    parent_id: String,
    old_slot: usize,
    new_slot: usize,
}

fn page_title_plain(snapshot: &PageSnapshot) -> Option<&str> {
    match &snapshot.root.as_ref()?.content {
        BlockContent::Page { title } => Some(title.plain.as_str()),
        _ => None,
    }
}

impl PlaygroundView {
    /// Build a candidate for anchorless `DeleteRange` when all selected `(parent_id, id)` pairs
    /// form a contiguous range of unfolded leaf children under one top-level Page-visible note.
    pub(crate) fn delete_selection_splice_candidate(
        &self,
        snapshot: &PageSnapshot,
        top_selected: &[(String, String)],
        has_fallback: bool,
    ) -> Option<DeleteSelectionSplice> {
        if self.mode != crate::PlaygroundMode::Page || has_fallback || top_selected.is_empty() {
            return None;
        }
        let parent_id = &top_selected[0].0;
        if top_selected.iter().any(|(p, _)| p != parent_id) {
            return None;
        }
        let root = snapshot.root.as_ref()?;
        let old_title = page_title_plain(snapshot)?.to_owned();
        let note = root.children.iter().find(|child| {
            child.id == *parent_id
                && !child.is_edgeless_only()
                && matches!(child.content, BlockContent::Note { hidden: false, .. })
        })?;
        if note.children.len() <= top_selected.len() {
            return None;
        }
        let selected: std::collections::HashSet<&str> =
            top_selected.iter().map(|(_, id)| id.as_str()).collect();
        if selected.len() != top_selected.len() {
            return None;
        }
        let anchor = note
            .children
            .iter()
            .position(|n| n.id == top_selected[0].1)?;
        let mut min_slot = anchor;
        while min_slot > 0 && selected.contains(note.children[min_slot - 1].id.as_str()) {
            min_slot -= 1;
        }
        let mut max_slot = anchor;
        while max_slot + 1 < note.children.len()
            && selected.contains(note.children[max_slot + 1].id.as_str())
        {
            max_slot += 1;
        }
        if max_slot - min_slot + 1 != selected.len() {
            return None;
        }
        if !note.children[min_slot..=max_slot]
            .iter()
            .all(|n| is_unfolded_leaf_node(n, &self.flow.local_collapsed))
        {
            return None;
        }
        let removed_ids = note.children[min_slot..=max_slot]
            .iter()
            .map(|n| n.id.clone())
            .collect();
        let expected_prev_id = min_slot
            .checked_sub(1)
            .and_then(|i| note.children.get(i))
            .map(|n| n.id.clone());
        let expected_next_id = note.children.get(max_slot + 1).map(|n| n.id.clone());
        Some(DeleteSelectionSplice {
            base: self.splice_base(),
            parent_id: parent_id.clone(),
            slot: min_slot,
            removed_ids,
            old_children_len: note.children.len(),
            old_title,
            expected_prev_id,
            expected_next_id,
        })
    }

    /// Arm an anchorless `DeleteRange` hint after `did_edit` once the new snapshot proves every
    /// selected block was deleted, no fallback was added, and the title did not change.
    pub(crate) fn arm_delete_selection_splice(&mut self, candidate: Option<DeleteSelectionSplice>) {
        let Some(c) = candidate else {
            return;
        };
        if self.mode != crate::PlaygroundMode::Page || self.env_rev != c.base.env_rev {
            return;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return;
        };
        if page_title_plain(snapshot) != Some(c.old_title.as_str()) {
            return;
        }
        let Some(note) = snapshot.root.as_ref().and_then(|root| {
            root.children.iter().find(|child| {
                child.id == c.parent_id
                    && !child.is_edgeless_only()
                    && matches!(child.content, BlockContent::Note { hidden: false, .. })
            })
        }) else {
            return;
        };
        if note.children.len() + c.removed_ids.len() != c.old_children_len {
            return;
        }
        let prev_matches = c
            .slot
            .checked_sub(1)
            .and_then(|i| note.children.get(i))
            .map(|n| n.id.as_str())
            == c.expected_prev_id.as_deref();
        let next_matches =
            note.children.get(c.slot).map(|n| n.id.as_str()) == c.expected_next_id.as_deref();
        if !prev_matches || !next_matches {
            return;
        }
        self.arm_flow_splice_hint(
            c.base.epoch,
            c.base.doc_rev,
            c.base.had_dirty_text,
            Some((
                c.parent_id,
                c.slot,
                FlowSpliceOp::DeleteRange {
                    edited_id: None,
                    removed_ids: c.removed_ids,
                    edited_after: false,
                },
            )),
        );
    }

    /// Build a candidate for same-parent single-leaf reorder under a top-level Page-visible note.
    pub(crate) fn reorder_splice_candidate(
        &self,
        snapshot: &PageSnapshot,
        parent_id: &str,
        old_slot: usize,
        new_slot: usize,
    ) -> Option<ReorderSplice> {
        if self.mode != crate::PlaygroundMode::Page || old_slot == new_slot {
            return None;
        }
        let root = snapshot.root.as_ref()?;
        let note = root.children.iter().find(|child| {
            child.id == parent_id
                && !child.is_edgeless_only()
                && matches!(child.content, BlockContent::Note { hidden: false, .. })
        })?;
        if old_slot >= note.children.len() || new_slot >= note.children.len() {
            return None;
        }
        Some(ReorderSplice {
            base: self.splice_base(),
            parent_id: parent_id.to_owned(),
            old_slot,
            new_slot,
        })
    }

    /// Arm a `Reorder` hint after `did_edit` when the mode and environment revision did not change.
    pub(crate) fn arm_reorder_splice(&mut self, candidate: Option<ReorderSplice>) {
        let Some(c) = candidate else {
            return;
        };
        if self.mode != crate::PlaygroundMode::Page || self.env_rev != c.base.env_rev {
            return;
        }
        self.arm_flow_splice_hint(
            c.base.epoch,
            c.base.doc_rev,
            c.base.had_dirty_text,
            Some((
                c.parent_id,
                c.old_slot.min(c.new_slot),
                FlowSpliceOp::Reorder {
                    old_slot: c.old_slot,
                    new_slot: c.new_slot,
                },
            )),
        );
    }
    /// Take a hint from the current Page layout before a paragraph changes type.
    pub(crate) fn paragraph_kind_splice_candidate<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        spec: &BlockSpec,
        locate: impl FnOnce() -> Option<(&'a BlockNode, usize)>,
    ) -> Option<ParagraphKindSplice> {
        let BlockSpec::Paragraph { paragraph_type, .. } = spec else {
            return None;
        };
        if self.mode != crate::PlaygroundMode::Page
            || self.pending_flow_splice.is_some()
            || !self.dirty_text.as_ref().is_some_and(BTreeSet::is_empty)
            || !matches!(
                self.shown_preedit,
                crate::editor_session::ShownPreedit::None
            )
            || self.editor.preedit.is_some()
        {
            return None;
        }
        let (key, _) = self.layout.as_ref()?;
        if key.doc_rev != self.doc_rev {
            return None;
        }
        let (parent, slot) = locate()?;
        let node = parent.children.get(slot)?;
        if !parent.is_page_visible_note()
            || !snapshot
                .root
                .as_ref()?
                .children
                .iter()
                .any(|n| std::ptr::eq(n, parent))
            || !matches!(node.content, BlockContent::Paragraph { kind, collapsed: false, .. }
                if kind != *paragraph_type)
        {
            return None;
        }
        Some(ParagraphKindSplice {
            base: self.splice_base(),
            op: FlowSpliceOp::ParagraphKind {
                parent_id: parent.id.clone(),
                slot,
                block_id: node.id.clone(),
            },
        })
    }

    pub(crate) fn arm_paragraph_kind_splice(
        &mut self,
        candidate: Option<ParagraphKindSplice>,
        committed: bool,
    ) {
        if let Some(ParagraphKindSplice { base, op }) = candidate.filter(|_| committed)
            && let FlowSpliceOp::ParagraphKind {
                parent_id, slot, ..
            } = &op
            && self.mode == crate::PlaygroundMode::Page
            && self.env_rev == base.env_rev
        {
            self.arm_flow_splice_hint(
                base.epoch,
                base.doc_rev,
                base.had_dirty_text,
                Some((parent_id.clone(), *slot, op)),
            );
        }
    }

    /// Take an insert hint for a divider next to a top-level text leaf.
    pub(crate) fn divider_splice_candidate(
        &self,
        snapshot: &PageSnapshot,
        parent: &BlockNode,
        slot: usize,
        before: bool,
        inserted_ids: Vec<String>,
    ) -> Option<(SpliceBase, String, usize, FlowSpliceOp)> {
        let (key, _) = self.layout.as_ref()?;
        let node = parent.children.get(slot)?;
        if self.mode != crate::PlaygroundMode::Page
            || key.doc_rev != self.doc_rev
            || self.pending_flow_splice.is_some()
            || !self.dirty_text.as_ref().is_some_and(BTreeSet::is_empty)
            || self.editor.preedit.is_some()
            || !matches!(
                self.shown_preedit,
                crate::editor_session::ShownPreedit::None
            )
            || !parent.is_page_visible_note()
            || !snapshot
                .root
                .as_ref()?
                .children
                .iter()
                .any(|n| std::ptr::eq(n, parent))
            || node.is_edgeless_only()
            || !is_unfolded_leaf_node(node, &self.flow.local_collapsed)
            || node.heading_level().is_some()
            || !matches!(
                node.content,
                BlockContent::Paragraph { .. }
                    | BlockContent::List {
                        kind: blocksuite_playground_doc::schema::ListType::Bulleted
                            | blocksuite_playground_doc::schema::ListType::Todo,
                        ..
                    }
            )
        {
            return None;
        }
        Some((
            self.splice_base(),
            parent.id.clone(),
            slot,
            FlowSpliceOp::InsertBatch {
                anchor_id: node.id.clone(),
                inserted_ids,
                before,
            },
        ))
    }

    /// Arm a divider insert hint after the document commit.
    pub(crate) fn arm_divider_splice(
        &mut self,
        candidate: Option<(SpliceBase, String, usize, FlowSpliceOp)>,
        committed: bool,
    ) {
        if let Some((base, parent, slot, op)) = candidate.filter(|_| committed)
            && self.mode == crate::PlaygroundMode::Page
            && self.env_rev == base.env_rev
        {
            self.arm_flow_splice_hint(
                base.epoch,
                base.doc_rev,
                base.had_dirty_text,
                Some((parent, slot, op)),
            );
        }
    }

    /// Read the revisions before an edit. Read them after any layout pass that the edit needs,
    /// because that pass clears the dirty text.
    pub(crate) fn splice_base(&self) -> SpliceBase {
        SpliceBase {
            epoch: self.doc_epoch,
            doc_rev: self.doc_rev,
            env_rev: self.env_rev,
            had_dirty_text: self.dirty_text.as_ref().is_some_and(|s| !s.is_empty()),
        }
    }

    /// Arm `candidate` after a committed Page-mode paste when the environment did not change.
    pub(crate) fn arm_paste_splice_hint(
        &mut self,
        base: SpliceBase,
        candidate: Option<(String, usize, FlowSpliceOp)>,
    ) {
        if candidate.is_some()
            && self.mode == crate::PlaygroundMode::Page
            && self.env_rev == base.env_rev
        {
            self.arm_flow_splice_hint(base.epoch, base.doc_rev, base.had_dirty_text, candidate);
        }
    }

    /// Arm a one-shot structural splice hint after a committed edit.
    pub(crate) fn arm_flow_splice_hint(
        &mut self,
        old_epoch: u64,
        old_doc_rev: u64,
        had_dirty_text: bool,
        candidate: Option<(String, usize, FlowSpliceOp)>,
    ) {
        if had_dirty_text
            || self.doc_epoch != old_epoch
            || self.doc_rev != old_doc_rev.saturating_add(1)
        {
            self.pending_flow_splice = None;
            return;
        }
        self.pending_flow_splice = candidate.map(|(parent_id, slot, op)| FlowSpliceHint {
            epoch: old_epoch,
            old_doc_rev,
            new_doc_rev: self.doc_rev,
            parent_id,
            slot,
            op,
        });
    }
}

/// Try to reuse `previous` via single-block in-place relayout or one-shot structural splice.
/// Returns `Some(layout)` on success, or `None` after adding any laid-out body count to `refused`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_reuse_or_splice_layout(
    flow: &mut crate::block_flow::BlockFlow,
    doc_epoch: u64,
    dirty: Option<&BTreeSet<String>>,
    splice_hint: Option<FlowSpliceHint>,
    previous: Option<(LayoutKey, Rc<FlowLayout>)>,
    key: &LayoutKey,
    flow_input: &FlowInput<'_>,
    window: &Window,
    text_preedit: Option<&TextPreedit>,
    has_preedit: bool,
    preedit_hide_range: Option<(&str, usize)>,
    extra_dirty: bool,
    refused: &mut usize,
) -> Option<Rc<FlowLayout>> {
    match (dirty, splice_hint, previous) {
        (None, Some(hint), Some((old_key, previous_layout))) => {
            if has_preedit
                || extra_dirty
                || doc_epoch != hint.epoch
                || old_key.doc_rev != hint.old_doc_rev
                || key.doc_rev != hint.new_doc_rev
                || !old_key.same_except_doc_rev(key)
            {
                return None;
            }
            match flow.relayout_structural_splice(
                previous_layout,
                flow_input,
                window,
                hint.as_flow_splice(),
                key.environment.phone_calendar_can_add,
                text_preedit,
            ) {
                Ok(layout) => {
                    #[cfg(test)]
                    match hint.op {
                        FlowSpliceOp::DeleteRange { .. } => {
                            DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                        }
                        FlowSpliceOp::Reorder { .. } => {
                            REORDER_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                        }
                        FlowSpliceOp::Reparent { .. } => {
                            REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                        }
                        FlowSpliceOp::ParagraphKind { .. } => {
                            PARAGRAPH_KIND_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                        }
                        FlowSpliceOp::InsertBatch { .. } => {
                            INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                        }
                        _ => {}
                    }
                    Some(layout)
                }
                Err((_, laid_out)) => {
                    *refused += laid_out;
                    None
                }
            }
        }
        (None, None, Some((old_key, previous_layout)))
            if !extra_dirty && old_key.same_except_doc_rev(key) =>
        {
            let (Some((parent_id, slot)), Some(preedit)) = (preedit_hide_range, text_preedit)
            else {
                return None;
            };
            match flow.relayout_preedit_hide_range(
                previous_layout,
                flow_input,
                window,
                parent_id,
                slot,
                key.environment.phone_calendar_can_add,
                preedit,
            ) {
                Ok(layout) => {
                    #[cfg(test)]
                    PREEDIT_HIDE_RANGE_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
                    Some(layout)
                }
                Err((_, laid_out)) => {
                    *refused += laid_out;
                    None
                }
            }
        }
        (Some(set), _, Some((_, previous_layout))) => {
            if let Ok(mut layout) = Rc::try_unwrap(previous_layout) {
                match flow.relayout_in_place(
                    &mut layout,
                    flow_input,
                    window,
                    set,
                    key.environment.phone_calendar_can_add,
                    text_preedit,
                ) {
                    Ok(()) => return Some(Rc::new(layout)),
                    Err(laid_out) => *refused += laid_out,
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions, div, prelude::*, px};

    use crate::{
        DocState, HOME_PAGE_ID, PageSlot, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
        layout_splice::{
            DELETE_RANGE_LAYOUT_SPLICE_HITS, FlowSpliceOp, INSERT_BATCH_LAYOUT_SPLICE_HITS,
            REORDER_LAYOUT_SPLICE_HITS, REPARENT_LAYOUT_SPLICE_HITS,
        },
    };

    fn seeded_page(count: usize) -> DocState {
        let mut state = DocState::new("splice-e2e", 99).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Splice Test", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Splice Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        for i in 0..count {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} body text"),
                },
                Some("note"),
                None,
                (i + 3) as u64,
            )
            .unwrap();
        }
        page.add_block(
            "h1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Heading".into(),
            },
            Some("note"),
            None,
            (count + 10) as u64,
        )
        .unwrap();
        page.add_block(
            "num0",
            BlockSpec::List {
                list_type: ListType::Numbered,
                checked: false,
                text: "numbered".into(),
                order: Some(1),
            },
            Some("note"),
            None,
            (count + 11) as u64,
        )
        .unwrap();
        page.add_block(
            "urlp",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "https://example.com".into(),
            },
            Some("note"),
            None,
            (count + 12) as u64,
        )
        .unwrap();
        page.add_block(
            "tail",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "final paragraph".into(),
            },
            Some("note"),
            None,
            (count + 13) as u64,
        )
        .unwrap();
        state
    }

    #[test]
    fn enter_and_backspace_splice_hit_fast_path_and_fall_back_on_guards() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(seeded_page(80), cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let _ = view.ensure_layout(width, w).unwrap();

                // 1. Hot Enter in middle paragraph -> structural splice fast path (<= 2 blocks laid out).
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p40", 9)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let spliced = view.ensure_layout(width, w).unwrap();
                assert!(view.pending_flow_splice.is_none());
                assert!(
                    spliced.stats.laid_out <= 2,
                    "expected structural splice <= 2 laid_out, got {}",
                    spliced.stats.laid_out
                );
                let new_id = view
                    .editor
                    .selection
                    .as_ref()
                    .unwrap()
                    .focus
                    .block_id
                    .clone();
                // Drop the external strong Rc so Backspace exercises the exclusive Rc::try_unwrap fast path.
                drop(spliced);

                // 2. Hot Backspace at start of newly split block -> merge splice fast path (<= 1 block).
                view.edit_key("backspace", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let merged = view.ensure_layout(width, w).unwrap();
                assert!(
                    merged.stats.laid_out <= 1,
                    "expected merge splice <= 1 laid_out, got {}",
                    merged.stats.laid_out
                );
                assert!(merged.block(&new_id).is_none());

                // 2b. Shared strong Rc holder (e.g. PageFind) forces fail-closed fallback without panicking.
                let _shared_holder = merged;
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p40", 9)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                let shared_fallback = view.ensure_layout(width, w).unwrap();
                assert!(view.pending_flow_splice.is_none());
                assert_eq!(
                    shared_fallback.stats.laid_out + shared_fallback.stats.reused,
                    shared_fallback.blocks.len()
                );
                drop(_shared_holder);
                drop(shared_fallback);
                view.edit_key("backspace", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // 3. Bare URL Enter -> must NOT arm splice hint.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("urlp", 19)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_none());
                let _ = view.ensure_layout(width, w).unwrap();

                // 4. Two consecutive unlaid-out Enters -> second invalidates hint and falls back cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                view.edit_key("enter", false, w, cx).unwrap();
                let fallback = view.ensure_layout(width, w).unwrap();
                assert!(fallback.blocks.len() > 80);

                // 5. Undo clears hint and lays out cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p20", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                view.history(false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_none());
                let _ = view.ensure_layout(width, w).unwrap();

                // 6. Heading Enter & Numbered list Enter fall back cleanly.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("h1", 3)));
                view.edit_key("enter", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("num0", 4)));
                view.edit_key("enter", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // 7. Page slots + Enter/Backspace at tail keeps zero drift.
                let slot = PageSlot::new(40.0, 1, |_, _| {
                    div().h(px(40.0)).w_full().into_any_element()
                });
                let footer = PageSlot::new(32.0, 2, |_, _| {
                    div().h(px(32.0)).w_full().into_any_element()
                });
                view.set_page_slots(Some(slot), None);
                view.set_page_footer_slot(Some(footer));
                let before_tail = view.ensure_layout(width, w).unwrap();
                let before_h = before_tail.height;
                drop(before_tail);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("tail", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                let after_split = view.ensure_layout(width, w).unwrap();
                assert!(after_split.stats.laid_out <= 2);
                assert!(after_split.height > before_h);
                drop(after_split);
                view.edit_key("backspace", false, w, cx).unwrap();
                let after_merge = view.ensure_layout(width, w).unwrap();
                assert!(after_merge.stats.laid_out <= 1);
                assert_eq!(after_merge.height, before_h);
            })
            .unwrap();
        });
    }

    #[test]
    fn backspace_merge_lifting_indented_child_reflows_to_top_level_width() {
        let mut state = DocState::new("splice-lift-child", 101).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Lift Child", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Lift Child".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "alpha".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "b",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "beta".into(),
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        // Long text near wrap boundary so width `W - 24` vs `W` changes line wrapping and height.
        page.add_block(
            "c",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "word ".repeat(36),
            },
            Some("b"),
            None,
            5,
        )
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let before = view.ensure_layout(width, w).unwrap();
                let c_before = before.block("c").unwrap();
                assert!(c_before.x > 0.0, "c must start indented under b");
                assert!(c_before.args.width < width);
                drop(before);

                // Exclusive hot layout: press Backspace at start of B to merge B into A and lift C.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("b", 0)));
                view.edit_key("backspace", false, w, cx).unwrap();
                assert!(
                    view.pending_flow_splice.is_none(),
                    "merging a parent with children must not arm splice hint"
                );
                let got = view.ensure_layout(width, w).unwrap();
                let c_got = got.block("c").unwrap();
                assert_eq!(c_got.x, 0.0);
                assert_eq!(c_got.args.list_depth, 0);
                assert_eq!(c_got.args.width, width);

                // Compare against a fresh full BlockFlow::layout() pass.
                let snapshot = view.snapshot.clone().unwrap();
                let mut fresh_flow = crate::block_flow::BlockFlow::new();
                let offset_at = view.utc_offset_resolver();
                let doc_dir = view
                    .custom_doc_directory
                    .as_deref()
                    .unwrap_or(&view.default_doc_directory);
                let (_, utc_offset_minutes) = view.local_calendar_clock();
                let fresh_input = crate::block_flow::FlowInput {
                    typography: Some(view.editor_typography.clone()),
                    snapshot: &snapshot,
                    width,
                    theme: view.theme,
                    page_titles: &view.page_titles,
                    images: &view.images,
                    pdf_previews: Some(&view.pdf_previews),
                    doc_directory: Some(doc_dir),
                    equation_draft: None,
                    env_rev: view.env_rev,
                    direction: w.layout_direction(),
                    locale: view.locale,
                    form_factor: view.form_factor,
                    default_code_line_numbers: view.default_code_line_numbers,
                    utc_offset_minutes,
                    utc_offset_at: Some(&offset_at),
                };
                let want =
                    fresh_flow.layout_with_title_slot(&fresh_input, w, None, None, false, None);
                let c_want = want.block("c").unwrap();
                assert_eq!(got.height, want.height);
                assert_eq!(c_got.rect(), c_want.rect());
                assert_eq!(c_got.args, c_want.args);
                let len = c_got.body.plain.encode_utf16().count() as u64;
                for off in [0, len / 2, len] {
                    let caret = crate::rich_text::CaretPosition {
                        utf16_offset: off,
                        affinity: crate::rich_text::WrapAffinity::Downstream,
                    };
                    assert_eq!(c_got.caret_rect(caret), c_want.caret_rect(caret));
                }
                let r = c_got.rect();
                assert_eq!(
                    got.hit_document(r.x + 8.0, r.y + 8.0),
                    want.hit_document(r.x + 8.0, r.y + 8.0)
                );
            })
            .unwrap();
        });
    }

    fn fresh_full_layout(
        view: &PlaygroundView,
        width: f32,
        w: &ui::Window,
    ) -> crate::block_flow::FlowLayout {
        let snapshot = view.snapshot.clone().unwrap();
        let mut fresh_flow = crate::block_flow::BlockFlow::new();
        let offset_at = view.utc_offset_resolver();
        let doc_dir = view
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&view.default_doc_directory);
        let (_, utc_offset_minutes) = view.local_calendar_clock();
        let fresh_input = crate::block_flow::FlowInput {
            typography: Some(view.editor_typography.clone()),
            snapshot: &snapshot,
            width,
            theme: view.theme,
            page_titles: &view.page_titles,
            images: &view.images,
            pdf_previews: Some(&view.pdf_previews),
            doc_directory: Some(doc_dir),
            equation_draft: None,
            env_rev: view.env_rev,
            direction: w.layout_direction(),
            locale: view.locale,
            form_factor: view.form_factor,
            default_code_line_numbers: view.default_code_line_numbers,
            utc_offset_minutes,
            utc_offset_at: Some(&offset_at),
        };
        let mut want = fresh_flow.layout_with_title_slot(&fresh_input, w, None, None, false, None);
        view.page_slots.heights(width).make_room(&mut want);
        want
    }

    fn assert_flow_parity(
        got: &crate::block_flow::FlowLayout,
        want: &crate::block_flow::FlowLayout,
        check_ids: &[&str],
        label: &str,
    ) {
        assert_eq!(got.height, want.height, "{label}: height");
        assert_eq!(got.blocks.len(), want.blocks.len(), "{label}: block len");
        for (i, (g, w)) in got.blocks.iter().zip(&want.blocks).enumerate() {
            assert_eq!(g.block_id, w.block_id, "{label}: block[{i}] id");
            assert_eq!(g.x, w.x, "{label}: block[{i}] x");
            assert_eq!(g.y, w.y, "{label}: block[{i}] y");
            assert_eq!(g.body.width, w.body.width, "{label}: block[{i}] width");
            assert_eq!(g.body.height, w.body.height, "{label}: block[{i}] height");
            assert_eq!(
                g.has_gutter_chevron, w.has_gutter_chevron,
                "{label}: block[{i}] chevron"
            );
        }
        for &id in check_ids {
            let g = got.block(id).unwrap();
            let w = want.block(id).unwrap();
            let len = g.body.plain.encode_utf16().count() as u64;
            for off in [0, len / 2, len] {
                let caret = crate::rich_text::CaretPosition {
                    utf16_offset: off,
                    affinity: crate::rich_text::WrapAffinity::Downstream,
                };
                assert_eq!(
                    g.caret_rect(caret),
                    w.caret_rect(caret),
                    "{label}: caret {id}"
                );
            }
            let r = g.rect();
            assert_eq!(
                got.hit_document(r.x + 8.0, r.y + 8.0),
                want.hit_document(r.x + 8.0, r.y + 8.0),
                "{label}: hit {id}"
            );
        }
    }

    fn page_for_reparent(count: usize) -> DocState {
        let mut state = DocState::new("reparent-layout", 103).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Reparent layout", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.inner_mut()
            .begin_tx(y_octo::SessionTxOrigin::Untracked)
            .unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Reparent layout".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        for i in 0..count {
            page.add_block(
                format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "An editable paragraph.".into(),
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
        }
        page.inner_mut().commit_tx().unwrap();
        state
    }

    fn press_tab(
        view: &mut PlaygroundView,
        shift: bool,
        w: &mut ui::Window,
        cx: &mut ui::Context<PlaygroundView>,
    ) {
        view.editor_key_down(
            &ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    key: "tab".into(),
                    key_char: None,
                    modifiers: ui::Modifiers {
                        shift,
                        ..Default::default()
                    },
                },
                is_held: false,
                prefer_character_input: false,
            },
            w,
            cx,
        );
    }

    #[test]
    fn tab_and_shift_tab_preserve_page_slots_and_match_full_layout() {
        let _audio = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
                .unwrap();
            win.update(cx, |view, w, cx| {
                view.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                let header = PageSlot::new(40.0, 1, |_, _| div().h(px(40.0)).into_any_element());
                let footer = PageSlot::new(32.0, 2, |_, _| div().h(px(32.0)).into_any_element());
                view.set_page_slots(Some(header), None);
                view.set_page_footer_slot(Some(footer));
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                for (count, i, direction) in [
                    (9998, 1, ui::LayoutDirection::Ltr),
                    (9998, 5000, ui::LayoutDirection::Ltr),
                    (9998, 9997, ui::LayoutDirection::Ltr),
                    (8, 4, ui::LayoutDirection::Rtl),
                ] {
                    view.set_document(page_for_reparent(count), cx);
                    w.with_layout_direction(direction, |w| {
                        let target = format!("p{i}");
                        let inner = format!("p{}", i - 1);
                        let initial = view.ensure_layout(width, w).unwrap();
                        let block_slot = initial.position(&target).unwrap();
                        let block_ptr = initial.blocks.as_ptr();
                        drop(initial);
                        view.editor.selection =
                            Some(DocumentSelection::caret(DocPoint::new(&target, 3)));
                        let start_hits = REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get());
                        for (step, shift) in [false, true, false].into_iter().enumerate() {
                            press_tab(view, shift, w, cx);
                            assert!(matches!(
                                view.pending_flow_splice.as_ref().map(|hint| &hint.op),
                                Some(FlowSpliceOp::Reparent { indented, .. }) if *indented != shift
                            ));
                            let snapshot = view.snapshot.as_ref().unwrap();
                            let parent = if shift { "note" } else { inner.as_str() };
                            assert!(
                                snapshot
                                    .block(parent)
                                    .unwrap()
                                    .children
                                    .iter()
                                    .any(|node| node.id == target)
                            );
                            let got = view.ensure_layout(width, w).unwrap();
                            let want = fresh_full_layout(view, width, w);
                            assert_flow_parity(&got, &want, &[&inner, &target], &target);
                            assert_eq!(got.position(&target), Some(block_slot));
                            assert_eq!(got.blocks.as_ptr(), block_ptr);
                            assert_eq!(got.blocks[block_slot].args, want.blocks[block_slot].args);
                            assert_eq!(
                                view.editor.selection.as_ref().unwrap().focus,
                                DocPoint::new(&target, 3)
                            );
                            assert_eq!(
                                REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get()),
                                start_hits + step + 1
                            );
                        }
                    });
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn tab_layout_splice_falls_back_on_shared_layout_stale_revision_and_uncollapse() {
        let _audio = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
                .unwrap();
            win.update(cx, |view, w, cx| {
                view.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                for guard in ["shared", "two-edits", "uncollapse", "document-fold"] {
                    let mut doc = page_for_reparent(8);
                    if guard == "document-fold" {
                        doc.workspace
                            .page_mut(HOME_PAGE_ID)
                            .unwrap()
                            .set_block_prop(
                                "p3",
                                "prop:collapsed",
                                y_octo::SessionValue::Any(y_octo::Any::True),
                                2,
                            )
                            .unwrap();
                    }
                    view.set_document(doc, cx);
                    if guard == "uncollapse" {
                        view.flow.local_collapsed.insert("p3".into());
                    }
                    let initial = view.ensure_layout(width, w).unwrap();
                    let shared = (guard == "shared").then(|| initial.clone());
                    let old_rect = initial.block("p4").unwrap().rect();
                    drop(initial);
                    let hits = REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get());
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p4", 3)));
                    press_tab(view, false, w, cx);
                    if guard == "two-edits" {
                        view.editor.selection =
                            Some(DocumentSelection::caret(DocPoint::new("p6", 3)));
                        press_tab(view, false, w, cx);
                        let hint = view.pending_flow_splice.as_ref().unwrap();
                        assert_ne!(view.layout.as_ref().unwrap().0.doc_rev, hint.old_doc_rev);
                    } else if matches!(guard, "uncollapse" | "document-fold") {
                        assert!(view.pending_flow_splice.is_none());
                        assert!(!view.flow.local_collapsed.contains("p3"));
                    }
                    let got = view.ensure_layout(width, w).unwrap();
                    let want = fresh_full_layout(view, width, w);
                    assert_flow_parity(&got, &want, &["p3", "p4", "p6"], guard);
                    assert_eq!(
                        REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get()),
                        hits,
                        "{guard}"
                    );
                    if let Some(shared) = shared {
                        assert_eq!(shared.block("p4").unwrap().rect(), old_rect);
                        assert!(!Rc::ptr_eq(&got, &shared));
                    }
                    assert_ne!(got.block("p4").unwrap().rect(), old_rect);
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn delete_range_splice_e2e_positions_shared_rc_and_fallback_matrix() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                // 1. Head / mid / tail with K = 1, 49, 500 on a large document.
                let mut state = DocState::new("del-splice-large", 201).unwrap();
                state
                    .workspace
                    .create_page(HOME_PAGE_ID, "Delete Splice", 1)
                    .unwrap();
                let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "root",
                    BlockSpec::Page {
                        title: "Delete Splice".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    2,
                )
                .unwrap();
                for i in 0..1_200usize {
                    page.add_block(
                        &format!("p{i}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("paragraph {i} content"),
                        },
                        Some("note"),
                        None,
                        (i + 3) as u64,
                    )
                    .unwrap();
                }
                view.set_document(state, cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;

                let cases = [
                    ("head_k1", "p0", "p1", vec!["p0", "p2"]),
                    ("mid_k49", "p400", "p449", vec!["p399", "p400", "p450"]),
                    ("tail_k500", "p699", "p1199", vec!["p698", "p699"]),
                ];
                for (name, start_id, end_id, check_ids) in cases {
                    let before = view.ensure_layout(width, w).unwrap();
                    let old_blocks_ptr = before.blocks.as_ptr();
                    drop(before);

                    let sel = DocumentSelection {
                        anchor: DocPoint::new(start_id, 4),
                        focus: DocPoint::new(end_id, 6),
                    };
                    view.replace_selection(sel, "", w, cx).unwrap();
                    assert!(
                        matches!(
                            view.pending_flow_splice.as_ref().map(|h| &h.op),
                            Some(super::FlowSpliceOp::DeleteRange { .. })
                        ),
                        "{name}: expected DeleteRange splice hint"
                    );
                    let got = view.ensure_layout(width, w).unwrap();
                    assert!(view.pending_flow_splice.is_none());
                    assert_eq!(
                        got.blocks.as_ptr(),
                        old_blocks_ptr,
                        "{name}: expected in-place Vec<FlowBlock> splice reuse"
                    );
                    assert!(
                        got.stats.laid_out <= 1,
                        "{name}: expected <= 1 laid out, got {}",
                        got.stats.laid_out
                    );
                    let want = fresh_full_layout(view, width, w);
                    assert_flow_parity(&got, &want, &check_ids, name);
                    drop(got);
                }

                // 2. Shared external Rc holder forces safe fallback leaving old Rc untouched.
                let shared = view.ensure_layout(width, w).unwrap();
                let shared_len = shared.blocks.len();
                let shared_height = shared.height;
                let shared_p10_y = shared.block("p10").unwrap().y;
                let sel = DocumentSelection {
                    anchor: DocPoint::new("p10", 3),
                    focus: DocPoint::new("p15", 5),
                };
                view.replace_selection(sel, "", w, cx).unwrap();
                let after_shared = view.ensure_layout(width, w).unwrap();
                assert_eq!(shared.blocks.len(), shared_len);
                assert_eq!(shared.height, shared_height);
                assert_eq!(shared.block("p10").unwrap().y, shared_p10_y);
                let want_shared = fresh_full_layout(view, width, w);
                assert_flow_parity(
                    &after_shared,
                    &want_shared,
                    &["p9", "p10", "p16"],
                    "shared_rc",
                );
                drop(shared);
                drop(after_shared);

                // 3. Undo & Redo after DeleteRange stay exact.
                view.history(false, w, cx).unwrap();
                let after_undo = view.ensure_layout(width, w).unwrap();
                let want_undo = fresh_full_layout(view, width, w);
                assert_flow_parity(&after_undo, &want_undo, &["p10", "p15"], "undo");
                drop(after_undo);

                view.history(true, w, cx).unwrap();
                let after_redo = view.ensure_layout(width, w).unwrap();
                let want_redo = fresh_full_layout(view, width, w);
                assert_flow_parity(&after_redo, &want_redo, &["p10", "p16"], "redo");
                drop(after_redo);

                // 4. Consecutive unlaid-out deletes fall back cleanly and match full layout.
                let sel1 = DocumentSelection {
                    anchor: DocPoint::new("p20", 2),
                    focus: DocPoint::new("p22", 4),
                };
                view.replace_selection(sel1, "", w, cx).unwrap();
                let sel2 = DocumentSelection {
                    anchor: DocPoint::new("p30", 2),
                    focus: DocPoint::new("p33", 4),
                };
                view.replace_selection(sel2, "", w, cx).unwrap();
                let after_double = view.ensure_layout(width, w).unwrap();
                let want_double = fresh_full_layout(view, width, w);
                assert_flow_parity(
                    &after_double,
                    &want_double,
                    &["p20", "p30", "p34"],
                    "double",
                );
                drop(after_double);

                // 5. members_key change between edit and layout forces fallback.
                let sel_m = DocumentSelection {
                    anchor: DocPoint::new("p40", 2),
                    focus: DocPoint::new("p43", 4),
                };
                view.replace_selection(sel_m, "", w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some());
                view.default_doc_directory
                    .upsert_member(crate::directory::EditorMemberSummary {
                        id: "m1".into(),
                        name: "Lin".into(),
                        avatar_url: None,
                    });
                let after_members = view.ensure_layout(width, w).unwrap();
                let want_members = fresh_full_layout(view, width, w);
                assert_flow_parity(
                    &after_members,
                    &want_members,
                    &["p40", "p44"],
                    "members_key",
                );
                drop(after_members);

                // 6. Heading / Numbered list / SurfaceRef / preedit fallback cleanly.
                view.set_document(seeded_page(20), cx);
                let _ = view.ensure_layout(width, w).unwrap();
                let sel_h = DocumentSelection {
                    anchor: DocPoint::new("p19", 2),
                    focus: DocPoint::new("num0", 3),
                };
                view.replace_selection(sel_h, "", w, cx).unwrap();
                let after_hn = view.ensure_layout(width, w).unwrap();
                let want_hn = fresh_full_layout(view, width, w);
                assert_flow_parity(
                    &after_hn,
                    &want_hn,
                    &["p19", "urlp"],
                    "heading_and_numbered",
                );
                drop(after_hn);

                // 7. Page slots + tail delete keeps zero drift.
                let slot = PageSlot::new(40.0, 1, |_, _| {
                    div().h(px(40.0)).w_full().into_any_element()
                });
                let footer = PageSlot::new(32.0, 2, |_, _| {
                    div().h(px(32.0)).w_full().into_any_element()
                });
                view.set_page_slots(Some(slot), None);
                view.set_page_footer_slot(Some(footer));
                let before_slot = view.ensure_layout(width, w).unwrap();
                let slot_ptr = before_slot.blocks.as_ptr();
                drop(before_slot);
                let sel_tail = DocumentSelection {
                    anchor: DocPoint::new("urlp", 4),
                    focus: DocPoint::new("tail", 5),
                };
                view.replace_selection(sel_tail, "", w, cx).unwrap();
                let after_slot = view.ensure_layout(width, w).unwrap();
                assert_eq!(after_slot.blocks.as_ptr(), slot_ptr);
                assert!(after_slot.stats.laid_out <= 1);
                let want_slot = fresh_full_layout(view, width, w);
                assert_flow_parity(&after_slot, &want_slot, &["urlp"], "slots_tail");
            })
            .unwrap();
        });
    }

    #[test]
    fn delete_range_with_same_page_embed_linked_doc_falls_back_and_refreshes_preview() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                let mut state = DocState::new("del-splice-embed", 205).unwrap();
                state
                    .workspace
                    .create_page(HOME_PAGE_ID, "Embed Preview Page", 1)
                    .unwrap();
                let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "root",
                    BlockSpec::Page {
                        title: "Embed Preview Page".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    2,
                )
                .unwrap();
                page.add_block(
                    "p0",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "AA".into(),
                    },
                    Some("note"),
                    None,
                    3,
                )
                .unwrap();
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "BB".into(),
                    },
                    Some("note"),
                    None,
                    4,
                )
                .unwrap();
                page.add_block(
                    "embed0",
                    BlockSpec::EmbedLinkedDoc {
                        page_id: HOME_PAGE_ID.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("note"),
                    None,
                    5,
                )
                .unwrap();

                view.set_document(state, cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let before = view.ensure_layout(width, w).unwrap();
                let embed_before_h = before.block("embed0").unwrap().body.height;
                drop(before);

                let sel = DocumentSelection {
                    anchor: DocPoint::new("p0", 0),
                    focus: DocPoint::new("p1", 2),
                };
                view.replace_selection(sel, "", w, cx).unwrap();
                let got = view.ensure_layout(width, w).unwrap();
                // Must fall back to full layout so the same-page EmbedLinkedDoc card re-lays out.
                assert!(
                    got.stats.laid_out >= 2,
                    "expected full fallback relayout of p0 + embed0, got laid_out={}",
                    got.stats.laid_out
                );
                let want = fresh_full_layout(view, width, w);
                assert_flow_parity(&got, &want, &["p0"], "same_page_embed_linked_doc");
                let got_embed = got.block("embed0").unwrap();
                let want_embed = want.block("embed0").unwrap();
                assert_eq!(got_embed.body.height, want_embed.body.height);
                assert_eq!(got_embed.body.plain, want_embed.body.plain);
                assert!(
                    got_embed.body.height < embed_before_h,
                    "expected horizontal embed card height to shrink once same-page preview cleared (before={embed_before_h}, after={})",
                    got_embed.body.height
                );
            })
            .unwrap();
        });
    }

    /// A page of `count` paragraphs and an optional same-page linked card at its end, opened
    /// from a stored update so that a plain paste can write directly.
    fn loaded_paste_page(count: usize, embed: bool) -> DocState {
        let mut built = DocState::new("insert-splice", 7).unwrap();
        built
            .workspace
            .create_page(HOME_PAGE_ID, "Insert Splice", 0)
            .unwrap();
        let page = built.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.untracked_edit(|p| {
            let title = "Insert Splice".into();
            p.add_block("root", BlockSpec::Page { title }, None, None, 0)?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for i in 0..count {
                let spec = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} body text"),
                };
                p.add_block(format!("p{i}"), spec, Some("note"), None, 0)?;
            }
            if embed {
                let spec = BlockSpec::EmbedLinkedDoc {
                    page_id: HOME_PAGE_ID.into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                };
                p.add_block("embed0", spec, Some("note"), None, 0)?;
            }
            Ok(())
        })
        .unwrap();
        let bytes = page.encode_update_v1().unwrap();
        let mut doc = DocState::new("insert-splice", 22).unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Insert Splice", 0)
            .unwrap();
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.apply_remote_update_v1(&bytes).unwrap();
        doc
    }

    fn assert_kind_geometry(
        got: &crate::block_flow::FlowLayout,
        want: &crate::block_flow::FlowLayout,
        label: &str,
    ) {
        use crate::block_flow::FlowLayout;

        assert_flow_parity(got, want, &["p40"], label);
        assert_eq!(got.height.to_bits(), want.height.to_bits(), "{label}");
        for (g, w) in got.blocks.iter().zip(&want.blocks) {
            assert_eq!(
                [g.x.to_bits(), g.y.to_bits(), g.body.height.to_bits()],
                [w.x.to_bits(), w.y.to_bits(), w.body.height.to_bits()],
                "{label}: {}",
                g.block_id,
            );
        }
        for id in ["p0", "p40", "p79"] {
            let y = want.block(id).unwrap().y;
            let slice_ids = |layout: &FlowLayout| {
                FlowLayout::blocks_intersecting_y(layout, y - 1.0, y + 99.0)
                    .iter()
                    .map(|b| b.block_id.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(slice_ids(got), slice_ids(want), "{label}: cull at {id}");
        }
    }

    #[test]
    fn paragraph_kind_commands_splice_and_keep_selection_and_history() {
        use crate::{
            PlaygroundOptions,
            block_flow::{FlowKind, FlowLayout},
            layout_splice::PARAGRAPH_KIND_SPLICE_HITS,
            overlays::{OverlayEvent, SlashCommand},
            tests::open,
        };
        use ParagraphType::{H1, H2, Quote, Text};

        let session = open(1280, 800, PlaygroundOptions::default());
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    let width = view
                        .current_page_geometry(f32::from(w.viewport_size().width))
                        .column_width;
                    for (command, before_kind, after_kind, offset) in [
                        ("format", Text, H2, 5),
                        ("backspace", H2, Text, 0),
                        ("markdown", Text, H1, 0),
                        ("by ID", Text, Quote, 3),
                    ] {
                        view.set_document(loaded_paste_page(80, false), cx);
                        let to = SlashCommand::Paragraph;
                        if before_kind != Text {
                            view.convert_blocks_by_ids(
                                &["p40".into()],
                                to(before_kind),
                                false,
                                w,
                                cx,
                            )
                            .unwrap();
                            view.page_mut().unwrap().stop_capturing().unwrap();
                        }
                        let caret = |offset| DocumentSelection::caret(DocPoint::new("p40", offset));
                        let initial = if command == "format" {
                            DocumentSelection {
                                anchor: DocPoint::new("p40", 1),
                                focus: DocPoint::new("p40", offset),
                            }
                        } else {
                            caret(offset)
                        };
                        view.change_selection(initial.clone(), w, cx);
                        if command == "markdown" {
                            view.replace_selection(caret(0), "#", w, cx).unwrap();
                        }
                        let old = view.ensure_layout(width, w).unwrap();
                        assert!(old.lookup.exact_int_y(), "{command}: whole-pixel layout");
                        let ptr = old.blocks.as_ptr();
                        assert!(!FlowLayout::blocks_intersecting_y(&old, 800.0, 900.0).is_empty());
                        drop(old);

                        let rev = view.doc_rev;
                        let hits = PARAGRAPH_KIND_SPLICE_HITS.with(|h| h.get());
                        match command {
                            "format" => view.dispatch_overlay(
                                OverlayEvent::FormatTurnInto(to(after_kind)),
                                w,
                                cx,
                            ),
                            "backspace" => view.edit_key("backspace", false, w, cx).unwrap(),
                            "markdown" => view.replace_selection(caret(1), " ", w, cx).unwrap(),
                            _ => assert!(
                                view.convert_blocks_by_ids(
                                    &["p40".into()],
                                    to(after_kind),
                                    false,
                                    w,
                                    cx
                                )
                                .unwrap()
                            ),
                        }
                        assert_eq!(view.doc_rev, rev + 1, "{command}");
                        assert!(
                            matches!(
                                view.pending_flow_splice.as_ref().map(|hint| &hint.op),
                                Some(FlowSpliceOp::ParagraphKind { parent_id, slot: 40, block_id })
                                    if parent_id == "note" && block_id == "p40"
                            ),
                            "{command}: paragraph splice hint"
                        );
                        let got = view.ensure_layout(width, w).unwrap();
                        assert_eq!(
                            PARAGRAPH_KIND_SPLICE_HITS.with(|h| h.get()),
                            hits + 1,
                            "{command}"
                        );
                        assert_eq!(got.stats.laid_out, 1, "{command}");
                        assert_eq!(got.blocks.as_ptr(), ptr, "{command}");
                        assert_eq!(
                            got.block("p40").unwrap().body.kind,
                            FlowKind::Paragraph(after_kind)
                        );
                        assert_eq!(view.document_selection(), Some(&caret(offset)), "{command}");
                        assert_kind_geometry(&got, &fresh_full_layout(view, width, w), command);
                        let plain = got.block("p40").unwrap().body.plain.clone();
                        drop(got);

                        view.history(false, w, cx).unwrap();
                        let expected = if command == "markdown" {
                            caret(2)
                        } else {
                            initial
                        };
                        assert_eq!(
                            view.document_selection(),
                            Some(&expected),
                            "{command}: undo"
                        );
                        let undone = view.ensure_layout(width, w).unwrap();
                        let block = undone.block("p40").unwrap();
                        assert_eq!(
                            block.body.kind,
                            FlowKind::Paragraph(before_kind),
                            "{command}: undo"
                        );
                        if command == "markdown" {
                            assert_eq!(block.body.plain, format!("# {plain}"));
                        }
                        assert_kind_geometry(&undone, &fresh_full_layout(view, width, w), command);
                        drop(undone);

                        view.history(true, w, cx).unwrap();
                        let redone = view.ensure_layout(width, w).unwrap();
                        let block = redone.block("p40").unwrap();
                        assert_eq!(
                            block.body.kind,
                            FlowKind::Paragraph(after_kind),
                            "{command}: redo"
                        );
                        assert_eq!(block.body.plain, plain, "{command}: redo");
                        assert_eq!(
                            view.document_selection(),
                            Some(&caret(offset)),
                            "{command}: redo"
                        );
                        assert_kind_geometry(&redone, &fresh_full_layout(view, width, w), command);
                        assert_eq!(
                            PARAGRAPH_KIND_SPLICE_HITS.with(|h| h.get()),
                            hits + 1,
                            "{command}: history"
                        );
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn paragraph_kind_splice_refuses_dirty_preedit_and_page_find_layout() {
        use crate::{
            PlaygroundOptions, editor_session::ShownPreedit,
            layout_splice::PARAGRAPH_KIND_SPLICE_HITS, overlays::SlashCommand, tests::open,
        };
        use blocksuite_editor::page_find::PageFind;

        let session = open(1280, 800, PlaygroundOptions::default());
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, w, cx| {
                    let width = view
                        .current_page_geometry(f32::from(w.viewport_size().width))
                        .column_width;
                    for case in [
                        "dirty text",
                        "unknown dirt",
                        "shown preedit",
                        "page find",
                        "no layout",
                    ] {
                        view.set_document(loaded_paste_page(80, false), cx);
                        let mut find = PageFind::default();
                        if case != "no layout" {
                            let before = view.ensure_layout(width, w).unwrap();
                            if case == "page find" {
                                find.sync(
                                    view.page_snapshot().unwrap(),
                                    view.doc_rev,
                                    &before,
                                    "paragraph",
                                    true,
                                );
                                assert_eq!(Rc::strong_count(&before), 3);
                            }
                        }
                        match case {
                            "dirty text" => {
                                view.replace_selection(
                                    DocumentSelection::caret(DocPoint::new("p10", 0)),
                                    "x",
                                    w,
                                    cx,
                                )
                                .unwrap();
                                assert!(view.dirty_text.as_ref().is_some_and(|d| !d.is_empty()));
                            }
                            "unknown dirt" => view.dirty_text = None,
                            "shown preedit" => {
                                view.shown_preedit = ShownPreedit::Block("p10".into())
                            }
                            _ => {}
                        }
                        let hits = PARAGRAPH_KIND_SPLICE_HITS.with(|h| h.get());
                        let command = SlashCommand::Paragraph(ParagraphType::H2);
                        assert!(
                            view.convert_blocks_by_ids(&["p40".into()], command, false, w, cx)
                                .unwrap()
                        );
                        assert_eq!(
                            view.pending_flow_splice.is_some(),
                            case == "page find",
                            "{case}"
                        );
                        let got = view.ensure_layout(width, w).unwrap();
                        assert_eq!(PARAGRAPH_KIND_SPLICE_HITS.with(|h| h.get()), hits, "{case}");
                        assert_kind_geometry(&got, &fresh_full_layout(view, width, w), case);
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn divider_edit_splices_layout_at_start_middle_and_end() {
        use crate::{
            PlaygroundOptions,
            overlays::SlashCommand,
            tests::{open, set_caret, type_text},
        };

        let session = open(1280, 800, PlaygroundOptions::default());
        for (anchor, markdown) in [
            ("p0", Some("---")),
            ("p40", Some("***")),
            ("p40", Some("___")),
            ("p40", None),
            ("p79", None),
        ] {
            session.view(|view, cx| view.set_document(loaded_paste_page(80, false), cx));
            if let Some(prefix) = markdown {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, w, cx| {
                            let len = view
                                .page()
                                .unwrap()
                                .read_editable_text(anchor)
                                .unwrap()
                                .0
                                .plain
                                .encode_utf16()
                                .count() as u64;
                            view.replace_selection(
                                DocumentSelection {
                                    anchor: DocPoint::new(anchor, 0),
                                    focus: DocPoint::new(anchor, len),
                                },
                                prefix,
                                w,
                                cx,
                            )
                            .unwrap();
                        })
                        .unwrap()
                });
                set_caret(&session, anchor, prefix.len() as u64);
            } else {
                set_caret(&session, anchor, 0);
                type_text(&session, "/");
                type_text(&session, "divider");
            }
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, w, cx| {
                        let width = view
                            .current_page_geometry(f32::from(w.viewport_size().width))
                            .column_width;
                        view.ensure_layout(width, w).unwrap();
                        let hits = INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get());
                        let old_rev = view.doc_rev;
                        if markdown.is_some() {
                            ui::EntityInputHandler::replace_text_in_range(view, None, " ", w, cx);
                        } else {
                            view.run_slash_command(anchor, SlashCommand::Divider, true, w, cx)
                                .unwrap();
                        }
                        let label = format!("{anchor} {markdown:?}");
                        assert_eq!(view.doc_rev, old_rev + 1, "{label}");
                        let got = view.ensure_layout(width, w).unwrap();
                        assert_eq!(
                            INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get()),
                            hits + 1,
                            "{label}"
                        );
                        assert_kind_geometry(&got, &fresh_full_layout(view, width, w), &label);
                        let idx = got.position(anchor).unwrap();
                        use crate::block_flow::FlowKind;
                        if markdown.is_some() {
                            assert!(got.blocks[idx].body.plain.is_empty(), "{label}");
                            assert_eq!(got.blocks[idx - 1].body.kind, FlowKind::Divider, "{label}");
                        } else {
                            assert_eq!(got.blocks[idx + 1].body.kind, FlowKind::Divider, "{label}");
                            if anchor == "p79" {
                                assert!(got.blocks[idx + 2].body.plain.is_empty(), "{label}");
                            }
                        }
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn paste_text_insert_batch_splice_matches_full_layout_history_slots_and_embed_fallback() {
        use crate::clipboard::Slice;

        let _audio = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
                .unwrap();
            win.update(cx, |view, w, cx| {
                let header = PageSlot::new(40.0, 1, |_, _| div().h(px(40.0)).into_any_element());
                let footer = PageSlot::new(32.0, 2, |_, _| div().h(px(32.0)).into_any_element());
                view.set_page_slots(Some(header), None);
                view.set_page_footer_slot(Some(footer));
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                // (anchor, new blocks, type into the anchor in the same frame first)
                for (anchor, k, typed) in [
                    (0usize, 1usize, false),
                    (0, 49, true),
                    (600, 1, true),
                    (600, 49, false),
                    (1199, 1, false),
                    (1199, 49, true),
                ] {
                    let label = format!("p{anchor}_k{k}_typed{typed}");
                    view.set_document(loaded_paste_page(1_200, false), cx);
                    let anchor_id = format!("p{anchor}");
                    let before = view.ensure_layout(width, w).unwrap();
                    let (ptr, cap) = (before.blocks.as_ptr(), before.blocks.capacity());
                    let head_y = before.blocks[0].y;
                    drop(before);
                    let mut caret = DocPoint::new(&anchor_id, 4);
                    view.editor.selection = Some(DocumentSelection::caret(caret.clone()));
                    let before_typing = view.shared_page_snapshot().unwrap();
                    if typed {
                        view.replace_selection(DocumentSelection::caret(caret.clone()), "xy", w, cx)
                            .unwrap();
                        assert!(view.dirty_text.as_ref().is_some_and(|d| !d.is_empty()));
                        caret = DocPoint::new(&anchor_id, 6);
                    }
                    let text: String = (0..=k)
                        .map(|n| format!("pasted line {n} of the batch"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let selection = DocumentSelection::caret(caret);
                    let before_paste = view.shared_page_snapshot().unwrap();
                    let hits = INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get());
                    view.paste_slice(Slice::from_plain(&text), false, w, cx)
                        .unwrap();
                    assert!(
                        matches!(
                            view.pending_flow_splice.as_ref().map(|h| &h.op),
                            Some(FlowSpliceOp::InsertBatch { inserted_ids, .. }) if inserted_ids.len() == k
                        ),
                        "{label}: expected InsertBatch splice hint"
                    );
                    let after_paste = view.shared_page_snapshot().unwrap();
                    let note = after_paste.block("note").unwrap();
                    let last_id = note.children[anchor + k].id.clone();
                    let next_id = format!("p{}", anchor + 1);
                    let got = view.ensure_layout(width, w).unwrap();
                    assert!(view.pending_flow_splice.is_none());
                    assert_eq!(
                        INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get()),
                        hits + 1,
                        "{label}: layout splice hit"
                    );
                    assert_eq!(got.stats.laid_out, k + 1, "{label}: laid out");
                    if cap >= got.blocks.len() {
                        assert_eq!(got.blocks.as_ptr(), ptr, "{label}: Vec<FlowBlock> kept");
                    }
                    assert_eq!(got.blocks[0].y, head_y, "{label}: header slot drift");
                    let want = fresh_full_layout(view, width, w);
                    let mut check = vec![anchor_id.as_str(), last_id.as_str()];
                    if anchor + 1 < 1_200 {
                        check.push(&next_id);
                    }
                    assert_flow_parity(&got, &want, &check, &label);
                    for (g, w) in got.blocks.iter().zip(&want.blocks) {
                        assert_eq!(g.args, w.args, "{label}: args {}", g.block_id);
                    }
                    let last_len = format!("pasted line {k} of the batch").encode_utf16().count();
                    let caret_after = DocumentSelection::caret(DocPoint::new(&last_id, last_len as u64));
                    assert_eq!(view.document_selection(), Some(&caret_after), "{label}: caret");
                    drop(got);

                    view.history(false, w, cx).unwrap();
                    // Typing and the paste can share one undo step.
                    let undone_doc = view.shared_page_snapshot().unwrap();
                    assert!(
                        undone_doc == before_paste || (typed && undone_doc == before_typing),
                        "{label}: undo document"
                    );
                    if !typed {
                        assert_eq!(view.shared_page_snapshot().unwrap(), before_paste, "{label}: undo");
                        assert_eq!(view.document_selection(), Some(&selection), "{label}: undo caret");
                    }
                    let undone = view.ensure_layout(width, w).unwrap();
                    assert_flow_parity(&undone, &fresh_full_layout(view, width, w), &[&anchor_id], &label);
                    drop(undone);
                    view.history(true, w, cx).unwrap();
                    assert_eq!(view.shared_page_snapshot().unwrap(), after_paste, "{label}: redo");
                    let redone = view.ensure_layout(width, w).unwrap();
                    assert_flow_parity(&redone, &fresh_full_layout(view, width, w), &check, &label);
                }

                // A linked card of the same page lays the page out in full instead.
                view.set_document(loaded_paste_page(8, true), cx);
                drop(view.ensure_layout(width, w).unwrap());
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p2", 3)));
                let hits = INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get());
                view.paste_slice(Slice::from_plain("one\ntwo\nthree"), false, w, cx)
                    .unwrap();
                assert!(matches!(
                    view.pending_flow_splice.as_ref().map(|h| &h.op),
                    Some(FlowSpliceOp::InsertBatch { .. })
                ));
                let got = view.ensure_layout(width, w).unwrap();
                assert_eq!(INSERT_BATCH_LAYOUT_SPLICE_HITS.with(|h| h.get()), hits);
                assert!(got.stats.laid_out > 3, "embed fallback laid out {}", got.stats.laid_out);
                assert_flow_parity(&got, &fresh_full_layout(view, width, w), &["p2", "embed0"], "embed");
            })
            .unwrap();
        });
    }

    #[test]
    fn anchorless_delete_and_reorder_splices_hit_fast_path_and_match_cold_layout() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(seeded_page(80), cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let _ = view.ensure_layout(width, w).unwrap();

                // 1. Block selection delete (mid range) hits anchorless DeleteRange splice.
                let del_ids: Vec<String> = (10..20).map(|i| format!("p{i}")).collect();
                view.set_block_selection(del_ids, false, w, cx);
                let hits = DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get());
                view.delete_selected_blocks(w, cx).unwrap();
                assert!(matches!(
                    view.pending_flow_splice.as_ref().map(|h| &h.op),
                    Some(FlowSpliceOp::DeleteRange {
                        edited_id: None,
                        ..
                    })
                ));
                let got = view.ensure_layout(width, w).unwrap();
                assert_eq!(DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get()), hits + 1);
                assert_eq!(got.stats.laid_out, 0);
                assert!(got.lookup.exact_int_y());
                assert_flow_parity(
                    &got,
                    &fresh_full_layout(view, width, w),
                    &["p9", "p20"],
                    "delete_selection_mid",
                );
                drop(got);

                // 2. Block selection delete at slot == 0 hits anchorless DeleteRange splice.
                view.set_block_selection(vec!["p0".into(), "p1".into()], false, w, cx);
                let hits = DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get());
                view.delete_selected_blocks(w, cx).unwrap();
                let got = view.ensure_layout(width, w).unwrap();
                assert_eq!(DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get()), hits + 1);
                assert_eq!(got.stats.laid_out, 0);
                assert_flow_parity(
                    &got,
                    &fresh_full_layout(view, width, w),
                    &["p2", "p3"],
                    "delete_selection_slot0",
                );
                drop(got);

                // 3. Mobile delete_current_block hits anchorless DeleteRange splice.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p30", 0)));
                let hits = DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get());
                view.delete_current_block(w, cx).unwrap();
                let got = view.ensure_layout(width, w).unwrap();
                assert_eq!(DELETE_RANGE_LAYOUT_SPLICE_HITS.with(|h| h.get()), hits + 1);
                assert_eq!(got.stats.laid_out, 0);
                assert_flow_parity(
                    &got,
                    &fresh_full_layout(view, width, w),
                    &["p29", "p31"],
                    "mobile_delete",
                );
                drop(got);

                // 4. move_block_by_shortcut (up & down) hits Reorder splice.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p40", 0)));
                for (label, up) in [("shortcut_up", true), ("shortcut_down", false)] {
                    let hits = REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get());
                    view.move_block_by_shortcut(up, w, cx).unwrap();
                    assert!(matches!(
                        view.pending_flow_splice.as_ref().map(|h| &h.op),
                        Some(FlowSpliceOp::Reorder { .. })
                    ));
                    let got = view.ensure_layout(width, w).unwrap();
                    assert_eq!(
                        REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get()),
                        hits + 1,
                        "{label}"
                    );
                    assert_eq!(got.stats.laid_out, 0, "{label}");
                    assert!(got.lookup.exact_int_y(), "{label}");
                    assert_flow_parity(
                        &got,
                        &fresh_full_layout(view, width, w),
                        &["p39", "p40", "p41"],
                        label,
                    );
                    drop(got);
                }

                // 5. Same-parent single-leaf DnD (run_reorder_many) hits Reorder splice.
                let hits = REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get());
                view.run_reorder_many("note", vec!["p50".into()], 35, w, cx)
                    .unwrap();
                assert!(matches!(
                    view.pending_flow_splice.as_ref().map(|h| &h.op),
                    Some(FlowSpliceOp::Reorder { .. })
                ));
                let got = view.ensure_layout(width, w).unwrap();
                assert_eq!(REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get()), hits + 1);
                assert_eq!(got.stats.laid_out, 0);
                assert!(got.lookup.exact_int_y());
                assert_flow_parity(
                    &got,
                    &fresh_full_layout(view, width, w),
                    &["p50", "p49", "p51"],
                    "dnd_reorder",
                );
                drop(got);

                // 6. Moving a block into a preceding collapsed heading shadow must fail closed.
                for (label, first_kind, move_id, up, hidden_id) in [
                    (
                        "collapsed_h1_move_p_up",
                        ParagraphType::H1,
                        "p2",
                        true,
                        "p2",
                    ),
                    (
                        "collapsed_h2_move_h1_down",
                        ParagraphType::H2,
                        "h1",
                        false,
                        "p2",
                    ),
                ] {
                    let mut state = DocState::new(label, 200).unwrap();
                    state
                        .workspace
                        .create_page(HOME_PAGE_ID, "Collapse Reorder", 1)
                        .unwrap();
                    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                    page.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Collapse Reorder".into(),
                        },
                        None,
                        None,
                        1,
                    )
                    .unwrap();
                    page.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        2,
                    )
                    .unwrap();
                    page.add_block(
                        "ha",
                        BlockSpec::Paragraph {
                            paragraph_type: first_kind,
                            text: "Collapsed A".into(),
                        },
                        Some("note"),
                        None,
                        3,
                    )
                    .unwrap();
                    page.set_block_prop(
                        "ha",
                        "prop:collapsed",
                        y_octo::SessionValue::Any(y_octo::Any::True),
                        4,
                    )
                    .unwrap();
                    page.add_block(
                        "h1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H1,
                            text: "Open B".into(),
                        },
                        Some("note"),
                        None,
                        5,
                    )
                    .unwrap();
                    page.add_block(
                        "p2",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "moved body".into(),
                        },
                        Some("note"),
                        None,
                        6,
                    )
                    .unwrap();
                    page.add_block(
                        "p3",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "tail body".into(),
                        },
                        Some("note"),
                        None,
                        7,
                    )
                    .unwrap();
                    view.set_document(state, cx);
                    let _ = view.ensure_layout(width, w).unwrap();
                    view.editor.selection =
                        Some(DocumentSelection::caret(DocPoint::new(move_id, 0)));
                    let hits = REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get());
                    view.move_block_by_shortcut(up, w, cx).unwrap();
                    let got = view.ensure_layout(width, w).unwrap();
                    assert_eq!(
                        REORDER_LAYOUT_SPLICE_HITS.with(|h| h.get()),
                        hits,
                        "{label}: must fail closed"
                    );
                    assert!(
                        got.position(hidden_id).is_none(),
                        "{label}: {hidden_id} must be hidden under collapsed heading"
                    );
                    let cold = fresh_full_layout(view, width, w);
                    assert_eq!(got.blocks.len(), cold.blocks.len(), "{label}: block count");
                    assert_eq!(got.height, cold.height, "{label}: height");
                    assert_flow_parity(&got, &cold, &["ha", "h1", "p3"], label);
                    drop(got);
                }
            })
            .unwrap();
        });
    }
}

//! In-place snapshot tree updates for direct structural commits.
//!
//! When a structural edit runs on a clean, warm [`SnapshotReadCache`], this module
//! updates the parent's cached child list without re-reading its `sys:children` array and
//! splices the exclusively owned [`PageSnapshot`] in place. Any ambiguity, second commit before
//! read, shared `Arc<PageSnapshot>`, or invariant mismatch fails closed to full reassembly.

mod batch;
mod history_batch;
mod insert_batch;
mod patch;
mod reparent;

use std::{collections::BTreeSet, sync::Arc};

use y_octo::{PathSegment, SessionCommit, SessionOriginKind};

use crate::{schema::ListType, session::SelectionSnapshot};

use super::{
    BlockContent, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot, SurfaceRefRegistration,
    assembled_paths::{AssembledPaths, NodePath},
    cache::{LeafMap, SnapshotReadCache},
    cache_assemble::{
        LeafPayload, apply_patch_node_from_leaf, can_patch_node_from_leaf, resolve_node_mut,
        resolve_node_ref, surface_has_mindmap, try_patch_assembled,
    },
    content_summary::{NodeContentFlags, SubtreeSummary},
};

pub(crate) use patch::DirectTopologyHint;
pub use patch::DirectTopologyPatch;

pub(super) enum AssembledUpdate {
    Kept,
    Rebuild,
    RebuildRefreshingParent(String),
}

pub(super) fn reserve_block_children<T>(children: &mut Vec<T>, additional: usize) {
    const LARGE_CHILD_LIST: usize = 1024;
    const GROWTH_DIVISOR: usize = 32;

    let len = children.len();
    if len >= LARGE_CHILD_LIST && additional > children.capacity() - len {
        // Leave room for later edits. Grow in proportion to the list size.
        children.reserve_exact(additional.max(len / GROWTH_DIVISOR));
    }
}

fn is_numbered_list(content: &BlockContent) -> bool {
    matches!(
        content,
        BlockContent::List {
            kind: ListType::Numbered,
            ..
        }
    )
}

fn matches_direct_topology_patch(
    commits: &[SessionCommit<SelectionSnapshot>],
    patch: &DirectTopologyPatch,
) -> Option<bool> {
    let [commit] = commits else {
        return None;
    };
    if !matches!(
        commit.origin_kind,
        SessionOriginKind::LocalTransact
            | SessionOriginKind::Undo { .. }
            | SessionOriginKind::Redo { .. }
    ) || commit.changed.is_empty()
    {
        return None;
    }
    let mut saw_parent_children = false;
    let mut saw_block_entry = false;
    let mut text_touched = false;
    let (parent_id, text_block_id, entry_block_id) = match patch {
        DirectTopologyPatch::Split {
            parent_id,
            edited_id,
            new_id,
            ..
        } => (parent_id.as_str(), edited_id.as_str(), new_id.as_str()),
        DirectTopologyPatch::Merge {
            target_id,
            source_parent_id,
            source_id,
            ..
        } => (
            source_parent_id.as_str(),
            target_id.as_str(),
            source_id.as_str(),
        ),
        DirectTopologyPatch::Reorder { .. }
        | DirectTopologyPatch::DeleteRange { .. }
        | DirectTopologyPatch::InsertBatch { .. } => return None,
    };
    for change in &commit.changed {
        let path = change.path.as_ref().filter(|p| p.root == "blocks")?;
        use PathSegment::Key;
        match path.segments.as_slice() {
            [] => {
                if change.keys.is_empty() || !change.keys.iter().all(|k| k == entry_block_id) {
                    return None;
                }
                saw_block_entry = true;
            }
            [Key(id), Key(field)] if id == parent_id && field == "sys:children" => {
                saw_parent_children = true;
            }
            [Key(id), Key(field)] if id == text_block_id && field == "prop:text" => {
                text_touched = true;
            }
            [Key(id), ..] if id == entry_block_id => {}
            _ => return None,
        }
    }
    (saw_parent_children && saw_block_entry).then_some(text_touched)
}

impl SnapshotReadCache {
    pub(crate) fn is_clean_warm_for_topology_splice(&self) -> bool {
        self.initialized
            && self.pending_topology_patch.is_none()
            && self.dirty_blocks.is_empty()
            && self.dirty_surface_elements.is_empty()
            && self.assembled_dirty_blocks.is_empty()
            && !self.assembled_full_rebuild
            && self.assembled.is_some()
    }

    pub(crate) fn has_pending_topology_patch(&self) -> bool {
        self.pending_topology_patch.is_some()
    }

    pub(crate) fn history_splice_parent_context(
        &self,
        parent_id: &str,
        survivor_id: &str,
    ) -> Option<(&[String], usize)> {
        if !self.is_clean_warm_for_topology_splice() {
            return None;
        }
        let parent_leaf = self.leaves.get(parent_id)?;
        let survivor_leaf = self.leaves.get(survivor_id)?;
        if !survivor_leaf.children().is_empty() {
            return None;
        }
        let snap = self.assembled.as_deref()?;
        let parent_path = self.assembled_paths.get(parent_id)?;
        let parent_node = resolve_node_ref(snap, &parent_path)?;
        if parent_node.id != parent_id || matches!(parent_node.content, BlockContent::Database(_)) {
            return None;
        }
        let slot = self.assembled_paths.child_slot_of(survivor_id, parent_id)?;
        (parent_leaf.children().get(slot).map(String::as_str) == Some(survivor_id))
            .then_some((parent_leaf.children(), slot))
    }

    pub(crate) fn leaf_is_childless(&self, block_id: &str) -> bool {
        self.leaves
            .get(block_id)
            .is_some_and(|leaf| leaf.children().is_empty())
    }

    pub(crate) fn contains_leaf(&self, block_id: &str) -> bool {
        self.leaves.contains_key(block_id)
    }

    pub(crate) fn arm_direct_topology_hint(&mut self, patch: DirectTopologyHint) {
        if self.is_warm_for_hint(&patch) {
            self.incoming_topology_hint = Some(patch);
        }
    }

    pub(crate) fn clear_direct_topology_hint(&mut self) {
        self.incoming_topology_hint = None;
    }

    pub(super) fn discard_pending_topology_patch(&mut self) {
        let Some(prev) = self.pending_topology_patch.take() else {
            return;
        };
        self.assembled_full_rebuild = true;
        match prev {
            DirectTopologyHint::History(patch) => self.mark_dirty(patch.parent_id()),
            DirectTopologyHint::DeleteRange {
                parent_id,
                edited_id,
                removed_ids,
                ..
            } => {
                self.invalidate_delete_range(&parent_id, edited_id.as_deref(), &removed_ids);
            }
            DirectTopologyHint::Reparent {
                old_parent_id,
                new_parent_id,
                ..
            } => {
                self.mark_dirty(&old_parent_id);
                self.mark_dirty(&new_parent_id);
            }
            hint @ DirectTopologyHint::InsertBatch { .. } => self.invalidate_insert_batch(&hint),
        }
    }

    pub(super) fn try_update_assembled_in_place(
        &mut self,
        registration: &Arc<SurfaceRefRegistration>,
    ) -> AssembledUpdate {
        let topology_patch = match self.pending_topology_patch.take() {
            Some(DirectTopologyHint::History(patch)) => Some(patch),
            _ => None,
        };
        let Some(prev) = self.assembled.as_mut() else {
            if topology_patch.is_some() {
                self.assembled_full_rebuild = true;
            }
            return AssembledUpdate::Rebuild;
        };
        if !Arc::ptr_eq(&prev.surface_ref_registration, registration) {
            if topology_patch.is_some() {
                self.assembled_full_rebuild = true;
            }
            return AssembledUpdate::Rebuild;
        }
        if let Some(patch) = &topology_patch {
            if !self.assembled_full_rebuild
                && self.dirty_surface_elements.is_empty()
                && let Some(snap) = Arc::get_mut(prev)
            {
                if try_splice_assembled(
                    snap,
                    &mut self.leaves,
                    &mut self.assembled_paths,
                    &self.assembled_dirty_blocks,
                    patch,
                ) {
                    self.assembled_dirty_blocks.clear();
                    return AssembledUpdate::Kept;
                }
                self.assembled_full_rebuild = true;
                return AssembledUpdate::RebuildRefreshingParent(patch.parent_id().to_owned());
            }
            self.assembled_full_rebuild = true;
            return AssembledUpdate::Rebuild;
        }
        if !self.assembled_full_rebuild && self.assembled_dirty_blocks.is_empty() {
            return AssembledUpdate::Kept;
        }
        if !self.assembled_full_rebuild
            && let Some(snap) = Arc::get_mut(prev)
            && try_patch_assembled(
                snap,
                &mut self.leaves,
                &self.assembled_paths,
                &self.assembled_dirty_blocks,
            )
        {
            self.assembled_dirty_blocks.clear();
            return AssembledUpdate::Kept;
        }
        AssembledUpdate::Rebuild
    }

    pub(super) fn try_apply_direct_topology_invalidation(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        hint: DirectTopologyHint,
    ) -> bool {
        let DirectTopologyHint::History(patch) = hint else {
            return match hint {
                DirectTopologyHint::Reparent { .. } => self.queue_reparent(commits, hint),
                DirectTopologyHint::InsertBatch { .. } => self.queue_insert_batch(commits, hint),
                _ => self.queue_delete_range(commits, hint),
            };
        };
        let Some(text_touched) = matches_direct_topology_patch(commits, &patch) else {
            return false;
        };
        match &patch {
            DirectTopologyPatch::Split {
                parent_id,
                slot,
                edited_id,
                new_id,
            } => {
                if !self.leaves.contains_key(edited_id) || self.leaves.contains_key(new_id) {
                    return false;
                }
                let Some(parent_leaf) = self.leaves.get_mut(parent_id) else {
                    return false;
                };
                if parent_leaf.children().get(*slot).map(String::as_str) != Some(edited_id.as_str())
                {
                    return false;
                }
                let parent_children = parent_leaf.children_mut();
                reserve_block_children(parent_children, 1);
                parent_children.insert(*slot + 1, new_id.clone());
                if text_touched {
                    self.mark_dirty(edited_id);
                }
                self.dirty_blocks.insert(new_id.clone());
                self.assembled_dirty_blocks.insert(new_id.clone());
                self.pending_topology_patch = Some(DirectTopologyHint::History(patch));
                true
            }
            DirectTopologyPatch::Merge {
                target_id,
                source_parent_id,
                source_slot,
                source_id,
            } => {
                if target_id == source_id
                    || target_id == source_parent_id
                    || !self.leaves.contains_key(target_id)
                    || !self.leaves.contains_key(source_id)
                {
                    return false;
                }
                let Some(parent_leaf) = self.leaves.get_mut(source_parent_id) else {
                    return false;
                };
                if parent_leaf.children().get(*source_slot).map(String::as_str)
                    != Some(source_id.as_str())
                {
                    return false;
                }
                parent_leaf.children_mut().remove(*source_slot);
                parent_leaf.compact_children();
                self.leaves.remove(source_id);
                self.surface_ids.remove(source_id);
                self.page_block_ids.remove(source_id);
                self.dirty_surface_elements.remove(source_id);
                if text_touched {
                    self.mark_dirty(target_id);
                }
                self.pending_topology_patch = Some(DirectTopologyHint::History(patch));
                true
            }
            DirectTopologyPatch::Reorder { .. }
            | DirectTopologyPatch::DeleteRange { .. }
            | DirectTopologyPatch::InsertBatch { .. } => false,
        }
    }
}

/// Apply a validated single-step direct `Split` or `Merge` in place on an exclusively owned
/// [`PageSnapshot`]. Performs all read-only validation before mutating `snap` or `assembled_paths`.
pub(super) fn try_splice_assembled(
    snap: &mut PageSnapshot,
    leaves: &mut LeafMap,
    assembled_paths: &mut AssembledPaths,
    dirty_ids: &BTreeSet<String>,
    patch: &DirectTopologyPatch,
) -> bool {
    match patch {
        DirectTopologyPatch::Split {
            parent_id,
            slot,
            edited_id,
            new_id,
        } => try_splice_split(
            snap,
            leaves,
            assembled_paths,
            dirty_ids,
            parent_id,
            *slot,
            edited_id,
            new_id,
        ),
        DirectTopologyPatch::Merge {
            target_id,
            source_parent_id,
            source_slot,
            source_id,
        } => try_splice_merge(
            snap,
            leaves,
            assembled_paths,
            dirty_ids,
            target_id,
            source_parent_id,
            *source_slot,
            source_id,
        ),
        DirectTopologyPatch::Reorder { .. }
        | DirectTopologyPatch::DeleteRange { .. }
        | DirectTopologyPatch::InsertBatch { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn try_splice_split(
    snap: &mut PageSnapshot,
    leaves: &mut LeafMap,
    assembled_paths: &mut AssembledPaths,
    dirty_ids: &BTreeSet<String>,
    parent_id: &str,
    slot: usize,
    edited_id: &str,
    new_id: &str,
) -> bool {
    if edited_id == new_id
        || parent_id == edited_id
        || parent_id == new_id
        || assembled_paths.contains_key(new_id)
        || !dirty_ids.iter().all(|id| id == edited_id || id == new_id)
    {
        return false;
    }
    let (Some(parent_leaf), Some(edited_leaf), Some(new_leaf)) = (
        leaves.get(parent_id),
        leaves.get(edited_id),
        leaves.get(new_id),
    ) else {
        return false;
    };
    if !edited_leaf.children().is_empty() || !new_leaf.children().is_empty() {
        return false;
    }
    let LeafPayload::Owned(new_owned) = &new_leaf.payload else {
        return false;
    };
    if matches!(new_leaf.flavour(), "affine:page" | "affine:surface")
        || matches!(edited_leaf.flavour(), "affine:page" | "affine:surface")
        || surface_has_mindmap(&new_owned.content)
        || matches!(new_owned.content, BlockContent::Database(_))
        || is_numbered_list(&new_owned.content)
    {
        return false;
    }
    let Some(parent_path) = assembled_paths.get(parent_id) else {
        return false;
    };
    if parent_path.depth() >= MAX_BLOCK_DEPTH {
        return false;
    }
    let Some(parent) = resolve_node_ref(snap, &parent_path) else {
        return false;
    };
    if parent.id != parent_id
        || matches!(parent.content, BlockContent::Database(_))
        || parent.children.len() + 1 != parent_leaf.children().len()
        || slot >= parent.children.len()
        || parent.children[slot].id != edited_id
        || !parent.children[slot].children.is_empty()
        || parent_leaf.children().get(slot).map(String::as_str) != Some(edited_id)
        || parent_leaf.children().get(slot + 1).map(String::as_str) != Some(new_id)
    {
        return false;
    }
    let edited_node = &parent.children[slot];
    if is_numbered_list(&edited_node.content)
        || slot
            .checked_sub(1)
            .and_then(|i| parent.children.get(i))
            .is_some_and(|n| is_numbered_list(&n.content))
        || parent
            .children
            .get(slot + 1)
            .is_some_and(|n| is_numbered_list(&n.content))
    {
        return false;
    }
    let edited_dirty = dirty_ids.contains(edited_id);
    if edited_dirty && !can_patch_node_from_leaf(edited_node, edited_id, edited_leaf) {
        return false;
    }
    if assembled_paths.child_slot_of(edited_id, parent_id) != Some(slot) {
        return false;
    }

    // All read-only invariants passed; mutate atomically.
    let (new_node, new_flavour, new_flags) = {
        let Some(leaf) = leaves.get_mut(new_id) else {
            return false;
        };
        let LeafPayload::Owned(owned) =
            std::mem::replace(&mut leaf.payload, LeafPayload::InAssembled)
        else {
            return false;
        };
        let flavour = leaf.flavour().to_owned();
        let node = BlockNode {
            id: new_id.to_owned(),
            flavour: flavour.clone(),
            version: leaf.version(),
            content: owned.content,
            props: owned.props,
            children: Vec::new(),
        };
        (node, flavour, leaf.trimmed_flags)
    };
    let in_root = matches!(parent_path, NodePath::Root(_));
    let new_summary = in_root.then(|| SubtreeSummary::of(&new_node));
    let edited_update = if edited_dirty {
        let Some(leaf) = leaves.get_mut(edited_id) else {
            return false;
        };
        let Some(parent) = resolve_node_mut(snap, &parent_path) else {
            return false;
        };
        let old_flags = in_root.then(|| NodeContentFlags::of(&parent.children[slot]));
        let update = (leaf.flavour().to_owned(), leaf.trimmed_flags);
        apply_patch_node_from_leaf(&mut parent.children[slot], leaf);
        let new_flags = in_root.then(|| NodeContentFlags::of(&parent.children[slot]));
        Some((update.0, update.1, old_flags.zip(new_flags)))
    } else {
        None
    };
    let Some(parent) = resolve_node_mut(snap, &parent_path) else {
        return false;
    };
    reserve_block_children(&mut parent.children, 1);
    parent.children.insert(slot + 1, new_node);
    let Some(parent_leaf) = leaves.get(parent_id) else {
        return false;
    };
    assembled_paths.insert_children(
        parent_id,
        slot + 1,
        parent_leaf.children(),
        std::iter::once(new_id),
    );
    snap.insert_lookup_children(parent_id, slot + 1, &[new_id]);
    if let Some((flavour, flags, delta)) = edited_update {
        if let Some((old, new)) = delta {
            snap.lookup.replace_root_node(Some(old), Some(new));
        }
        snap.lookup.update_trimmed_flag(edited_id, &flavour, flags);
    }
    if let Some(delta) = new_summary {
        snap.lookup.add_root_summary(delta);
    }
    snap.lookup
        .update_trimmed_flag(new_id, &new_flavour, new_flags);
    true
}

#[allow(clippy::too_many_arguments)]
fn try_splice_merge(
    snap: &mut PageSnapshot,
    leaves: &mut LeafMap,
    assembled_paths: &mut AssembledPaths,
    dirty_ids: &BTreeSet<String>,
    target_id: &str,
    source_parent_id: &str,
    source_slot: usize,
    source_id: &str,
) -> bool {
    if target_id == source_id
        || target_id == source_parent_id
        || source_parent_id == source_id
        || leaves.contains_key(source_id)
        || !dirty_ids.iter().all(|id| id == target_id)
    {
        return false;
    }
    let (Some(parent_leaf), Some(target_leaf)) =
        (leaves.get(source_parent_id), leaves.get(target_id))
    else {
        return false;
    };
    let (Some(parent_path), Some(target_path)) = (
        assembled_paths.get(source_parent_id),
        assembled_paths.get(target_id),
    ) else {
        return false;
    };
    let Some(source_parent) = resolve_node_ref(snap, &parent_path) else {
        return false;
    };
    if source_parent.id != source_parent_id
        || matches!(source_parent.content, BlockContent::Database(_))
        || source_parent.children.len() != parent_leaf.children().len() + 1
        || source_slot >= source_parent.children.len()
        || source_parent.children[source_slot].id != source_id
        || !source_parent.children[source_slot].children.is_empty()
        || matches!(
            source_parent.children[source_slot].flavour.as_str(),
            "affine:page" | "affine:surface"
        )
    {
        return false;
    }
    if is_numbered_list(&source_parent.children[source_slot].content)
        || source_slot
            .checked_sub(1)
            .and_then(|i| source_parent.children.get(i))
            .is_some_and(|n| is_numbered_list(&n.content))
        || source_parent
            .children
            .get(source_slot + 1)
            .is_some_and(|n| is_numbered_list(&n.content))
    {
        return false;
    }
    if assembled_paths.child_slot_of(source_id, source_parent_id) != Some(source_slot) {
        return false;
    }
    let Some(target_node) = resolve_node_ref(snap, &target_path) else {
        return false;
    };
    if target_node.id != target_id
        || matches!(
            target_node.flavour.as_str(),
            "affine:page" | "affine:surface"
        )
    {
        return false;
    }
    if let Some(target_parent_path) = target_path.parent()
        && let Some(target_parent) = resolve_node_ref(snap, &target_parent_path)
        && matches!(target_parent.content, BlockContent::Database(_))
    {
        return false;
    }
    let target_dirty = dirty_ids.contains(target_id);
    if target_dirty && !can_patch_node_from_leaf(target_node, target_id, target_leaf) {
        return false;
    }

    // All read-only invariants passed; patch target before removing source so target_path
    // remains valid even when target is a trailing sibling under source_parent.
    let target_in_root = matches!(target_path, NodePath::Root(_));
    let source_in_root = matches!(parent_path, NodePath::Root(_));
    let target_update = if target_dirty {
        let Some(leaf) = leaves.get_mut(target_id) else {
            return false;
        };
        let Some(target_node) = resolve_node_mut(snap, &target_path) else {
            return false;
        };
        let old_flags = target_in_root.then(|| NodeContentFlags::of(target_node));
        let update = (leaf.flavour().to_owned(), leaf.trimmed_flags);
        apply_patch_node_from_leaf(target_node, leaf);
        let new_flags = target_in_root.then(|| NodeContentFlags::of(target_node));
        Some((update.0, update.1, old_flags.zip(new_flags)))
    } else {
        None
    };
    let removal = snap.prepare_remove_children(source_parent_id, source_slot, &[source_id]);
    let Some(source_parent) = resolve_node_mut(snap, &parent_path) else {
        return false;
    };
    let removed_summary =
        source_in_root.then(|| SubtreeSummary::of(&source_parent.children[source_slot]));
    source_parent.children.remove(source_slot);
    let Some(parent_leaf) = leaves.get(source_parent_id) else {
        return false;
    };
    assembled_paths.remove_children(
        source_parent_id,
        source_slot,
        parent_leaf.children(),
        std::iter::once(source_id),
        snap,
    );
    snap.commit_remove_children(removal);
    if let Some((flavour, flags, delta)) = target_update {
        if let Some((old, new)) = delta {
            snap.lookup.replace_root_node(Some(old), Some(new));
        }
        snap.lookup.update_trimmed_flag(target_id, &flavour, flags);
    }
    if let Some(delta) = removed_summary {
        snap.lookup.remove_root_summary(delta);
    }
    snap.lookup.remove_trimmed_flag(source_id);
    true
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use crate::{
        DocResult,
        read::PageSnapshot,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    pub(super) fn para(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    pub(super) fn verify_snapshot_and_paths(
        page: &PageDocSession,
        label: &str,
    ) -> DocResult<Arc<PageSnapshot>> {
        let cached = page.read_page_snapshot_arc()?;
        let uncached = page.read_page_snapshot_uncached()?;
        assert_eq!(*cached, uncached, "snapshot mismatch at {label}");
        assert_eq!(
            cached.root_content_summary().map(|s| s.counts()),
            cached
                .root
                .as_ref()
                .and_then(crate::read::RootContentSummary::scan)
                .map(|s| s.counts()),
            "root_content_summary mismatch at {label}"
        );
        assert!(
            cached.root.is_none() || cached.root_content_summary().is_some(),
            "missing root_content_summary at {label}"
        );
        for node in uncached
            .root
            .iter()
            .chain(uncached.detached.iter())
            .flat_map(|n| n.walk())
        {
            let got = cached
                .block(&node.id)
                .unwrap_or_else(|| panic!("missing block {} at {label}", node.id));
            assert_eq!(got, node, "block({}) mismatch at {label}", node.id);
            assert!(
                cached.has_same_trimmed_keys(&uncached, node),
                "trimmed keys mismatch for {} at {label}",
                node.id
            );
            assert_eq!(
                cached.materialized_props(got),
                uncached.materialized_props(node),
                "materialized_props({}) mismatch at {label}",
                node.id
            );
        }
        let cache = page.snapshot_cache_mut();
        assert!(
            cache.pending_topology_patch.is_none(),
            "pending_topology_patch not consumed at {label}"
        );
        let mut expected_paths = BTreeMap::new();
        let mut pending: Vec<_> = uncached
            .root
            .iter()
            .map(|node| (node, None, Vec::new()))
            .chain(
                uncached
                    .detached
                    .iter()
                    .enumerate()
                    .map(|(index, node)| (node, Some(index), Vec::new())),
            )
            .collect();
        while let Some((node, top, steps)) = pending.pop() {
            for (slot, child) in node.children.iter().enumerate() {
                let mut child_steps = steps.clone();
                child_steps.push(slot);
                pending.push((child, top, child_steps));
            }
            expected_paths.insert(node.id.as_str(), (top, steps));
        }
        for (id, path) in cache.assembled_paths.iter() {
            let path = path.unwrap_or_else(|| panic!("invalid assembled_path for {id} at {label}"));
            let resolved = super::resolve_node_ref(&cached, &path)
                .unwrap_or_else(|| panic!("stale assembled_path for {id} at {label}"));
            assert_eq!(resolved.id, id, "wrong path target for {id} at {label}");
            let parent = cached.parent_of(id);
            let expected = uncached.parent_of(id);
            assert_eq!(
                parent.map(|(node, slot)| (&node.id, slot)),
                expected.map(|(node, slot)| (&node.id, slot)),
                "{id} at {label}"
            );
            let (top, steps) = match &path {
                super::NodePath::Root(steps) => (None, steps),
                super::NodePath::Detached(index, steps) => (Some(*index), steps),
            };
            let (expected_top, expected_steps) = expected_paths.remove(id).unwrap();
            assert_eq!(
                (top, steps.as_slice()),
                (expected_top, expected_steps.as_slice()),
                "{id} at {label}"
            );
            match (&path, parent) {
                (super::NodePath::Root(_), Some((parent, slot))) => {
                    assert_eq!(
                        cache.assembled_paths.child_slot_of(id, &parent.id),
                        Some(slot),
                        "{id} at {label}"
                    );
                    assert!(std::ptr::eq(resolved, &parent.children[slot]));
                }
                (super::NodePath::Root(_), None) => assert_eq!(path.depth(), 0, "{id} at {label}"),
                (super::NodePath::Detached(..), parent) => {
                    assert!(parent.is_none(), "{id} at {label}")
                }
            }
        }
        assert!(expected_paths.is_empty(), "missing paths at {label}");
        assert_eq!(
            cache.assembled_paths.len(),
            cached.block_count(),
            "assembled_paths count mismatch at {label}"
        );
        drop(cache);
        Ok(cached)
    }

    pub(super) fn seed_multi_note_page(count: usize) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("splice-test", 1)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        for i in 0..count {
            page.add_block(
                &format!("p{i}"),
                para(&format!("line-{i} tail")),
                Some("note"),
                None,
                1,
            )?;
        }
        // Attach nested subtree under a trailing sibling to verify descendant path shifts.
        page.add_block("sub-parent", para("nested root"), Some("note"), None, 1)?;
        page.add_block(
            "sub-child",
            para("nested child"),
            Some("sub-parent"),
            None,
            1,
        )?;
        page.add_block(
            "sub-grandchild",
            para("nested grandchild"),
            Some("sub-child"),
            None,
            1,
        )?;
        page.add_block("p-last", para("last line"), Some("note"), None, 1)?;
        Ok(page)
    }

    #[test]
    fn paths_cover_empty_and_detached_trees_and_rebuild_after_many_removals() -> DocResult {
        let mut empty = PageDocSession::new("empty", 1)?;
        drop(verify_snapshot_and_paths(&empty, "empty")?);
        for id in ["detached-a", "detached-b"] {
            empty.add_block(id, para("detached"), None, None, 1)?;
            empty.add_block(format!("{id}-child"), para("nested"), Some(id), None, 1)?;
        }
        drop(verify_snapshot_and_paths(&empty, "detached trees")?);
        empty.add_block("root", BlockSpec::Page { title: "".into() }, None, None, 2)?;
        drop(verify_snapshot_and_paths(
            &empty,
            "root and detached trees",
        )?);

        let mut page = seed_multi_note_page(120)?;
        let snap = verify_snapshot_and_paths(&page, "before removal")?;
        assert!(snap.ensure_indexed());
        let ptr = Arc::as_ptr(&snap);
        drop(snap);
        let before = page.snapshot_cache_mut().assembled_paths.len();
        let ids: Vec<_> = (0..30).map(|i| ("note".into(), format!("p{i}"))).collect();
        assert!(page.delete_selected_blocks(&ids, None, 10)?.is_some());
        let snap = verify_snapshot_and_paths(&page, "after tombstone cleanup")?;
        assert_eq!(Arc::as_ptr(&snap), ptr);
        assert!(snap.has_live_index());
        let cache = page.snapshot_cache_mut();
        assert_eq!(cache.delete_range_splice_hits, 1);
        assert_eq!(cache.assembled_paths.len(), before - ids.len());
        assert_eq!(
            cache.assembled_paths.slot_count(),
            cache.assembled_paths.len()
        );
        assert!(!cache.assembled_paths.contains_key("p0"));
        Ok(())
    }

    #[test]
    fn split_and_merge_splice_in_place_at_start_middle_end_and_cross_parent() -> DocResult {
        let mut page = seed_multi_note_page(120)?;
        let initial = verify_snapshot_and_paths(&page, "initial")?;
        assert!(initial.ensure_indexed());
        let initial_ptr = Arc::as_ptr(&initial);
        drop(initial);

        // Start, middle, end splits with exclusive Arc -> in-place pointer reuse.
        for (target, new_id, offset, ts) in [
            ("p0", "p0-split", 6, 10),
            ("p60", "p60-split", 7, 11),
            ("p-last", "p-last-split", 4, 12),
        ] {
            assert!(
                page.split_text_block(target, new_id, offset, para(""), ts)?
                    .is_some()
            );
            assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
            assert!(page.read_page_snapshot_arc()?.has_live_index());
            let snap = verify_snapshot_and_paths(&page, &format!("split {target}"))?;
            assert_eq!(
                Arc::as_ptr(&snap),
                initial_ptr,
                "expected in-place splice without reallocating Arc on split {target}"
            );
            drop(snap);
        }

        // Start, middle, end merges with exclusive Arc -> in-place pointer reuse.
        for (target, source, ts) in [
            ("p0", "p0-split", 20),
            ("p60", "p60-split", 21),
            ("p-last", "p-last-split", 22),
        ] {
            let (_, commit) = page.merge_with_previous_text_block(target, source, "note", ts)?;
            assert!(commit.is_some());
            assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
            assert!(page.read_page_snapshot_arc()?.has_live_index());
            let snap = verify_snapshot_and_paths(&page, &format!("merge {source}"))?;
            assert_eq!(
                Arc::as_ptr(&snap),
                initial_ptr,
                "expected in-place splice without reallocating Arc on merge {source}"
            );
            assert!(snap.block(source).is_none());
            drop(snap);
        }

        // Cross-parent merge: merge p-last (under note) into sub-grandchild (under sub-child).
        let (join, commit) =
            page.merge_with_previous_text_block("sub-grandchild", "p-last", "note", 30)?;
        assert_eq!(join, "nested grandchild".encode_utf16().count() as u64);
        assert!(commit.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        let snap = verify_snapshot_and_paths(&page, "cross-parent merge")?;
        assert_eq!(Arc::as_ptr(&snap), initial_ptr);
        assert!(snap.block("p-last").is_none());
        drop(snap);
        Ok(())
    }

    #[test]
    fn split_indent_outdent_reorder_and_merge_keep_the_10k_lookup() -> DocResult {
        use crate::read::block_lookup::assert_lookup_matches_walk;

        let mut page = seed_multi_note_page(9_994)?;
        let snap = page.read_page_snapshot_arc()?;
        assert_eq!(snap.block_count(), 10_000);
        assert!(snap.ensure_indexed());
        let ptr = Arc::as_ptr(&snap);
        drop(snap);
        let builds = PageSnapshot::lookup_index_builds();
        for step in 0..5 {
            let ts = 1000 + step * 1000;
            assert!(
                match step {
                    0 => page
                        .split_text_block("p4999", "split", 4, para(""), ts)?
                        .is_some(),
                    1 => page
                        .reparent_block("p5000", "note", "split", 0, ts)?
                        .is_some(),
                    2 => page.dedent_block("p5000", ts)?.is_some(),
                    3 => page
                        .reparent_block("p5000", "note", "note", 5003, ts)?
                        .is_some(),
                    _ => page
                        .merge_with_previous_text_block("p4999", "split", "note", ts)?
                        .1
                        .is_some(),
                },
                "{step}"
            );
            let snap = page.read_page_snapshot_arc()?;
            assert!(snap.has_live_index(), "{step}");
            assert_eq!(Arc::as_ptr(&snap), ptr, "{step}");
            assert_eq!(snap.lookup_parent_is_after_child("p5000"), step == 1);
            assert_lookup_matches_walk(&snap);
            assert_eq!(*snap, page.read_page_snapshot_uncached()?);
        }
        assert_eq!(PageSnapshot::lookup_index_builds(), builds);
        Ok(())
    }

    #[test]
    fn splice_handles_double_commit_cancel_title_searchable_shared_arc_undo_and_remote() -> DocResult
    {
        let mut page = seed_multi_note_page(10)?;
        let _ = verify_snapshot_and_paths(&page, "warm")?;

        // 1. Two consecutive splits without reading snapshot -> fail closed and match uncached.
        page.split_text_block("p1", "p1a", 4, para(""), 10)?;
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        page.split_text_block("p1a", "p1b", 2, para(""), 11)?;
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        let _ = verify_snapshot_and_paths(&page, "double split")?;

        // 2. Split + Merge cancelling out without reading snapshot -> fail closed and match uncached.
        page.split_text_block("p2", "p2a", 4, para(""), 12)?;
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        page.merge_with_previous_text_block("p2", "p2a", "note", 13)?;
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        let _ = verify_snapshot_and_paths(&page, "split+merge cancel")?;

        // 3. Interleaved read_page_title() and read_searchable_page_snapshot() preserve pending patch.
        let base_snap = verify_snapshot_and_paths(&page, "before interleaved")?;
        let base_ptr = Arc::as_ptr(&base_snap);
        drop(base_snap);
        page.split_text_block("p3", "p3a", 4, para(""), 14)?;
        assert_eq!(page.read_page_title()?, Some("Title".into()));
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        let searchable = page.read_searchable_page_snapshot()?;
        assert!(searchable.block("p3a").is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        let after_interleaved = verify_snapshot_and_paths(&page, "after interleaved")?;
        assert_eq!(Arc::as_ptr(&after_interleaved), base_ptr);

        // 4. External Arc<PageSnapshot> holder forces shared fallback without mutating old snapshot.
        let held = after_interleaved;
        let held_before = (*held).clone();
        page.split_text_block("p4", "p4a", 4, para(""), 15)?;
        let next = verify_snapshot_and_paths(&page, "shared arc fallback")?;
        assert_ne!(Arc::as_ptr(&held), Arc::as_ptr(&next));
        assert_eq!(*held, held_before, "external Arc holder was mutated!");
        assert!(held.block("p4a").is_none());
        assert!(next.block("p4a").is_some());
        drop(held);
        drop(next);

        // 5. Undo / Redo after splice match uncached.
        assert!(page.undo()?.is_some());
        let _ = verify_snapshot_and_paths(&page, "after undo")?;
        assert!(page.redo()?.is_some());
        let _ = verify_snapshot_and_paths(&page, "after redo")?;

        // 6. Remote update after splice matches uncached.
        let mut peer = PageDocSession::new(page.guid(), 2)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let remote_commit = peer
            .split_text_block("p5", "p5-remote", 4, para(""), 20)?
            .unwrap();
        page.split_text_block("p6", "p6-local", 4, para(""), 21)?;
        page.apply_remote_update_v1(&remote_commit.update)?;
        let _ = verify_snapshot_and_paths(&page, "after remote update")?;
        Ok(())
    }

    #[test]
    fn split_reusing_prior_dangling_child_id_matches_uncached_for_exclusive_and_shared_arc()
    -> DocResult {
        use y_octo::{Any, SessionValue, TypePath, TypeTarget};

        for hold_shared in [false, true] {
            let mut page = PageDocSession::new("dangling-ghost", 1)?;
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Title".into(),
                },
                None,
                None,
                1,
            )?;
            page.add_block(
                "note-a",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            page.add_block(
                "note-b",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            page.add_block("p1", para("hello"), Some("note-b"), None, 1)?;
            // Pre-existing dangling reference "ghost" under Note A (earlier in root order).
            page.inner_mut().array_push(
                &TypeTarget::Path(TypePath::root("blocks").key("note-a").key("sys:children")),
                vec![SessionValue::Any(Any::String("ghost".into()))],
            )?;

            let warm = verify_snapshot_and_paths(&page, "warm dangling")?;
            let held = hold_shared.then(|| {
                let clone = (*warm).clone();
                (Arc::clone(&warm), clone)
            });
            drop(warm);

            assert!(
                page.split_text_block("p1", "ghost", 2, para(""), 10)?
                    .is_some()
            );
            assert!(
                page.snapshot_cache_mut().pending_topology_patch.is_none(),
                "dangling-referenced new_block_id must bypass direct splice (hold_shared={hold_shared})"
            );

            let label = if hold_shared {
                "dangling ghost shared"
            } else {
                "dangling ghost exclusive"
            };
            let snap = verify_snapshot_and_paths(&page, label)?;
            let note_a_ids: Vec<&str> = snap
                .block("note-a")
                .unwrap()
                .children
                .iter()
                .map(|c| c.id.as_str())
                .collect();
            let note_b_ids: Vec<&str> = snap
                .block("note-b")
                .unwrap()
                .children
                .iter()
                .map(|c| c.id.as_str())
                .collect();
            assert_eq!(note_a_ids, vec!["ghost"], "{label}");
            assert_eq!(note_b_ids, vec!["p1"], "{label}");
            assert!(snap.block("ghost").is_some(), "{label}");

            if let Some((held_arc, held_before)) = held {
                assert_ne!(Arc::as_ptr(&held_arc), Arc::as_ptr(&snap));
                assert_eq!(*held_arc, held_before, "held Arc mutated on {label}");
                assert!(held_arc.block("ghost").is_none(), "{label}");
            }
        }
        Ok(())
    }

    #[test]
    fn history_split_and_merge_splice_in_place_and_preserve_clean_topology() -> DocResult {
        use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

        let mut page = seed_multi_note_page(120)?;
        // Add a paragraph with UTF-16 emoji, bold, link, and @reference marks.
        page.add_block("rich", para(""), Some("note"), Some(20), 2)?;
        let rich_delta = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text("🎉 ".into()),
                format: Some(TextAttributes::from([("bold".into(), Any::True)])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("link".into()),
                format: Some(TextAttributes::from([(
                    "link".into(),
                    Any::String("https://example.com".into()),
                )])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "reference".into(),
                    Any::Object(Box::new(
                        [
                            ("type".into(), Any::String("LinkedPage".into())),
                            ("pageId".into(), Any::String("doc-target".into())),
                        ]
                        .into_iter()
                        .collect(),
                    )),
                )])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("🌍 tail".into()),
                format: None,
            },
        ];
        page.apply_text_delta("rich", "prop:text", &rich_delta, 3)?;

        let warm = verify_snapshot_and_paths(&page, "initial history")?;
        assert!(warm.ensure_indexed());
        let base_ptr = Arc::as_ptr(&warm);
        drop(warm);

        let verify_history_step = |page: &mut PageDocSession, label: &str| -> DocResult {
            {
                let cache = page.snapshot_cache_mut();
                assert!(
                    cache.pending_topology_patch.is_some(),
                    "expected pending_topology_patch at {label}"
                );
                assert!(
                    !cache.dirty_blocks.contains("note"),
                    "parent leaf must not be dirtied at {label}"
                );
            }
            // Phase 1/2 check: read_page_title() before read_page_snapshot_arc() keeps pending patch.
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            {
                let cache = page.snapshot_cache_mut();
                assert!(
                    cache.dirty_blocks.is_empty(),
                    "dirty_blocks after title at {label}"
                );
                assert!(
                    cache.pending_topology_patch.is_some(),
                    "read_page_title must not consume pending_topology_patch at {label}"
                );
            }
            assert!(page.read_page_snapshot_arc()?.has_live_index(), "{label}");
            let snap = verify_snapshot_and_paths(page, label)?;
            assert_eq!(
                Arc::as_ptr(&snap),
                base_ptr,
                "expected in-place Arc reuse at {label}"
            );
            let mut cold = PageDocSession::new(page.guid(), 99)?;
            cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
            assert_eq!(
                page.export_doc_json()?,
                cold.export_doc_json()?,
                "export_doc_json mismatch at {label}"
            );
            assert_eq!(
                crate::refs::extract_outbound_doc_refs(&snap),
                crate::refs::extract_outbound_doc_refs(&cold.read_page_snapshot()?),
                "outbound refs mismatch at {label}"
            );
            assert!(
                page.has_clean_topology(),
                "clean_topology must stay warm at {label}"
            );
            drop(snap);
            Ok(())
        };

        // 1. Split -> Undo -> Redo -> Undo across start, middle (rich UTF-16), end, and tail-split (2-entry).
        let split_cases = [
            ("p0", "p0-h", 5u64, "start-mid"),
            ("p0", "p0-tail", 11u64, "start-tail"),
            ("rich", "rich-h", 8u64, "rich-utf16"),
            ("p-last", "p-last-h", 4u64, "end-mid"),
            ("p-last", "p-last-tail", 9u64, "end-tail"),
        ];
        let mut ts = 20u64;
        for (target, new_id, offset, tag) in split_cases {
            ts += 1000;
            assert!(
                page.split_text_block(target, new_id, offset, para(""), ts)?
                    .is_some()
            );
            verify_history_step(&mut page, &format!("split {tag}"))?;
            assert!(page.undo()?.is_some());
            verify_history_step(&mut page, &format!("undo split {tag}"))?;
            assert!(page.redo()?.is_some());
            verify_history_step(&mut page, &format!("redo split {tag}"))?;
            assert!(page.undo()?.is_some());
            verify_history_step(&mut page, &format!("undo2 split {tag}"))?;
        }

        // 2. Merge -> Undo -> Redo (non-empty and empty source).
        ts += 1000;
        assert!(
            page.split_text_block("p20", "p20-empty", 12, para(""), ts)?
                .is_some()
        );
        verify_history_step(&mut page, "prep empty merge")?;
        for (target, source, tag) in [
            ("p20", "p20-empty", "empty-merge"),
            ("p1", "p2", "nonempty-merge"),
        ] {
            ts += 1000;
            assert!(
                page.merge_with_previous_text_block(target, source, "note", ts)?
                    .1
                    .is_some()
            );
            verify_history_step(&mut page, &format!("merge {tag}"))?;
            assert!(page.undo()?.is_some());
            verify_history_step(&mut page, &format!("undo merge {tag}"))?;
            assert!(page.redo()?.is_some());
            verify_history_step(&mut page, &format!("redo merge {tag}"))?;
        }

        // 3. Consecutive stack: Enter x 3 -> Undo x 3 -> Redo x 3 -> Enter.
        let mut cur = "p10".to_owned();
        for i in 0..3 {
            ts += 1000;
            let next = format!("chain-{i}");
            assert!(
                page.split_text_block(&cur, &next, 2, para(""), ts)?
                    .is_some()
            );
            verify_history_step(&mut page, &format!("chain enter {i}"))?;
            cur = next;
        }
        for i in 0..3 {
            assert!(page.undo()?.is_some());
            verify_history_step(&mut page, &format!("chain undo {i}"))?;
        }
        for i in 0..3 {
            assert!(page.redo()?.is_some());
            verify_history_step(&mut page, &format!("chain redo {i}"))?;
        }
        ts += 1000;
        assert!(
            page.split_text_block(&cur, "chain-after", 0, para(""), ts)?
                .is_some()
        );
        verify_history_step(&mut page, "chain final enter")?;
        Ok(())
    }

    #[test]
    fn history_splice_fails_closed_on_adversarial_and_special_cases() -> DocResult {
        use crate::schema::{ListType, SurfaceElementSpec};
        use crate::session::HistoryGroupId;

        let mut page = seed_multi_note_page(10)?;
        page.add_block(
            "num1",
            BlockSpec::List {
                list_type: ListType::Numbered,
                checked: false,
                text: "one".into(),
                order: Some(1),
            },
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "num2",
            BlockSpec::List {
                list_type: ListType::Numbered,
                checked: false,
                text: "two".into(),
                order: Some(2),
            },
            Some("note"),
            None,
            3,
        )?;
        page.add_block(
            "h1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Heading".into(),
            },
            Some("note"),
            None,
            4,
        )?;
        page.add_block("under-h1", para("hidden child"), Some("note"), None, 5)?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 6)?;
        page.add_surface_element(
            "surface",
            "s1",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,100,100]".into(),
                seed: 1,
                filled: true,
                text: None,
            },
            7,
        )?;
        let warm = verify_snapshot_and_paths(&page, "adv initial")?;
        drop(warm);

        // 1. Shared Arc<PageSnapshot> held across Undo/Redo leaves old Arc untouched.
        assert!(
            page.split_text_block("p3", "p3-s", 4, para(""), 100)?
                .is_some()
        );
        let held = verify_snapshot_and_paths(&page, "adv before shared undo")?;
        let held_copy = (*held).clone();
        assert!(page.undo()?.is_some());
        let after_undo = verify_snapshot_and_paths(&page, "adv shared undo")?;
        assert_ne!(Arc::as_ptr(&held), Arc::as_ptr(&after_undo));
        assert_eq!(*held, held_copy);
        drop(held);
        drop(after_undo);

        // 2. Numbered list split/undo/redo matches uncached numbered_index.
        assert!(
            page.split_text_block(
                "num1",
                "num1-s",
                1,
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    checked: false,
                    text: "".into(),
                    order: None,
                },
                200,
            )?
            .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "numbered split")?);
        assert!(page.undo()?.is_some());
        drop(verify_snapshot_and_paths(&page, "numbered undo")?);
        assert!(page.redo()?.is_some());
        drop(verify_snapshot_and_paths(&page, "numbered redo")?);

        // 3. Spoofing #1: merge lifting children -> Undo must NOT arm pending_topology_patch.
        assert!(
            page.merge_with_previous_text_block("p9", "sub-parent", "note", 300)?
                .1
                .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "lift merge")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        assert!(page.take_last_history_topology_patch().is_none());
        drop(verify_snapshot_and_paths(&page, "lift merge undo")?);

        // 4. Spoofing #2: collapsed heading split (index > slot + 1) -> Undo/Redo fail closed.
        assert!(
            page.split_text_block_with_collapsed("h1", "h1-after", 3, para(""), true, 400)?
                .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "collapsed h1 split")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        drop(verify_snapshot_and_paths(&page, "collapsed h1 undo")?);
        assert!(page.redo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        drop(verify_snapshot_and_paths(&page, "collapsed h1 redo")?);

        // 5. Spoofing #3: HistoryGroupId / structural_edit compound add_block + distant reorder_child.
        let group = HistoryGroupId::next();
        assert!(
            page.structural_edit_checked(
                500,
                Some(group),
                |p| {
                    p.add_block("grp-new", para("grouped"), Some("note"), Some(1), 500)?;
                    p.reorder_child("note", "p8", 2, 500)?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?
            .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "compound group")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        drop(verify_snapshot_and_paths(&page, "compound group undo")?);
        assert!(page.redo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        drop(verify_snapshot_and_paths(&page, "compound group redo")?);

        // 6. Surface order refresh invalidation clears pending_topology_patch & clean_topology.
        assert!(
            page.split_text_block("p4", "p4-surf", 4, para(""), 600)?
                .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "before surface dirty")?);
        // Simulate raw surface mutation flag so refresh_surfaces_after_history runs full refresh.
        let _ = page.inner_mut();
        drop(verify_snapshot_and_paths(&page, "after inner_mut")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        assert!(page.take_last_history_topology_patch().is_none());
        drop(verify_snapshot_and_paths(&page, "after inner_mut undo")?);

        Ok(())
    }

    #[test]
    fn history_origin_stack_prevents_compound_reuse_and_enforces_bound() -> DocResult {
        // 1. Astra P1-1 counterexample:
        //    [A, C, D, E] -> compound structural_edit (insert empty B at slot 1 + reorder E to 3 -> [A, B, C, E, D])
        //    -> direct merge B into A -> Undo(merge) restores [A, B, C, E, D]
        //    -> Undo compound structural_edit MUST NOT reuse B's origin and MUST restore [A, C, D, E].
        let mut page = PageDocSession::new("hist-origin-compound", 91)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Origin Stack".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        for (idx, id) in ["A", "C", "D", "E"].into_iter().enumerate() {
            page.add_block(
                id,
                para(&format!("block {id}")),
                Some("note"),
                None,
                3 + idx as u64,
            )?;
        }
        drop(verify_snapshot_and_paths(&page, "compound seed")?);

        assert!(
            page.structural_edit_checked(
                100,
                None,
                |p| {
                    p.add_block("B", para(""), Some("note"), Some(1), 100)?;
                    p.reorder_child("note", "E", 3, 100)?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?
            .is_some()
        );
        drop(verify_snapshot_and_paths(
            &page,
            "after compound insert+reorder",
        )?);

        assert!(
            page.merge_with_previous_text_block("A", "B", "note", 200)?
                .1
                .is_some()
        );
        drop(verify_snapshot_and_paths(&page, "after direct merge B->A")?);

        // Undo(merge) hits fast path and restores [A, B, C, E, D].
        assert!(page.undo()?.is_some());
        assert!(
            page.snapshot_cache_mut().pending_topology_patch.is_some(),
            "Undo(merge) should hit history splice fast path"
        );
        drop(verify_snapshot_and_paths(&page, "after undo merge")?);

        // Second Undo undoes the earlier compound edit: origin was consumed, so must fail closed.
        assert!(page.undo()?.is_some());
        assert!(
            page.snapshot_cache_mut().pending_topology_patch.is_none(),
            "Earlier compound edit must never reuse consumed B origin"
        );
        assert!(page.take_last_history_topology_patch().is_none());
        let restored = verify_snapshot_and_paths(&page, "after undo compound")?;
        let note_children: Vec<&str> = restored
            .block("note")
            .unwrap()
            .children
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(note_children, vec!["A", "C", "D", "E"]);
        drop(restored);

        // Subsequent forward Enter still works cleanly with exact uncached parity.
        assert!(
            page.split_text_block("A", "A-next", 3, para(""), 300)?
                .is_some()
        );
        drop(verify_snapshot_and_paths(
            &page,
            "enter after compound undo",
        )?);

        // 2. Shared Arc across Undo -> Redo (opposite direction) and consecutive same-direction Undo.
        assert!(
            page.split_text_block("C", "C-next", 3, para(""), 400)?
                .is_some()
        );
        let held = verify_snapshot_and_paths(&page, "before shared arc undo")?;
        let held_copy = (*held).clone();
        assert!(page.undo()?.is_some());
        let after_shared_undo = verify_snapshot_and_paths(&page, "after shared arc undo")?;
        assert_ne!(Arc::as_ptr(&held), Arc::as_ptr(&after_shared_undo));
        assert_eq!(*held, held_copy);
        drop(held);
        drop(after_shared_undo);

        // Redo(C-next) reverses direction cleanly.
        assert!(page.redo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        drop(verify_snapshot_and_paths(
            &page,
            "redo after shared arc undo",
        )?);

        // Consecutive Undo(C-next) then Undo(A-next) both consume their own origins; third Undo (seed) fails closed.
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        drop(verify_snapshot_and_paths(&page, "undo C-next")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_some());
        drop(verify_snapshot_and_paths(&page, "undo A-next")?);
        assert!(page.undo()?.is_some());
        assert!(page.snapshot_cache_mut().pending_topology_patch.is_none());
        drop(verify_snapshot_and_paths(&page, "third undo fails closed")?);

        // 3. 512-entry bounded stack eviction: 514 direct splits -> first 512 Undos hit fast path, 513th fails closed.
        let mut bounded = PageDocSession::new("hist-origin-bound", 92)?;
        bounded.add_block(
            "root",
            BlockSpec::Page {
                title: "Bounded".into(),
            },
            None,
            None,
            1,
        )?;
        bounded.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        bounded.add_block("p0", para("seed"), Some("note"), None, 3)?;
        drop(bounded.read_page_snapshot_arc()?);
        let mut cur = String::from("p0");
        for i in 1..=514 {
            let next = format!("s{i}");
            assert!(
                bounded
                    .split_text_block(&cur, &next, 0, para(""), 100 + i as u64)?
                    .is_some()
            );
            cur = next;
        }
        drop(bounded.read_page_snapshot_arc()?);
        for step in 0..512 {
            assert!(bounded.undo()?.is_some());
            assert!(
                bounded
                    .snapshot_cache_mut()
                    .pending_topology_patch
                    .is_some(),
                "Undo step {step} within 512 bound should hit splice fast path"
            );
            drop(bounded.read_page_snapshot_arc()?);
        }
        // 513th Undo corresponds to evicted origin -> must fail closed and still match uncached.
        assert!(bounded.undo()?.is_some());
        assert!(
            bounded
                .snapshot_cache_mut()
                .pending_topology_patch
                .is_none(),
            "513th Undo beyond 512 bound must fail closed"
        );
        drop(verify_snapshot_and_paths(
            &bounded,
            "513th undo after 512 eviction",
        )?);

        Ok(())
    }

    #[test]
    fn first_split_after_cold_open_grows_large_parent_leaf_children_geometrically() -> DocResult {
        let mut seed = PageDocSession::new("doc:leaf-geom-grow", 81)?;
        seed.untracked_edit(|p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "Geom".into(),
                },
                None,
                None,
                0,
            )?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for i in 0..10_000 {
                p.add_block(
                    format!("p{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Line 1.".into(),
                    },
                    Some("note"),
                    None,
                    0,
                )?;
            }
            Ok(())
        })?;
        let wire = seed.encode_update_v1()?;
        let mut page = PageDocSession::new("doc:leaf-geom-grow", 82)?;
        page.apply_remote_update_v1(&wire)?;
        let snap = page.read_page_snapshot_arc()?;
        drop(snap);
        assert_eq!(
            page.snapshot_cache_mut().leaves["note"].children_capacity(),
            10_000
        );

        page.split_text_block(
            "p5000",
            "p5000-split",
            4,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            100,
        )?;
        let snap = page.read_page_snapshot_arc()?;
        assert_eq!(snap.block_count(), 10_003);
        let cap = page.snapshot_cache_mut().leaves["note"].children_capacity();
        assert_eq!(cap, 10_312);
        Ok(())
    }
}

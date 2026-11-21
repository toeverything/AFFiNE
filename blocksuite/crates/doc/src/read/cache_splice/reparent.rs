//! Move one leaf in a warm snapshot after a direct reparent.

use std::sync::Arc;

use y_octo::{
    PathSegment::Key, SessionCommit, SessionOriginKind, SessionReadValue, TypePath, TypeTarget,
};

use crate::{
    DocResult,
    read::{
        BlockContent, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot,
        cache::SnapshotReadCache,
        cache_assemble::{CachedLeafBlock, NodePath, resolve_node_mut, resolve_node_ref},
    },
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    DirectTopologyHint, batch::under_collapsed_heading, is_numbered_list,
    shift_trailing_sibling_paths,
};

fn matches_reparent_commit(
    commits: &[SessionCommit<SelectionSnapshot>],
    old_parent_id: &str,
    new_parent_id: &str,
) -> bool {
    let [commit] = commits else {
        return false;
    };
    // History sends a hint only after `matches_history_reorder` checked the live children.
    let known_origin = match commit.origin_kind {
        SessionOriginKind::LocalTransact => true,
        SessionOriginKind::Undo { .. } | SessionOriginKind::Redo { .. } => {
            old_parent_id == new_parent_id
        }
        _ => false,
    };
    if !known_origin || !commit.subdocs_added.is_empty() || !commit.subdocs_removed.is_empty() {
        return false;
    }
    let mut old_changed = false;
    let mut new_changed = false;
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|path| path.root == "blocks") else {
            return false;
        };
        match path.segments.as_slice() {
            [Key(id), Key(field)]
                if field == "sys:children" && (id == old_parent_id || id == new_parent_id) =>
            {
                old_changed |= id == old_parent_id;
                new_changed |= id == new_parent_id;
            }
            _ => return false,
        }
    }
    old_changed && new_changed
}

fn is_expanded(node: &BlockNode) -> bool {
    node.props
        .get("prop:collapsed")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
        && node
            .props
            .get("prop:hidden")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
}

fn is_body_parent(node: &BlockNode) -> bool {
    is_expanded(node)
        && match &node.content {
            BlockContent::Paragraph {
                kind, collapsed, ..
            } => !collapsed && kind.heading_level().is_none(),
            BlockContent::List { collapsed, .. } => !collapsed && !is_numbered_list(&node.content),
            _ => false,
        }
}

fn visible_body_path(snap: &PageSnapshot, path: &NodePath) -> Option<()> {
    let NodePath::Root(steps) = path else {
        return None;
    };
    let (&note_slot, rest) = steps.as_slice().split_first()?;
    let root = snap
        .root
        .as_ref()
        .filter(|root| root.flavour == "affine:page")?;
    let mut node = root.children.get(note_slot)?;
    if !node.is_page_visible_note() || !is_expanded(node) {
        return None;
    }
    for &slot in rest {
        if under_collapsed_heading(node.children.get(..slot)?) {
            return None;
        }
        node = node.children.get(slot)?;
        if !is_body_parent(node) {
            return None;
        }
    }
    Some(())
}

fn same_children(node: &BlockNode, leaf: &CachedLeafBlock) -> bool {
    node.flavour == leaf.flavour
        && node.children.len() == leaf.children.len()
        && node
            .children
            .iter()
            .zip(&leaf.children)
            .all(|(child, id)| child.id == *id)
}

impl SnapshotReadCache {
    /// `true` when `commit` changed only the children of `parent_id`, and the live children
    /// are the cached ones after the leaf `block_id` moved from `old_slot` to `new_slot`.
    ///
    /// The check reads each slot that the move touches, so it also refuses a commit that
    /// restored or removed a different child in this range.
    pub(crate) fn matches_history_reorder(
        &self,
        page: &PageDocSession,
        commit: &SessionCommit<SelectionSnapshot>,
        parent_id: &str,
        block_id: &str,
        (old_slot, new_slot): (usize, usize),
    ) -> bool {
        let [change] = commit.changed.as_slice() else {
            return false;
        };
        if !change.keys.is_empty()
            || !change.path.as_ref().is_some_and(|path| {
                path.root == "blocks"
                    && matches!(path.segments.as_slice(), [Key(id), Key(field)]
                        if id == parent_id && field == "sys:children")
            })
        {
            return false;
        }
        let Some((children, slot)) = self.history_splice_parent_context(parent_id, block_id) else {
            return false;
        };
        if slot != old_slot || new_slot == old_slot || new_slot >= children.len() {
            return false;
        }
        let lo = old_slot.min(new_slot);
        let hi = old_slot.max(new_slot);
        let mut expected: Vec<&str> = children[lo..=hi].iter().map(String::as_str).collect();
        if old_slot < new_slot {
            expected.rotate_left(1);
        } else {
            expected.rotate_right(1);
        }
        let parent = TypeTarget::Path(TypePath::root("blocks").key(parent_id));
        let Ok(Some(SessionReadValue::Array(array))) =
            page.inner().get_map_value(&parent, "sys:children")
        else {
            return false;
        };
        // The call also compares the total length.
        page.inner()
            .verify_array_str_slice(
                &TypeTarget::Identity(array),
                children.len() as u64,
                lo as u64,
                &expected,
            )
            .unwrap_or(false)
    }

    pub(super) fn queue_reparent(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        hint: DirectTopologyHint,
    ) -> bool {
        let DirectTopologyHint::Reparent {
            old_parent_id,
            new_parent_id,
            ..
        } = &hint
        else {
            return false;
        };
        let matched = matches_reparent_commit(commits, old_parent_id, new_parent_id);
        self.pending_topology_patch = Some(hint);
        if !matched {
            self.discard_pending_topology_patch();
        }
        matched
    }

    pub(in crate::read) fn discard_pending_reparent(&mut self) {
        if matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::Reparent { .. })
        ) {
            self.discard_pending_topology_patch();
        }
    }

    pub(in crate::read) fn finish_pending_reparent(&mut self, page: &PageDocSession) -> DocResult {
        if !matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::Reparent { .. })
        ) {
            return Ok(());
        }
        if let Some(hint) = self.pending_topology_patch.take()
            && self.splice_reparent(page, &hint).is_none()
        {
            self.pending_topology_patch = Some(hint);
            self.discard_pending_topology_patch();
            page.refresh_block_leaves(self)?;
        }
        Ok(())
    }

    fn splice_reparent(&mut self, page: &PageDocSession, hint: &DirectTopologyHint) -> Option<()> {
        let DirectTopologyHint::Reparent {
            old_parent_id,
            new_parent_id,
            moved_id,
            old_slot,
            new_slot,
        } = hint
        else {
            return None;
        };
        if !self.is_clean_warm_for_topology_splice() {
            return None;
        }
        let (old_slot, new_slot) = (*old_slot, *new_slot);
        let snap = Arc::get_mut(self.assembled.as_mut()?)?;
        if !Arc::ptr_eq(
            &snap.surface_ref_registration,
            &page.surface_ref_registration(),
        ) {
            return None;
        }
        let old_path = self.assembled_paths.get(old_parent_id)?;
        let same_parent = old_parent_id == new_parent_id;
        let new_path = if same_parent {
            old_path
        } else {
            self.assembled_paths.get(new_parent_id)?
        };
        if new_path.depth() >= MAX_BLOCK_DEPTH {
            return None;
        }
        let old_parent = resolve_node_ref(snap, old_path)?;
        let new_parent = if same_parent {
            old_parent
        } else {
            resolve_node_ref(snap, new_path)?
        };
        let moved = old_parent.children.get(old_slot)?;
        let moved_leaf = self.leaves.get(moved_id)?;
        if old_parent.id != *old_parent_id
            || new_parent.id != *new_parent_id
            || moved.id != *moved_id
            || !same_children(old_parent, self.leaves.get(old_parent_id)?)
            || (!same_parent && !same_children(new_parent, self.leaves.get(new_parent_id)?))
            || !moved.children.is_empty()
            || !same_children(moved, moved_leaf)
            || !(is_body_parent(moved)
                || matches!(moved.content, BlockContent::Code { .. }) && is_expanded(moved))
            || self.assembled_paths.get(moved_id)?.child_slot_of(old_path) != Some(old_slot)
        {
            return None;
        }

        if same_parent {
            let siblings = &old_parent.children;
            if new_slot >= siblings.len()
                || under_collapsed_heading(&siblings[..old_slot])
                || under_collapsed_heading(&siblings[..new_slot + usize::from(new_slot > old_slot)])
            {
                return None;
            }
            visible_body_path(snap, old_path)?;
            let (prev, next) = match new_slot.cmp(&old_slot) {
                std::cmp::Ordering::Less => (new_slot.checked_sub(1), new_slot),
                std::cmp::Ordering::Greater => (Some(new_slot), new_slot + 1),
                std::cmp::Ordering::Equal => (None, siblings.len()),
            };
            if [
                old_slot.checked_sub(1).and_then(|slot| siblings.get(slot)),
                siblings.get(old_slot + 1),
                prev.and_then(|slot| siblings.get(slot)),
                siblings.get(next),
            ]
            .into_iter()
            .flatten()
            .any(|node| is_numbered_list(&node.content))
            {
                return None;
            }

            if old_slot != new_slot {
                let depth = old_path.depth();
                let parent = resolve_node_mut(snap, old_path)?;
                let children = &mut self.leaves.get_mut(old_parent_id)?.children;
                let moved_id = children.remove(old_slot);
                children.insert(new_slot, moved_id);
                let moved = parent.children.remove(old_slot);
                parent.children.insert(new_slot, moved);

                let lo = old_slot.min(new_slot);
                let hi = old_slot.max(new_slot);
                shift_trailing_sibling_paths(
                    &parent.children[lo..=hi],
                    lo,
                    depth,
                    &mut self.assembled_paths,
                );
            }
            snap.lookup.reset_index();
            #[cfg(test)]
            {
                self.reparent_splice_hits += 1;
            }
            return Some(());
        }

        // In either move the inner parent precedes the outer slot. Its path stays valid.
        let (outer_path, inner_path, inner_slot, indent) =
            if let Some(slot) = new_path.child_slot_of(old_path) {
                if old_slot.checked_sub(1) != Some(slot)
                    || new_slot != new_parent.children.len()
                    || under_collapsed_heading(&new_parent.children)
                {
                    return None;
                }
                (old_path, new_path, slot, true)
            } else {
                let slot = old_path.child_slot_of(new_path)?;
                if new_slot.checked_sub(1) != Some(slot)
                    || old_slot + 1 != old_parent.children.len()
                    || under_collapsed_heading(&old_parent.children[..old_slot])
                {
                    return None;
                }
                (new_path, old_path, slot, false)
            };
        visible_body_path(snap, inner_path)?;
        if [
            old_slot
                .checked_sub(1)
                .and_then(|slot| old_parent.children.get(slot)),
            old_parent.children.get(old_slot + 1),
            new_slot
                .checked_sub(1)
                .and_then(|slot| new_parent.children.get(slot)),
            new_parent.children.get(new_slot),
        ]
        .into_iter()
        .flatten()
        .any(|node| is_numbered_list(&node.content))
        {
            return None;
        }

        let old_depth = old_path.depth();
        let new_depth = new_path.depth();
        let moved_path = new_path.child(new_slot);
        let outer = resolve_node_mut(snap, outer_path)?;
        let moved_child_id = self
            .leaves
            .get_mut(old_parent_id)?
            .children
            .remove(old_slot);
        self.leaves
            .get_mut(new_parent_id)?
            .children
            .insert(new_slot, moved_child_id);

        let (old_tail, new_tail) = if indent {
            let moved = outer.children.remove(old_slot);
            outer.children[inner_slot].children.push(moved);
            (&outer.children[old_slot..], &[][..])
        } else {
            let moved = outer.children[inner_slot].children.remove(old_slot);
            outer.children.insert(new_slot, moved);
            (&[][..], &outer.children[new_slot + 1..])
        };
        // The inner parent changes at its end. Only the outer parent can have trailing paths.
        shift_trailing_sibling_paths(old_tail, old_slot, old_depth, &mut self.assembled_paths);
        shift_trailing_sibling_paths(new_tail, new_slot + 1, new_depth, &mut self.assembled_paths);
        snap.lookup.reset_index();
        *self.assembled_paths.get_mut(moved_id)? = moved_path;
        #[cfg(test)]
        {
            self.reparent_splice_hits += 1;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use y_octo::{Any, SessionValue};

    use crate::{
        DocResult,
        read::{
            DirectTopologyPatch, MAX_BLOCK_DEPTH, PageSnapshot,
            cache_splice::tests::{para, seed_multi_note_page, verify_snapshot_and_paths},
        },
        schema::{BlockSpec, ListType, ParagraphType, SurfaceElementSpec},
        session::PageDocSession,
    };

    fn assert_hits(page: &PageDocSession, hits: usize) {
        assert_eq!(page.snapshot_cache_mut().reparent_splice_hits, hits);
    }

    fn cold_parity(page: &PageDocSession, label: &str) -> DocResult<Arc<PageSnapshot>> {
        let hot = verify_snapshot_and_paths(page, label)?;
        let mut cold = PageDocSession::new(page.guid(), 42)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(*hot, cold.read_page_snapshot()?, "{label}");
        assert_eq!(page.export_doc_json()?, cold.export_doc_json()?, "{label}");
        Ok(hot)
    }

    #[test]
    fn indent_outdent_indent_on_large_page_matches_cold_reads() -> DocResult {
        let seed = seed_multi_note_page(9_994)?;
        let update = seed.encode_update_v1()?;
        for (moved, parent, slot) in [
            ("p1", "p0", 0),
            ("p4997", "p4996", 0),
            ("p-last", "sub-parent", 1),
        ] {
            for shared in [false, true] {
                let mut page = PageDocSession::new(seed.guid(), 44)?;
                page.apply_remote_update_v1(&update)?;
                let mut hits = 0;
                for (step, indent) in [true, false, true].into_iter().enumerate() {
                    let before = page.read_page_snapshot_arc()?;
                    let ptr = Arc::as_ptr(&before);
                    let old = shared.then(|| (*before).clone());
                    let held = shared.then(|| Arc::clone(&before));
                    assert_eq!(before.block_count(), 10_000);
                    assert!(before.block(moved).is_some());
                    drop(before);
                    let now = 100 + step as u64;
                    let commit = if indent {
                        page.reparent_block(moved, "note", parent, slot, now)?
                    } else {
                        page.dedent_block(moved, now)?
                    };
                    assert!(commit.is_some());
                    assert!(page.snapshot_cache_mut().has_pending_topology_patch());
                    let after = cold_parity(&page, moved)?;
                    assert_eq!(ptr == Arc::as_ptr(&after), !shared, "{moved}, step {step}");
                    hits += usize::from(!shared);
                    assert_hits(&page, hits);
                    let parent = after.block(if indent { parent } else { "note" }).unwrap();
                    assert!(parent.children.iter().any(|child| child.id == moved));
                    if let (Some(held), Some(old)) = (held, old) {
                        assert_eq!(*held, old);
                        assert_eq!(held.block(moved), old.block(moved));
                    }
                }
            }
        }
        Ok(())
    }

    fn set_true(page: &mut PageDocSession, id: &str, field: &str) -> DocResult {
        page.set_block_prop(id, field, SessionValue::Any(Any::True), 4)?;
        Ok(())
    }

    fn numbered(page: &mut PageDocSession, parent: &str, slot: Option<u64>) -> DocResult {
        page.add_block(
            "numbered",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "numbered".into(),
                checked: false,
                order: Some(1),
            },
            Some(parent),
            slot,
            3,
        )?;
        Ok(())
    }

    #[test]
    fn reparent_falls_back_for_hidden_numbered_non_leaf_and_unmatched_moves() -> DocResult {
        for case in [
            "expand parent",
            "non-leaf",
            "numbered member",
            "numbered source neighbor",
            "numbered destination neighbor",
            "collapsed heading",
            "hidden note",
            "move into later sibling",
            "insert before last destination child",
            "insert past adjacent slot",
        ] {
            let mut page = seed_multi_note_page(5)?;
            let (moved, old, target, slot) = match case {
                "expand parent" => {
                    set_true(&mut page, "p1", "prop:collapsed")?;
                    ("p2", "note", "p1", 0)
                }
                "non-leaf" => {
                    page.add_block("child", para("child"), Some("p2"), None, 3)?;
                    ("p2", "note", "p1", 0)
                }
                "numbered member" => {
                    numbered(&mut page, "note", Some(2))?;
                    ("numbered", "note", "p1", 0)
                }
                "numbered source neighbor" => {
                    numbered(&mut page, "note", Some(3))?;
                    ("p2", "note", "p1", 0)
                }
                "numbered destination neighbor" => {
                    numbered(&mut page, "p1", None)?;
                    ("p2", "note", "p1", 1)
                }
                "collapsed heading" => {
                    page.add_block(
                        "heading",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H1,
                            text: "heading".into(),
                        },
                        Some("note"),
                        Some(1),
                        3,
                    )?;
                    set_true(&mut page, "heading", "prop:collapsed")?;
                    ("p2", "note", "p1", 0)
                }
                "hidden note" => {
                    set_true(&mut page, "note", "prop:hidden")?;
                    ("p2", "note", "p1", 0)
                }
                "move into later sibling" => ("p2", "note", "p3", 0),
                "insert before last destination child" => {
                    page.add_block("child", para("child"), Some("p1"), None, 3)?;
                    ("p2", "note", "p1", 0)
                }
                "insert past adjacent slot" => ("sub-grandchild", "sub-child", "sub-parent", 0),
                _ => unreachable!(),
            };
            let held = page.read_page_snapshot_arc()?;
            let old_snapshot = (*held).clone();
            drop(held);
            assert!(
                page.reparent_block(moved, old, target, slot, 100)?
                    .is_some(),
                "{case}"
            );
            let after = cold_parity(&page, case)?;
            assert_hits(&page, 0);
            assert_ne!(*after, old_snapshot, "{case}");
        }
        Ok(())
    }

    #[test]
    fn same_parent_reorders_keep_snapshot_and_shift_nested_paths() -> DocResult {
        let mut page = seed_multi_note_page(9_994)?;
        let before = page.read_page_snapshot_arc()?;
        let ptr = Arc::as_ptr(&before);
        drop(before);

        for (step, slot) in [100, 9_995, 9_995].into_iter().enumerate() {
            assert!(
                page.reparent_block("p-last", "note", "note", slot, 100 + step as u64)?
                    .is_some()
            );
            assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            let after = cold_parity(&page, "same-parent reorder")?;
            assert_eq!(Arc::as_ptr(&after), ptr);
            assert_eq!(
                after.block("note").unwrap().children[slot as usize].id,
                "p-last"
            );
            assert_eq!(after.block("sub-grandchild").unwrap().id, "sub-grandchild");
            assert_hits(&page, step + 1);
        }
        Ok(())
    }

    #[test]
    fn same_parent_reorders_rebuild_for_collapsed_headings_numbering_and_shared_snapshots()
    -> DocResult {
        for case in [
            "hidden destination up",
            "hidden destination down",
            "numbered right",
            "shared",
        ] {
            let mut page = seed_multi_note_page(2)?;
            let mut add_heading = |id: &str, slot, collapsed| -> DocResult {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: id.into(),
                    },
                    Some("note"),
                    Some(slot),
                    3,
                )?;
                if collapsed {
                    set_true(&mut page, id, "prop:collapsed")?;
                }
                Ok(())
            };
            let (moved, src, dst) = match case {
                "hidden destination up" => {
                    add_heading("closed", 0, true)?;
                    add_heading("open", 2, false)?;
                    ("p1", 3, 1)
                }
                "hidden destination down" => {
                    add_heading("closed", 1, true)?;
                    ("p0", 0, 1)
                }
                "numbered right" => {
                    numbered(&mut page, "note", Some(3))?;
                    ("p0", 0, 2)
                }
                "shared" => ("p1", 1, 0),
                _ => unreachable!(),
            };
            let before = page.read_page_snapshot_arc()?;
            let held = (case == "shared").then(|| Arc::clone(&before));
            let ptr = Arc::as_ptr(&before);
            drop(before);
            if case == "numbered right" {
                let hint = super::DirectTopologyHint::Reparent {
                    old_parent_id: "note".into(),
                    new_parent_id: "note".into(),
                    moved_id: moved.into(),
                    old_slot: src,
                    new_slot: dst,
                };
                assert!(
                    page.snapshot_cache_mut()
                        .splice_reparent(&page, &hint)
                        .is_none()
                );
            }
            assert!(
                page.reparent_block(moved, "note", "note", dst as u64, 100)?
                    .is_some()
            );
            assert_eq!(
                page.snapshot_cache_mut().has_pending_topology_patch(),
                case != "numbered right",
            );
            let after = cold_parity(&page, case)?;
            assert_eq!(after.block("note").unwrap().children[dst].id, moved);
            assert_hits(&page, 0);
            if let Some(held) = held {
                assert_ne!(Arc::as_ptr(&after), ptr);
                assert_eq!(held.block("note").unwrap().children[src].id, moved);
            }
        }
        Ok(())
    }

    /// The moved leaf, its slot before the edit, and its slot after the edit.
    type Move = (&'static str, usize, usize);

    fn reorder_patch(old_slot: usize, new_slot: usize) -> Option<DirectTopologyPatch> {
        Some(DirectTopologyPatch::Reorder {
            parent_id: "note".into(),
            old_slot,
            new_slot,
        })
    }

    #[test]
    fn same_parent_reorder_history_keeps_snapshot_selection_and_v1_bytes() -> DocResult {
        let seed = seed_multi_note_page(9_994)?;
        let update = seed.encode_update_v1()?;
        let moves: [Move; 5] = [
            ("p10", 10, 9),
            ("p10", 10, 11),
            ("p5000", 5_000, 100),
            ("p100", 100, 5_000),
            ("p-last", 9_995, 0),
        ];
        for (moved, src, dst) in moves {
            let mut page = PageDocSession::new(seed.guid(), 44)?;
            page.apply_remote_update_v1(&update)?;
            // This copy makes the same edit as a compound step and has no splice.
            let mut compound = PageDocSession::new(seed.guid(), 44)?;
            compound.apply_remote_update_v1(&update)?;
            let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
            let before = page.export_doc_json()?;

            let selection = page.capture_selection_snapshot(moved, 1, moved, 3)?;
            page.reparent_block(moved, "note", "note", dst as u64, 100)?
                .unwrap();
            assert!(page.set_undo_selection_snapshot(selection)?);
            compound.structural_edit(100, |p| {
                p.reparent_block(moved, "note", "note", dst as u64, 100)
                    .map(drop)
            })?;
            drop(cold_parity(&page, moved)?);
            let after = page.export_doc_json()?;
            assert_hits(&page, 1);

            for (step, redo) in [false, true, false, true].into_iter().enumerate() {
                let label = format!("{moved} {src} -> {dst}, history step {step}");
                let (commit, plain) = if redo {
                    (page.redo()?.unwrap(), compound.redo()?.unwrap())
                } else {
                    (page.undo()?.unwrap(), compound.undo()?.unwrap())
                };
                assert_eq!(commit.update, plain.update, "{label}");
                // The editor reads the title before it reads the next snapshot.
                assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
                assert!(page.snapshot_cache_mut().has_pending_topology_patch());
                let (old_slot, new_slot) = if redo { (src, dst) } else { (dst, src) };
                assert_eq!(
                    page.take_last_history_topology_patch(),
                    reorder_patch(old_slot, new_slot),
                    "{label}"
                );
                // The host supplies the selection for each later step.
                if step == 0 {
                    let meta = commit.selection_meta.unwrap();
                    let selection = page.resolve_selection_snapshot(&meta)?.unwrap();
                    assert_eq!(selection.anchor, (moved.into(), 1), "{label}");
                    assert_eq!(selection.focus, (moved.into(), 3), "{label}");
                }
                assert!(page.has_clean_topology(), "{label}");
                let snapshot = cold_parity(&page, &label)?;
                assert_eq!(Arc::as_ptr(&snapshot), ptr, "{label}");
                assert_eq!(
                    snapshot.block("note").unwrap().children[new_slot].id,
                    moved,
                    "{label}"
                );
                drop(snapshot);
                assert_hits(&page, step + 2);
                let expected = if redo { &after } else { &before };
                assert_eq!(&page.export_doc_json()?, expected, "{label}");
                assert_eq!(
                    page.encode_update_v1()?,
                    compound.encode_update_v1()?,
                    "{label}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn reorder_split_and_reorder_history_steps_keep_their_order() -> DocResult {
        let mut page = seed_multi_note_page(8)?;
        let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
        let mut states = vec![page.export_doc_json()?];
        page.reparent_block("p5", "note", "note", 1, 100)?.unwrap();
        drop(cold_parity(&page, "first reorder")?);
        states.push(page.export_doc_json()?);
        page.split_text_block("p5", "split", 2, para(""), 110)?
            .unwrap();
        drop(cold_parity(&page, "split")?);
        states.push(page.export_doc_json()?);
        page.reparent_block("split", "note", "note", 6, 120)?
            .unwrap();
        drop(cold_parity(&page, "second reorder")?);
        states.push(page.export_doc_json()?);

        for redo in [false, true, false] {
            for step in 0..3 {
                let commit = if redo { page.redo()? } else { page.undo()? };
                assert!(commit.is_some());
                let patch = page.take_last_history_topology_patch();
                let reorder = matches!(patch, Some(DirectTopologyPatch::Reorder { .. }));
                assert!(patch.is_some(), "redo {redo}, step {step}");
                assert_eq!(reorder, step != 1, "redo {redo}, step {step}");
                let snapshot = cold_parity(&page, "history")?;
                assert_eq!(Arc::as_ptr(&snapshot), ptr, "redo {redo}, step {step}");
                let state = if redo { step + 1 } else { 2 - step };
                assert_eq!(page.export_doc_json()?, states[state]);
            }
        }
        Ok(())
    }

    #[test]
    fn reorder_history_rebuilds_after_other_edits_and_for_unsafe_snapshots() -> DocResult {
        for case in [
            "remote insert in range",
            "remote delete in range",
            "remote edit out of range",
            "local text edit",
            "cold cache",
            "unread reorder",
            "numbered neighbor",
            "same slot",
            "shared snapshot",
            "hidden destination",
        ] {
            let mut page = seed_multi_note_page(8)?;
            let (moved, dst) = match case {
                "numbered neighbor" => {
                    numbered(&mut page, "note", Some(1))?;
                    ("p6", 2)
                }
                "same slot" => ("p6", 6),
                "hidden destination" => {
                    for (id, slot) in [("closed", 0), ("open", 2)] {
                        page.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::H1,
                                text: id.into(),
                            },
                            Some("note"),
                            Some(slot),
                            3,
                        )?;
                    }
                    set_true(&mut page, "closed", "prop:collapsed")?;
                    ("p0", 4)
                }
                _ => ("p6", 2),
            };
            if case != "cold cache" {
                drop(page.read_page_snapshot_arc()?);
            }
            let before = page.export_doc_json()?;
            page.reparent_block(moved, "note", "note", dst, 100)?
                .unwrap();
            if !matches!(case, "cold cache" | "unread reorder") {
                drop(cold_parity(&page, case)?);
            }
            let mut peer = PageDocSession::new(page.guid(), 55)?;
            peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
            let remote = match case {
                "remote insert in range" => {
                    peer.add_block("remote", para("remote"), Some("note"), Some(4), 110)?
                }
                "remote delete in range" => peer.delete_block_subtree("note", "p3", 110)?,
                "remote edit out of range" => peer.insert_text("p7", "prop:text", 0, "x", 110)?,
                _ => None,
            };
            if let Some(remote) = remote {
                page.apply_remote_update_v1(&remote.update)?;
                drop(cold_parity(&page, case)?);
            } else if case == "local text edit" {
                page.insert_text("p3", "prop:text", 0, "x", 1_000)?;
                drop(cold_parity(&page, case)?);
                assert!(page.undo()?.is_some());
                drop(cold_parity(&page, case)?);
            }
            // These two cases pass the check of the children. The snapshot read rejects them.
            let checked = matches!(case, "shared snapshot" | "hidden destination");
            let held = (case == "shared snapshot")
                .then(|| page.read_page_snapshot_arc())
                .transpose()?;
            let held_copy = held.as_ref().map(|held| (**held).clone());
            let hits = page.snapshot_cache_mut().reparent_splice_hits;
            for redo in [false, true] {
                let commit = if redo { page.redo()? } else { page.undo()? };
                assert!(commit.is_some(), "{case}, redo {redo}");
                if !(checked && redo) {
                    assert_eq!(
                        page.take_last_history_topology_patch().is_some(),
                        checked,
                        "{case}, redo {redo}"
                    );
                    assert_eq!(
                        page.snapshot_cache_mut().has_pending_topology_patch(),
                        checked,
                        "{case}, redo {redo}"
                    );
                }
                drop(cold_parity(&page, case)?);
                if !redo {
                    assert_hits(&page, hits);
                    if !case.starts_with("remote") {
                        assert_eq!(page.export_doc_json()?, before, "{case}");
                    }
                }
            }
            assert_eq!(held.as_deref(), held_copy.as_ref(), "{case}");
        }
        Ok(())
    }

    #[test]
    fn indent_past_max_block_depth_rebuilds() -> DocResult {
        let mut page = seed_multi_note_page(0)?;
        let mut parent = "note".to_owned();
        for depth in 2..MAX_BLOCK_DEPTH {
            let child = format!("deep{depth}");
            page.add_block(&child, para("deep parent"), Some(&parent), None, 3)?;
            parent = child;
        }
        page.add_block("target", para("target"), Some(&parent), None, 4)?;
        page.add_block("moved", para("leaf"), Some(&parent), None, 5)?;
        drop(page.read_page_snapshot_arc()?);
        assert!(
            page.reparent_block("moved", &parent, "target", 0, 100)?
                .is_some()
        );
        let after = cold_parity(&page, "over depth limit")?;
        assert!(after.block("target").unwrap().children.is_empty());
        assert_hits(&page, 0);
        Ok(())
    }

    #[test]
    fn pending_reparent_survives_title_reads_and_rebuilds_after_searches_and_commits() -> DocResult
    {
        for interrupt in [
            "title",
            "title after a reorder",
            "search",
            "local",
            "remote",
            "surface",
            "second reparent",
        ] {
            let mut page = seed_multi_note_page(7)?;
            page.add_block("surface", BlockSpec::Surface, Some("root"), None, 3)?;
            let mut peer = PageDocSession::new(page.guid(), 55)?;
            peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
            drop(page.read_page_snapshot_arc()?);
            let (parent, slot) = match interrupt {
                "title after a reorder" => ("note", 5),
                _ => ("p1", 0),
            };
            let commit = page.reparent_block("p2", "note", parent, slot, 100)?;
            assert!(commit.is_some());
            assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            match interrupt {
                "title" | "title after a reorder" => {
                    assert_eq!(page.read_page_title()?.as_deref(), Some("Title"))
                }
                "search" => {
                    let search = page.read_searchable_page_snapshot()?;
                    assert_eq!(search.block("p1").unwrap().children[0].id, "p2");
                    assert!(
                        search
                            .block("note")
                            .unwrap()
                            .children
                            .iter()
                            .all(|node| node.id != "p2")
                    );
                }
                "local" => {
                    page.set_block_prop("p3", "prop:collapsed", SessionValue::Any(Any::True), 110)?;
                }
                "remote" => {
                    let update = peer
                        .set_block_prop("p3", "prop:collapsed", SessionValue::Any(Any::True), 110)?
                        .unwrap()
                        .update;
                    page.apply_remote_update_v1(&update)?;
                }
                "surface" => {
                    page.add_surface_element(
                        "surface",
                        "shape",
                        "a0",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[0,0,100,100]".into(),
                            seed: 1,
                            filled: true,
                            text: None,
                        },
                        110,
                    )?;
                }
                "second reparent" => {
                    assert!(page.reparent_block("p4", "note", "p3", 0, 110)?.is_some());
                }
                _ => unreachable!(),
            }
            let keeps_patch = interrupt.starts_with("title");
            if keeps_patch {
                assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            } else {
                let cache = page.snapshot_cache_mut();
                assert!(!cache.has_pending_topology_patch(), "{interrupt}");
                assert!(cache.assembled_full_rebuild, "{interrupt}");
                if interrupt == "search" {
                    assert_eq!(cache.leaves["p1"].children, ["p2"]);
                    assert!(!cache.leaves["note"].children.iter().any(|id| id == "p2"));
                } else {
                    assert!(cache.dirty_blocks.contains("note"), "{interrupt}");
                    assert!(cache.dirty_blocks.contains("p1"), "{interrupt}");
                }
            }
            drop(cold_parity(&page, interrupt)?);
            assert_hits(&page, usize::from(keeps_patch));
        }
        Ok(())
    }

    #[test]
    fn nested_reparent_preserves_paths_and_history_rebuilds() -> DocResult {
        let mut page = seed_multi_note_page(8)?;
        page.split_text_block("p0", "split", 2, para(""), 100)?;
        page.add_block("prev", para("prev"), Some("p2"), None, 200)?;
        page.add_block("moved", para("moved"), Some("p2"), None, 300)?;
        page.add_block("after", para("after"), Some("p2"), None, 400)?;
        page.add_block("desc", para("desc"), Some("after"), None, 500)?;
        drop(page.read_page_snapshot_arc()?);
        page.split_text_block("p4", "split2", 2, para(""), 600)?;
        drop(page.read_page_snapshot_arc()?);
        let before = page.export_doc_json()?;
        assert!(
            page.reparent_block("moved", "p2", "prev", 0, 700)?
                .is_some()
        );
        drop(cold_parity(&page, "nested indent")?);
        let indented = page.export_doc_json()?;
        assert!(page.dedent_block("moved", 800)?.is_some());
        drop(cold_parity(&page, "nested outdent")?);
        assert_eq!(page.export_doc_json()?, before);
        assert_hits(&page, 2);

        for expected in [&indented, &before] {
            assert!(page.undo()?.is_some());
            assert!(!page.snapshot_cache_mut().has_pending_topology_patch());
            assert!(page.take_last_history_topology_patch().is_none());
            drop(cold_parity(&page, "undo")?);
            assert_eq!(&page.export_doc_json()?, expected);
        }
        assert!(page.undo()?.is_some());
        assert!(page.take_last_history_topology_patch().is_none());
        drop(cold_parity(&page, "undo preceding split")?);
        for expected in [&before, &indented, &before] {
            assert!(page.redo()?.is_some());
            assert!(!page.snapshot_cache_mut().has_pending_topology_patch());
            assert!(page.take_last_history_topology_patch().is_none());
            drop(cold_parity(&page, "redo")?);
            assert_eq!(&page.export_doc_json()?, expected);
        }
        assert_hits(&page, 2);
        Ok(())
    }
}

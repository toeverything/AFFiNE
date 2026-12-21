//! Apply a contiguous deletion to a warm snapshot after validating the commit and old tree.

use std::{collections::BTreeSet, ops::Range, sync::Arc};

use y_octo::{PathSegment, SessionCommit, SessionOriginKind, SessionReadValue};

use crate::{
    DocResult,
    read::{
        BlockContent, BlockNode, PageSnapshot,
        cache::{SnapshotReadCache, decode_leaf_block},
        cache_assemble::{
            NodePath, apply_patch_node_from_leaf, can_patch_node_from_leaf, resolve_node_mut,
            resolve_node_ref,
        },
    },
    session::{PageDocSession, SelectionSnapshot},
};

use super::{DirectTopologyHint, is_numbered_list, shift_trailing_sibling_paths};

fn matches_delete_commit(
    commits: &[SessionCommit<SelectionSnapshot>],
    parent_id: &str,
    edited_id: Option<&str>,
    removed_ids: &[String],
) -> bool {
    let [commit] = commits else {
        return false;
    };
    if !matches!(commit.origin_kind, SessionOriginKind::LocalTransact)
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
    {
        return false;
    }
    let mut removed = BTreeSet::new();
    let mut changed_children = false;
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|path| path.root == "blocks") else {
            return false;
        };
        use PathSegment::Key;
        match path.segments.as_slice() {
            [] if !change.keys.is_empty() => removed.extend(change.keys.iter().map(String::as_str)),
            [Key(id), Key(field)] if id == parent_id && field == "sys:children" => {
                changed_children = true;
            }
            [Key(id), Key(field)] if Some(id.as_str()) == edited_id && field == "prop:text" => {}
            _ => return false,
        }
    }
    changed_children
        && !removed_ids.is_empty()
        && removed.len() == removed_ids.len()
        && removed_ids.iter().all(|id| removed.remove(id.as_str()))
}

fn is_body_leaf(node: &BlockNode) -> bool {
    node.children.is_empty()
        && node
            .props
            .get("prop:collapsed")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        && match &node.content {
            BlockContent::Paragraph {
                kind, collapsed, ..
            } => !collapsed && kind.heading_level().is_none(),
            BlockContent::List { collapsed, .. } => !collapsed && !is_numbered_list(&node.content),
            BlockContent::Code { .. } => true,
            _ => false,
        }
}

pub(super) fn under_collapsed_heading(preceding: &[BlockNode]) -> bool {
    let mut next_level = u8::MAX;
    for node in preceding.iter().rev() {
        if let Some(level) = node.heading_level()
            && level < next_level
        {
            if matches!(
                node.content,
                BlockContent::Paragraph {
                    collapsed: true,
                    ..
                }
            ) {
                return true;
            }
            if level == 1 {
                break;
            }
            next_level = level;
        }
    }
    false
}

impl SnapshotReadCache {
    pub(super) fn queue_delete_range(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        hint: DirectTopologyHint,
    ) -> bool {
        let DirectTopologyHint::DeleteRange {
            parent_id,
            edited_id,
            removed_ids,
        } = &hint
        else {
            return false;
        };
        // A title read can use the old cache while a body deletion is pending.
        if removed_ids
            .iter()
            .any(|id| self.page_block_ids.contains(id))
            || !matches_delete_commit(commits, parent_id, edited_id.as_deref(), removed_ids)
        {
            return false;
        }
        self.pending_topology_patch = Some(hint);
        true
    }

    pub(super) fn invalidate_delete_range(
        &mut self,
        parent_id: &str,
        edited_id: Option<&str>,
        removed_ids: &[String],
    ) {
        self.assembled_full_rebuild = true;
        self.mark_dirty(parent_id);
        if let Some(id) = edited_id {
            self.mark_dirty(id);
        }
        for id in removed_ids {
            self.mark_dirty(id);
        }
    }

    pub(in crate::read) fn discard_pending_delete_range(&mut self) {
        if matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::DeleteRange { .. })
        ) {
            self.discard_pending_topology_patch();
        }
    }

    pub(in crate::read) fn finish_pending_delete_range(
        &mut self,
        page: &PageDocSession,
    ) -> DocResult {
        if !matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::DeleteRange { .. })
        ) {
            return Ok(());
        }
        let Some(DirectTopologyHint::DeleteRange {
            parent_id,
            edited_id,
            removed_ids,
        }) = self.pending_topology_patch.take()
        else {
            return Ok(());
        };
        if !self.splice_delete_range(page, &parent_id, edited_id.as_deref(), &removed_ids)? {
            self.invalidate_delete_range(&parent_id, edited_id.as_deref(), &removed_ids);
            page.refresh_block_leaves(self)?;
        }
        Ok(())
    }

    fn validate_delete_range(
        &self,
        snap: &PageSnapshot,
        parent_path: &NodePath,
        parent_id: &str,
        edited_id: Option<&str>,
        removed_ids: &[String],
    ) -> Option<Range<usize>> {
        let NodePath::Root(steps) = parent_path else {
            return None;
        };
        if steps.as_slice().len() != 1
            || !snap
                .root
                .as_ref()
                .is_some_and(|root| root.flavour == "affine:page")
        {
            return None;
        }
        let parent = resolve_node_ref(snap, parent_path)?;
        let parent_leaf = self.leaves.get(parent_id)?;
        if parent.id != parent_id
            || parent_leaf.flavour != "affine:note"
            || !parent.is_page_visible_note()
            || parent.children.len() != parent_leaf.children.len()
        {
            return None;
        }
        let first_id = removed_ids.first()?;
        let first = self
            .assembled_paths
            .get(first_id)?
            .child_slot_of(parent_path)?;
        let end = first.checked_add(removed_ids.len())?;
        let start = first.checked_sub(1)?;
        let preceding = parent.children.get(..start)?;
        let start_node = parent.children.get(start)?;
        if edited_id.is_some_and(|id| start_node.id != id)
            || parent_leaf.children.get(first..end)? != removed_ids
            || preceding
                .last()
                .is_some_and(|node| is_numbered_list(&node.content))
            || parent
                .children
                .get(end)
                .is_some_and(|node| is_numbered_list(&node.content))
            || under_collapsed_heading(preceding)
        {
            return None;
        }
        // The direct write proves unique membership in the CRDT graph. Check that the
        // cached children and paths describe the same consecutive leaves.
        for (slot, id) in (start..end).zip(std::iter::once(&start_node.id).chain(removed_ids)) {
            let node = parent.children.get(slot)?;
            let leaf = self.leaves.get(id)?;
            if node.id != *id
                || parent_leaf.children.get(slot)? != id
                || !is_body_leaf(node)
                || !leaf.children.is_empty()
                || leaf.flavour != node.flavour
                || self.assembled_paths.get(id)?.child_slot_of(parent_path) != Some(slot)
            {
                return None;
            }
        }
        Some(first..end)
    }

    fn splice_delete_range(
        &mut self,
        page: &PageDocSession,
        parent_id: &str,
        edited_id: Option<&str>,
        removed_ids: &[String],
    ) -> DocResult<bool> {
        if !self.is_clean_warm_for_topology_splice() {
            return Ok(false);
        }
        let Some(snap) = self.assembled.as_mut().and_then(Arc::get_mut) else {
            return Ok(false);
        };
        if !Arc::ptr_eq(
            &snap.surface_ref_registration,
            &page.surface_ref_registration(),
        ) {
            return Ok(false);
        }
        let Some((snap, parent_path)) = self
            .assembled
            .as_deref()
            .zip(self.assembled_paths.get(parent_id))
        else {
            return Ok(false);
        };
        let Some(range) =
            self.validate_delete_range(snap, parent_path, parent_id, edited_id, removed_ids)
        else {
            return Ok(false);
        };
        let mut edited = if let Some(id) = edited_id {
            let Some(SessionReadValue::Map(identity)) =
                page.inner().get_map_value(page.blocks_target(), id)?
            else {
                return Ok(false);
            };
            Some((id, decode_leaf_block(page, id, identity)?))
        } else {
            None
        };
        let (Some(snap), Some(parent_leaf)) = (
            self.assembled.as_mut().and_then(Arc::get_mut),
            self.leaves.get_mut(parent_id),
        ) else {
            return Ok(false);
        };
        let Some(parent) = resolve_node_mut(snap, parent_path) else {
            return Ok(false);
        };
        if let Some((id, leaf)) = &mut edited {
            let Some(node) = parent.children.get_mut(range.start - 1) else {
                return Ok(false);
            };
            if !can_patch_node_from_leaf(node, id, leaf) {
                return Ok(false);
            }
            apply_patch_node_from_leaf(node, leaf);
        }

        let first = range.start;
        parent.children.drain(range.clone());
        parent_leaf.children.drain(range);
        let parent_depth = parent_path.depth();
        shift_trailing_sibling_paths(
            &parent.children[first..],
            first,
            parent_depth,
            &mut self.assembled_paths,
        );
        for id in removed_ids {
            self.leaves.remove(id);
            self.assembled_paths.remove(id);
            snap.lookup.remove_trimmed_flag(id);
        }
        snap.lookup.reset_index();
        if let Some((id, leaf)) = edited {
            snap.lookup
                .update_trimmed_flag(id, &leaf.flavour, leaf.trimmed_flags);
            self.leaves.insert(id.to_owned(), leaf);
        }
        #[cfg(test)]
        {
            self.delete_range_splice_hits += 1;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use y_octo::{Any, SessionValue};

    use crate::{
        DocResult,
        read::cache_splice::tests::{para, seed_multi_note_page, verify_snapshot_and_paths},
        schema::{BlockSpec, ListType, ParagraphType, SurfaceElementSpec},
        session::PageDocSession,
    };

    fn delete(page: &mut PageDocSession, first: usize, k: usize, at: u64) -> DocResult {
        let start = format!("p{first}");
        let end = format!("p{}", first + k);
        let between: Vec<_> = (first + 1..first + k).map(|i| format!("p{i}")).collect();
        assert!(
            page.delete_cross_block_range((&start, 1), (&end, 2), &between, &[], at)?
                .is_some()
        );
        Ok(())
    }

    fn assert_hits(page: &PageDocSession, count: usize) {
        assert_eq!(page.snapshot_cache_mut().delete_range_splice_hits, count);
    }

    #[test]
    fn delete_range_on_large_page_matches_cold_read_with_exclusive_and_shared_snapshots()
    -> DocResult {
        const COUNT: usize = 10_000;
        let mut seed = seed_multi_note_page(0)?;
        seed.delete_block_subtree("note", "sub-parent", 2)?;
        seed.delete_block_subtree("note", "p-last", 3)?;
        for i in 0..COUNT {
            seed.add_block(format!("p{i}"), para("some text"), Some("note"), None, 4)?;
        }
        let update = seed.encode_update_v1()?;
        for k in [1, 49, 500] {
            for first in [0, COUNT / 2, COUNT - k - 1] {
                for shared in [false, true] {
                    let mut page = PageDocSession::new(seed.guid(), 22)?;
                    page.apply_remote_update_v1(&update)?;
                    if first + k < COUNT - 1 {
                        page.add_block("descendant", para("nested"), Some("p9999"), None, 5)?;
                    }
                    let before = page.read_page_snapshot_arc()?;
                    // Populate the lazy lookup before changing child paths.
                    assert!(before.block(&format!("p{}", first + k)).is_some());
                    let ptr = Arc::as_ptr(&before);
                    let held = shared.then(|| Arc::clone(&before));
                    let old = shared.then(|| (*before).clone());
                    drop(before);

                    delete(&mut page, first, k, 100)?;
                    let label = format!("first={first}, k={k}, shared={shared}");
                    let after = verify_snapshot_and_paths(&page, &label)?;
                    assert_eq!(ptr == Arc::as_ptr(&after), !shared, "{label}");
                    assert_hits(&page, usize::from(!shared));
                    assert_eq!(
                        after.root.as_ref().unwrap().children[0].children.len(),
                        COUNT - k
                    );
                    for i in first + 1..=first + k {
                        assert!(after.block(&format!("p{i}")).is_none(), "{label}");
                    }
                    let edited = after.block(&format!("p{first}")).unwrap();
                    let crate::read::BlockContent::Paragraph { text, .. } = &edited.content else {
                        panic!("expected a paragraph at {label}");
                    };
                    assert_eq!(text.plain, "sme text", "{label}");
                    if let (Some(held), Some(old)) = (held, old) {
                        assert_eq!(*held, old, "{label}");
                        assert_eq!(
                            held.block(&format!("p{}", first + k)),
                            old.block(&format!("p{}", first + k))
                        );
                    }
                    let mut cold = PageDocSession::new(seed.guid(), 33)?;
                    cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
                    assert_eq!(*after, cold.read_page_snapshot()?, "{label}");
                    assert_eq!(page.export_doc_json()?, cold.export_doc_json()?, "{label}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn undo_redo_and_unread_deletions_rebuild_without_retaining_old_history_hints() -> DocResult {
        let mut page = seed_multi_note_page(12)?;
        drop(page.read_page_snapshot_arc()?);
        let before_split = page.export_doc_json()?;
        page.split_text_block("p9", "split", 2, para(""), 10)?;
        drop(verify_snapshot_and_paths(&page, "split")?);
        let before_range = page.export_doc_json()?;
        delete(&mut page, 0, 3, 20)?;
        drop(verify_snapshot_and_paths(&page, "after range")?);
        assert_hits(&page, 1);
        let after_range = page.export_doc_json()?;

        for expected in [&before_range, &before_split] {
            assert!(page.undo()?.is_some());
            assert!(page.take_last_history_topology_patch().is_none());
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            {
                let cache = page.snapshot_cache_mut();
                assert!(!cache.has_pending_topology_patch());
                assert!(!cache.is_initialized() || cache.assembled_full_rebuild);
            }
            drop(verify_snapshot_and_paths(&page, "undo")?);
            assert_eq!(&page.export_doc_json()?, expected);
        }
        for expected in [&before_range, &after_range] {
            assert!(page.redo()?.is_some());
            assert!(page.take_last_history_topology_patch().is_none());
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            {
                let cache = page.snapshot_cache_mut();
                assert!(!cache.has_pending_topology_patch());
                assert!(!cache.is_initialized() || cache.assembled_full_rebuild);
            }
            drop(verify_snapshot_and_paths(&page, "redo")?);
            assert_eq!(&page.export_doc_json()?, expected);
        }
        assert_hits(&page, 1);

        delete(&mut page, 4, 1, 30)?;
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
        delete(&mut page, 6, 2, 40)?;
        assert!(page.snapshot_cache_mut().assembled_full_rebuild);
        drop(verify_snapshot_and_paths(&page, "unread deletions")?);
        assert_hits(&page, 1);
        Ok(())
    }

    #[test]
    fn delete_range_without_text_change_splices_and_weak_snapshot_rebuilds() -> DocResult {
        let mut page = seed_multi_note_page(8)?;
        let initial = page.read_page_snapshot_arc()?;
        let ptr = Arc::as_ptr(&initial);
        drop(initial);
        let from = page
            .read_editable_text("p0")?
            .0
            .plain
            .encode_utf16()
            .count() as u64;
        let to = page
            .read_editable_text("p1")?
            .0
            .plain
            .encode_utf16()
            .count() as u64;
        assert!(
            page.delete_cross_block_range(("p0", from), ("p1", to), &[], &[], 10)?
                .is_some()
        );
        let next = verify_snapshot_and_paths(&page, "unchanged text")?;
        assert_eq!(ptr, Arc::as_ptr(&next));
        assert_hits(&page, 1);

        let weak = Arc::downgrade(&next);
        drop(next);
        delete(&mut page, 2, 1, 20)?;
        let rebuilt = verify_snapshot_and_paths(&page, "weak holder")?;
        assert_ne!(weak.as_ptr(), Arc::as_ptr(&rebuilt));
        assert!(weak.upgrade().is_none());
        assert_hits(&page, 1);
        Ok(())
    }

    #[test]
    fn delete_range_rebuilds_for_numbering_hidden_content_and_removed_subtrees() -> DocResult {
        for case in [
            "numbered neighbor",
            "numbered member",
            "collapsed heading",
            "hidden note",
            "removed parent",
        ] {
            let mut page = seed_multi_note_page(8)?;
            match case {
                "numbered neighbor" | "numbered member" => {
                    let slot = if case == "numbered neighbor" { 5 } else { 3 };
                    page.add_block(
                        "numbered",
                        BlockSpec::List {
                            list_type: ListType::Numbered,
                            checked: false,
                            text: "numbered".into(),
                            order: Some(3),
                        },
                        Some("note"),
                        Some(slot),
                        2,
                    )?;
                }
                "collapsed heading" => {
                    page.add_block(
                        "heading",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H1,
                            text: "Heading".into(),
                        },
                        Some("note"),
                        Some(0),
                        2,
                    )?;
                    page.set_block_prop(
                        "heading",
                        "prop:collapsed",
                        SessionValue::Any(Any::True),
                        2,
                    )?;
                }
                "hidden note" => {
                    page.set_block_prop("note", "prop:hidden", SessionValue::Any(Any::True), 2)?;
                }
                "removed parent" => {
                    page.add_block("remove-child", para("child"), Some("p3"), None, 2)?;
                }
                _ => unreachable!(),
            }
            drop(page.read_page_snapshot_arc()?);
            if case == "numbered member" {
                assert!(
                    page.delete_cross_block_range(
                        ("p2", 1),
                        ("p4", 2),
                        &["numbered".into(), "p3".into()],
                        &[],
                        10
                    )?
                    .is_some()
                );
            } else {
                delete(&mut page, 2, 2, 10)?;
            }
            drop(verify_snapshot_and_paths(&page, case)?);
            assert_hits(&page, 0);
        }
        Ok(())
    }

    #[test]
    fn surface_and_remote_commits_discard_pending_delete_range() -> DocResult {
        let mut page = seed_multi_note_page(8)?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)?;
        drop(page.read_page_snapshot_arc()?);
        let mut remote = PageDocSession::new(page.guid(), 44)?;
        remote.apply_remote_update_v1(&page.encode_update_v1()?)?;

        delete(&mut page, 0, 1, 10)?;
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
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
            20,
        )?;
        assert!(page.snapshot_cache_mut().assembled_full_rebuild);
        drop(verify_snapshot_and_paths(&page, "surface change")?);

        delete(&mut remote, 2, 1, 10)?;
        delete(&mut page, 4, 1, 30)?;
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
        page.apply_remote_update_v1(&remote.encode_diff_v1(&page.encode_state_vector_v1()?)?)?;
        assert!(page.snapshot_cache_mut().assembled_full_rebuild);
        drop(verify_snapshot_and_paths(&page, "remote deletion")?);
        assert_hits(&page, 0);
        Ok(())
    }
}

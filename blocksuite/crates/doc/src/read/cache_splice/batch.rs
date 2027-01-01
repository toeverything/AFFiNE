//! Apply a contiguous deletion to a warm snapshot after validating the commit and old tree.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use serde_json::Value as JsonValue;

use y_octo::{PathSegment, SessionCommit, SessionOriginKind, SessionReadValue};

use crate::{
    DocResult,
    read::{
        BlockContent, BlockNode, PageSnapshot,
        assembled_paths::NodePath,
        cache::{SnapshotReadCache, decode_leaf_block},
        cache_assemble::{
            apply_patch_node_from_leaf, can_patch_node_from_leaf, resolve_node_mut,
            resolve_node_ref,
        },
        content_summary::{NodeContentFlags, SubtreeSummary},
    },
    session::{PageDocSession, SelectionSnapshot},
};

use super::{DirectTopologyHint, is_numbered_list};

fn matches_delete_commit(
    commits: &[SessionCommit<SelectionSnapshot>],
    parent_id: &str,
    edited_id: Option<&str>,
    removed_ids: &[String],
) -> bool {
    let [commit] = commits else {
        return false;
    };
    // History sends a hint only after `matches_history_delete_range` checked the live children.
    let is_history = matches!(
        commit.origin_kind,
        SessionOriginKind::Undo { .. } | SessionOriginKind::Redo { .. }
    );
    if !(commit.origin_kind == SessionOriginKind::LocalTransact || is_history)
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
    {
        return false;
    }
    let expected: BTreeSet<&str> = removed_ids.iter().map(String::as_str).collect();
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
            [Key(id), ..] if is_history && expected.contains(id.as_str()) => {}
            _ => return false,
        }
    }
    changed_children && !removed_ids.is_empty() && removed == expected
}

fn is_body_leaf(node: &BlockNode) -> bool {
    node.children.is_empty() && is_body_content(&node.content, &node.props)
}

pub(super) fn is_body_content(content: &BlockContent, props: &BTreeMap<String, JsonValue>) -> bool {
    props.get("prop:collapsed").and_then(JsonValue::as_bool) != Some(true)
        && match content {
            BlockContent::Paragraph {
                kind, collapsed, ..
            } => !collapsed && kind.heading_level().is_none(),
            BlockContent::List { collapsed, .. } => !collapsed && !is_numbered_list(content),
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
            edited_after,
        } = &hint
        else {
            return false;
        };
        if *edited_after && edited_id.is_none() {
            return false;
        }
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
            edited_after,
        }) = self.pending_topology_patch.take()
        else {
            return Ok(());
        };
        if !self.splice_delete_range(
            page,
            &parent_id,
            edited_id.as_deref(),
            &removed_ids,
            edited_after,
        )? {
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
        edited_after: bool,
    ) -> Option<Range<usize>> {
        if edited_after && edited_id.is_none() {
            return None;
        }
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
            || parent_leaf.flavour() != "affine:note"
            || !parent.is_page_visible_note()
            || parent.children.len() != parent_leaf.children().len()
        {
            return None;
        }
        let first_id = removed_ids.first()?;
        let first = self.assembled_paths.child_slot_of(first_id, parent_id)?;
        let end = first.checked_add(removed_ids.len())?;
        // Without an edited block, the block beside the range takes no part in the deletion.
        let (span_start, span_end, edited_slot) = match (edited_id, edited_after) {
            (Some(_), false) => {
                let start = first.checked_sub(1)?;
                (start, end, Some(start))
            }
            (Some(_), true) => (first, end.checked_add(1)?, Some(end)),
            (None, false) => (first, end, None),
            (None, true) => return None,
        };
        if span_end > parent.children.len() {
            return None;
        }
        let preceding = parent.children.get(..span_start)?;
        if let (Some(eid), Some(eslot)) = (edited_id, edited_slot)
            && (parent.children.get(eslot).map(|n| n.id.as_str()) != Some(eid)
                || parent_leaf.children().get(eslot).map(String::as_str) != Some(eid))
        {
            return None;
        }
        if parent_leaf.children().get(first..end)? != removed_ids
            || preceding
                .last()
                .is_some_and(|node| is_numbered_list(&node.content))
            || parent
                .children
                .get(span_end)
                .is_some_and(|node| is_numbered_list(&node.content))
            || under_collapsed_heading(preceding)
        {
            return None;
        }
        // The direct write proves unique membership in the CRDT graph. Check that the
        // cached children and paths describe the same consecutive leaves.
        for slot in span_start..span_end {
            let id = if Some(slot) == edited_slot {
                edited_id?
            } else {
                removed_ids.get(slot - first)?.as_str()
            };
            let node = parent.children.get(slot)?;
            let leaf = self.leaves.get(id)?;
            let removable_divider =
                Some(slot) != edited_slot && matches!(node.content, BlockContent::Divider);
            if node.id != id
                || parent_leaf.children().get(slot).map(String::as_str) != Some(id)
                || !(is_body_leaf(node) || (removable_divider && node.children.is_empty()))
                || !leaf.children().is_empty()
                || leaf.flavour() != node.flavour
                || self.assembled_paths.child_slot_of(id, parent_id) != Some(slot)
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
        edited_after: bool,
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
        let Some(range) = self.validate_delete_range(
            snap,
            &parent_path,
            parent_id,
            edited_id,
            removed_ids,
            edited_after,
        ) else {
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
        let removal = snap.prepare_remove_children(parent_id, range.start, removed_ids);
        let Some(parent) = resolve_node_mut(snap, &parent_path) else {
            return Ok(false);
        };
        let edited_delta = if let Some((id, leaf)) = &mut edited {
            let Some(edited_slot) = (if edited_after {
                Some(range.end)
            } else {
                range.start.checked_sub(1)
            }) else {
                return Ok(false);
            };
            let Some(node) = parent.children.get_mut(edited_slot) else {
                return Ok(false);
            };
            if !can_patch_node_from_leaf(node, id, leaf) {
                return Ok(false);
            }
            let old_flags = NodeContentFlags::of(node);
            apply_patch_node_from_leaf(node, leaf);
            Some((old_flags, NodeContentFlags::of(node)))
        } else {
            None
        };

        let first = range.start;
        let removed_summary = SubtreeSummary::of_slice(&parent.children[range.clone()]);
        parent.children.drain(range.clone());
        parent_leaf.children_mut().drain(range);
        parent_leaf.compact_children();
        self.assembled_paths.remove_children(
            parent_id,
            first,
            parent_leaf.children(),
            removed_ids.iter().map(String::as_str),
            snap,
        );
        for id in removed_ids {
            self.leaves.remove(id);
            snap.lookup.remove_trimmed_flag(id);
        }
        snap.commit_remove_children(removal);
        if let Some((old, new)) = edited_delta {
            snap.lookup.replace_root_node(Some(old), Some(new));
        }
        snap.lookup.remove_root_summary(removed_summary);
        if let Some((id, leaf)) = edited {
            snap.lookup
                .update_trimmed_flag(id, leaf.flavour(), leaf.trimmed_flags);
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
                    assert!(before.ensure_indexed());
                    let ptr = Arc::as_ptr(&before);
                    let held = shared.then(|| Arc::clone(&before));
                    let old = shared.then(|| (*before).clone());
                    drop(before);

                    delete(&mut page, first, k, 100)?;
                    let label = format!("first={first}, k={k}, shared={shared}");
                    if !shared {
                        assert!(page.read_page_snapshot_arc()?.has_live_index(), "{label}");
                    }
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
    fn undo_redo_splices_after_delete_range_and_unread_deletions_rebuild() -> DocResult {
        let mut page = seed_multi_note_page(12)?;
        let initial = page.read_page_snapshot_arc()?;
        let ptr = Arc::as_ptr(&initial);
        drop(initial);
        let before_split = page.export_doc_json()?;
        page.split_text_block("p9", "split", 2, para(""), 10)?;
        drop(verify_snapshot_and_paths(&page, "split")?);
        let before_range = page.export_doc_json()?;
        delete(&mut page, 0, 3, 20)?;
        drop(verify_snapshot_and_paths(&page, "after range")?);
        assert_hits(&page, 1);
        let after_range = page.export_doc_json()?;

        for (step, expected) in [&before_range, &before_split].into_iter().enumerate() {
            assert!(page.undo()?.is_some());
            assert!(
                page.take_last_history_topology_patch().is_some(),
                "undo {step}"
            );
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            let snap = verify_snapshot_and_paths(&page, "undo")?;
            assert_eq!(Arc::as_ptr(&snap), ptr, "undo {step}");
            assert_eq!(&page.export_doc_json()?, expected);
        }
        for (step, expected) in [&before_range, &after_range].into_iter().enumerate() {
            assert!(page.redo()?.is_some());
            assert!(
                page.take_last_history_topology_patch().is_some(),
                "redo {step}"
            );
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            let snap = verify_snapshot_and_paths(&page, "redo")?;
            assert_eq!(Arc::as_ptr(&snap), ptr, "redo {step}");
            assert_eq!(&page.export_doc_json()?, expected);
        }
        assert_hits(&page, 2);

        delete(&mut page, 4, 1, 30)?;
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
        delete(&mut page, 6, 2, 40)?;
        assert!(page.snapshot_cache_mut().assembled_full_rebuild);
        drop(verify_snapshot_and_paths(&page, "unread deletions")?);
        assert_hits(&page, 2);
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

    #[test]
    fn block_deletion_without_an_edited_block_splices_at_each_slot_and_rebuilds_for_unsafe_neighbors()
    -> DocResult {
        // The neighbor is the block before the deleted range.
        for (neighbor, first, spliced) in [
            ("none", 0, true),
            ("paragraph", 4, true),
            ("divider", 5, true),
            ("numbered", 5, false),
            ("collapsed heading", 5, false),
        ] {
            for k in [1, 3] {
                let mut page = seed_multi_note_page(12)?;
                let spec = match neighbor {
                    "divider" => Some(BlockSpec::Divider),
                    "numbered" => Some(BlockSpec::List {
                        list_type: ListType::Numbered,
                        checked: false,
                        text: "numbered".into(),
                        order: Some(3),
                    }),
                    "collapsed heading" => Some(BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Heading".into(),
                    }),
                    _ => None,
                };
                if let Some(spec) = spec {
                    page.add_block("neighbor", spec, Some("note"), Some(first - 1), 2)?;
                    if neighbor == "collapsed heading" {
                        let on = SessionValue::Any(Any::True);
                        page.set_block_prop("neighbor", "prop:collapsed", on, 2)?;
                    }
                }
                let before = page.read_page_snapshot_arc()?;
                assert!(before.block("p1").is_some() && before.block("p2").is_some());
                let ids: Vec<String> = before.block("note").unwrap().children
                    [first as usize..first as usize + k]
                    .iter()
                    .map(|node| node.id.clone())
                    .collect();
                drop(before);
                let selected: Vec<_> = ids.iter().map(|id| ("note".into(), id.clone())).collect();
                assert!(page.delete_selected_blocks(&selected, None, 10)?.is_some());
                let label = format!("{neighbor} first={first} k={k}");
                assert!(
                    page.snapshot_cache_mut().has_pending_topology_patch(),
                    "{label}"
                );
                let after = verify_snapshot_and_paths(&page, &label)?;
                assert_hits(&page, usize::from(spliced));
                assert!(ids.iter().all(|id| after.block(id).is_none()), "{label}");
                let mut cold = PageDocSession::new(page.guid(), 33)?;
                cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
                assert_eq!(*after, cold.read_page_snapshot()?, "{label}");
                assert_eq!(page.export_doc_json()?, cold.export_doc_json()?, "{label}");
            }
        }
        Ok(())
    }
}

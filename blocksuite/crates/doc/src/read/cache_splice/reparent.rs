//! Move one leaf in a warm snapshot after a direct indent or outdent.

use std::sync::Arc;

use y_octo::{PathSegment::Key, SessionCommit, SessionOriginKind};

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
    if commit.origin_kind != SessionOriginKind::LocalTransact
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
    {
        return false;
    }
    let mut old_changed = false;
    let mut new_changed = false;
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|path| path.root == "blocks") else {
            return false;
        };
        match path.segments.as_slice() {
            [Key(id), Key(field)] if id == old_parent_id && field == "sys:children" => {
                old_changed = true;
            }
            [Key(id), Key(field)] if id == new_parent_id && field == "sys:children" => {
                new_changed = true;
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
        let new_path = self.assembled_paths.get(new_parent_id)?;
        if new_path.depth() >= MAX_BLOCK_DEPTH {
            return None;
        }
        let old_parent = resolve_node_ref(snap, old_path)?;
        let new_parent = resolve_node_ref(snap, new_path)?;
        let moved = old_parent.children.get(old_slot)?;
        let moved_leaf = self.leaves.get(moved_id)?;
        if old_parent.id != *old_parent_id
            || new_parent.id != *new_parent_id
            || moved.id != *moved_id
            || !same_children(old_parent, self.leaves.get(old_parent_id)?)
            || !same_children(new_parent, self.leaves.get(new_parent_id)?)
            || !moved.children.is_empty()
            || !same_children(moved, moved_leaf)
            || !(is_body_parent(moved)
                || matches!(moved.content, BlockContent::Code { .. }) && is_expanded(moved))
            || self.assembled_paths.get(moved_id)?.child_slot_of(old_path) != Some(old_slot)
        {
            return None;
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
            MAX_BLOCK_DEPTH, PageSnapshot,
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
    fn pending_reparent_refreshes_both_parents_after_other_reads_and_commits() -> DocResult {
        for interrupt in [
            "title",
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
            assert!(page.reparent_block("p2", "note", "p1", 0, 100)?.is_some());
            assert!(page.snapshot_cache_mut().has_pending_topology_patch());
            match interrupt {
                "title" => assert_eq!(page.read_page_title()?.as_deref(), Some("Title")),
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
            {
                let cache = page.snapshot_cache_mut();
                assert!(!cache.has_pending_topology_patch(), "{interrupt}");
                assert!(cache.assembled_full_rebuild, "{interrupt}");
                if matches!(interrupt, "title" | "search") {
                    assert_eq!(cache.leaves["p1"].children, ["p2"]);
                    assert!(!cache.leaves["note"].children.iter().any(|id| id == "p2"));
                } else {
                    assert!(cache.dirty_blocks.contains("note"), "{interrupt}");
                    assert!(cache.dirty_blocks.contains("p1"), "{interrupt}");
                }
            }
            drop(cold_parity(&page, interrupt)?);
            assert_hits(&page, 0);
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

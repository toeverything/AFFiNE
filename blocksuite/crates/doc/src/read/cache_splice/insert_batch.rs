//! Insert new leaves beside one block in a warm snapshot after a direct paste or divider
//! insert.

use std::{collections::BTreeSet, sync::Arc};

use y_octo::{
    Any, PathSegment::Key, SessionCommit, SessionOriginKind, SessionReadValue, TypePath, TypeTarget,
};

use crate::{
    DocResult,
    read::{
        BlockContent, BlockNode, PageSnapshot,
        assembled_paths::NodePath,
        cache::{SnapshotReadCache, decode_leaf_block},
        cache_assemble::{
            CachedLeafBlock, LeafPayload, apply_patch_node_from_leaf, can_patch_node_from_leaf,
            resolve_node_mut, resolve_node_ref,
        },
        content_summary::{NodeContentFlags, SubtreeSummary},
    },
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    DirectTopologyHint,
    batch::{is_body_content, under_collapsed_heading},
    is_numbered_list, reserve_block_children,
};

/// Accept only the changes of one direct insert: the new entries of the blocks map, one change
/// of the parent's children, and one change of the anchor text when the edit changes it.
/// The new block maps and the text of the last new block are new types of the same
/// transaction, so the commit reports no path for them.
fn matches_insert_batch_commit(
    commits: &[SessionCommit<SelectionSnapshot>],
    parent_id: &str,
    anchor_id: &str,
    inserted: &BTreeSet<&str>,
    anchor_changed: bool,
) -> bool {
    let [commit] = commits else {
        return false;
    };
    // History sends a hint only after `matches_history_insert_batch` checked the live children.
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
    let (mut entries, mut children, mut text) = (0usize, 0usize, 0usize);
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|path| path.root == "blocks") else {
            return false;
        };
        match path.segments.as_slice() {
            [] if change.keys.len() == inserted.len()
                && change
                    .keys
                    .iter()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>()
                    == *inserted =>
            {
                entries += 1;
            }
            [Key(id), Key(field)]
                if id == parent_id && field == "sys:children" && change.keys.is_empty() =>
            {
                children += 1;
            }
            [Key(id), Key(field)]
                if id == anchor_id && field == "prop:text" && change.keys.is_empty() =>
            {
                text += 1;
            }
            [Key(id), ..] if is_history && inserted.contains(id.as_str()) => {}
            _ => return false,
        }
    }
    let text_ok = if is_history {
        text <= usize::from(anchor_changed)
    } else {
        text == usize::from(anchor_changed)
    };
    entries == 1 && children == 1 && text_ok
}

/// The IDs as a set, when they are all distinct, not empty, and apart from the parent and the
/// anchor.
fn inserted_set<'a>(
    parent_id: &str,
    anchor_id: &str,
    inserted_ids: &'a [String],
) -> Option<BTreeSet<&'a str>> {
    let set: BTreeSet<&str> = inserted_ids.iter().map(String::as_str).collect();
    (!set.is_empty()
        && set.len() == inserted_ids.len()
        && parent_id != anchor_id
        && !set.contains("")
        && !set.contains(parent_id)
        && !set.contains(anchor_id))
    .then_some(set)
}

fn is_body_leaf_block(leaf: &CachedLeafBlock) -> bool {
    leaf.children().is_empty()
        && matches!(&leaf.payload, LeafPayload::Owned(owned)
            if is_body_content(&owned.content, &owned.props))
}

fn is_divider(leaf: &CachedLeafBlock) -> bool {
    leaf.children().is_empty()
        && matches!(&leaf.payload, LeafPayload::Owned(owned)
            if matches!(owned.content, BlockContent::Divider))
}

fn decode_block(page: &PageDocSession, id: &str) -> DocResult<Option<CachedLeafBlock>> {
    let Some(SessionReadValue::Map(identity)) =
        page.inner().get_map_value(page.blocks_target(), id)?
    else {
        return Ok(None);
    };
    decode_leaf_block(page, id, identity).map(Some)
}

fn child_is(page: &PageDocSession, children: &TypeTarget, slot: u64, id: &str) -> DocResult<bool> {
    Ok(matches!(
        page.inner().read_array_at(children, slot)?,
        Some(SessionReadValue::Any(Any::String(s))) if s == id
    ))
}

impl SnapshotReadCache {
    pub(super) fn is_warm_for_hint(&self, hint: &DirectTopologyHint) -> bool {
        match hint {
            DirectTopologyHint::InsertBatch { anchor_id, .. } => {
                self.is_warm_for_insert_batch(anchor_id)
            }
            _ => self.is_clean_warm_for_topology_splice(),
        }
    }

    /// `true` when the cache is warm and no block other than the childless anchor is dirty.
    /// The splice reads the anchor again, so an earlier unread edit of its text is safe.
    fn is_warm_for_insert_batch(&self, anchor_id: &str) -> bool {
        let anchor_children = self
            .leaves
            .get(anchor_id)
            .map(CachedLeafBlock::children)
            .or_else(|| {
                self.evicted_topology
                    .get(anchor_id)
                    .map(|(_, ids)| ids.as_slice())
            });
        self.initialized
            && self.pending_topology_patch.is_none()
            && self.dirty_surface_elements.is_empty()
            && !self.assembled_full_rebuild
            && self.assembled.is_some()
            && !self.non_map_blocks.contains(anchor_id)
            && anchor_children.is_some_and(<[String]>::is_empty)
            && (self.dirty_blocks.iter())
                .chain(&self.assembled_dirty_blocks)
                .all(|id| id == anchor_id)
    }

    /// `true` when the cached tree proves that each child ID in the document names one block
    /// and that no two child slots hold the same ID.
    ///
    /// The assembly reaches each block below a top block through a different child slot. When
    /// the number of child slots is equal to the number of these blocks, no slot is left for a
    /// repeated ID or for an ID without a block.
    pub(crate) fn proves_single_parents(&self, anchor_id: &str) -> bool {
        let Some(snap) = self.assembled.as_deref() else {
            return false;
        };
        if !self.is_warm_for_insert_batch(anchor_id) {
            return false;
        }
        // A dirty anchor has no cached leaf. It is childless, so it adds no child slot.
        let blocks = self.leaves.len() + usize::from(!self.leaves.contains_key(anchor_id));
        let tops = usize::from(snap.root.is_some()) + snap.detached.len();
        let mut slots = 0;
        for leaf in self.leaves.values() {
            if leaf.irregular_children() {
                return false;
            }
            slots += leaf.children().len();
        }
        self.assembled_paths.len() == blocks && slots + tops == blocks
    }

    pub(super) fn queue_insert_batch(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        hint: DirectTopologyHint,
    ) -> bool {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            anchor_changed,
            ..
        } = &hint
        else {
            return false;
        };
        let matched = inserted_set(parent_id, anchor_id, inserted_ids).is_some_and(|set| {
            matches_insert_batch_commit(commits, parent_id, anchor_id, &set, *anchor_changed)
        });
        if matched {
            self.pending_topology_patch = Some(hint);
        }
        matched
    }

    pub(super) fn invalidate_insert_batch(&mut self, hint: &DirectTopologyHint) {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            ..
        } = hint
        else {
            return;
        };
        self.assembled_full_rebuild = true;
        self.mark_dirty(parent_id);
        self.mark_dirty(anchor_id);
        for id in inserted_ids {
            self.mark_dirty(id);
        }
    }

    pub(in crate::read) fn discard_pending_insert_batch(&mut self) {
        if matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        ) {
            self.discard_pending_topology_patch();
        }
    }

    pub(in crate::read) fn finish_pending_insert_batch(
        &mut self,
        page: &PageDocSession,
    ) -> DocResult {
        if !matches!(
            self.pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        ) {
            return Ok(());
        }
        let Some(hint) = self.pending_topology_patch.take() else {
            return Ok(());
        };
        if !self.splice_insert_batch(page, &hint)? {
            self.invalidate_insert_batch(&hint);
            page.refresh_block_leaves(self)?;
        }
        Ok(())
    }

    /// Check the old tree, the cache and the live children of the parent. Returns the slot of
    /// the anchor. Reads only.
    #[allow(clippy::too_many_arguments)]
    fn validate_insert_batch(
        &self,
        page: &PageDocSession,
        snap: &PageSnapshot,
        parent_path: &NodePath,
        parent_id: &str,
        anchor_id: &str,
        inserted_ids: &[String],
        before: bool,
    ) -> DocResult<Option<usize>> {
        let NodePath::Root(steps) = parent_path else {
            return Ok(None);
        };
        let (Some(parent), Some(parent_leaf), Some(anchor_leaf)) = (
            resolve_node_ref(snap, parent_path),
            self.leaves.get(parent_id),
            self.leaves.get(anchor_id),
        ) else {
            return Ok(None);
        };
        let Some(slot) = self.assembled_paths.child_slot_of(anchor_id, parent_id) else {
            return Ok(None);
        };
        let Some(next_slot) = slot.checked_add(1) else {
            return Ok(None);
        };
        let prev = slot.checked_sub(1).filter(|_| before);
        let next = parent.children.get(next_slot);
        if steps.as_slice().len() != 1
            || !snap
                .root
                .as_ref()
                .is_some_and(|root| root.flavour == "affine:page")
            || parent.id != parent_id
            || parent_leaf.flavour() != "affine:note"
            || !parent.is_page_visible_note()
            || parent.children.len() != parent_leaf.children().len()
            || parent.children.get(slot).is_none_or(|node| {
                node.id != anchor_id
                    || node.flavour != anchor_leaf.flavour()
                    || !node.children.is_empty()
                    || !is_body_content(&node.content, &node.props)
            })
            || parent_leaf.children().get(slot).map(String::as_str) != Some(anchor_id)
            || !anchor_leaf.children().is_empty()
            || parent_leaf.children().get(next_slot) != next.map(|node| &node.id)
            || next.is_some_and(|node| is_numbered_list(&node.content))
            || prev
                .and_then(|at| parent.children.get(at))
                .is_some_and(|node| is_numbered_list(&node.content))
            || under_collapsed_heading(&parent.children[..slot])
        {
            return Ok(None);
        }
        let trimmed = snap.lookup.trimmed.as_deref();
        if inserted_ids.iter().any(|id| {
            self.leaves.contains_key(id)
                || self.assembled_paths.contains_key(id)
                || self.evicted_topology.contains_key(id)
                || self.page_block_ids.contains(id)
                || self.surface_ids.contains(id)
                || trimmed.is_some_and(|meta| meta.non_standard_flags.contains_key(id))
        }) {
            return Ok(None);
        }
        let target = TypeTarget::Path(TypePath::root("blocks").key(parent_id));
        let Some(SessionReadValue::Array(children)) =
            page.inner().get_map_value(&target, "sys:children")?
        else {
            return Ok(None);
        };
        let children = TypeTarget::Identity(children);
        let Some(new_len) = parent.children.len().checked_add(inserted_ids.len()) else {
            return Ok(None);
        };
        let (Ok(new_len), Ok(start)) =
            (u64::try_from(new_len), u64::try_from(prev.unwrap_or(slot)))
        else {
            return Ok(None);
        };

        // Check the entire insert and its adjacent children in one pass.
        const INLINE_WINDOW: usize = 64;
        let left = prev
            .map(|at| parent.children[at].id.as_str())
            .or_else(|| (!before).then_some(anchor_id));
        let right = before.then_some(anchor_id);
        let next_id = next.map(|node| node.id.as_str());
        let neighbors = usize::from(left.is_some())
            + usize::from(right.is_some())
            + usize::from(next_id.is_some());
        let Some(window_len) = inserted_ids.len().checked_add(neighbors) else {
            return Ok(None);
        };
        let ids = left
            .into_iter()
            .chain(inserted_ids.iter().map(String::as_str))
            .chain(right)
            .chain(next_id);
        let mut inline = [""; INLINE_WINDOW];
        let heap;
        let expected = if let Some(window) = inline.get_mut(..window_len) {
            for (entry, id) in window.iter_mut().zip(ids) {
                *entry = id;
            }
            &*window
        } else {
            let mut window = Vec::with_capacity(window_len);
            window.extend(ids);
            heap = window;
            &heap[..]
        };
        if !page
            .inner()
            .verify_array_str_slice(&children, new_len, start, expected)?
        {
            return Ok(None);
        }
        if next_slot < parent.children.len() - 1
            && let Some(old_last) = parent.children.last()
            && !child_is(page, &children, new_len - 1, old_last.id.as_str())?
        {
            return Ok(None);
        }
        Ok(Some(slot))
    }

    fn splice_insert_batch(
        &mut self,
        page: &PageDocSession,
        hint: &DirectTopologyHint,
    ) -> DocResult<bool> {
        let DirectTopologyHint::InsertBatch {
            parent_id,
            anchor_id,
            inserted_ids,
            before,
            ..
        } = hint
        else {
            return Ok(false);
        };
        if !self.is_warm_for_insert_batch(anchor_id)
            || inserted_set(parent_id, anchor_id, inserted_ids).is_none()
        {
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
        let Some(slot) = self.validate_insert_batch(
            page,
            snap,
            &parent_path,
            parent_id,
            anchor_id,
            inserted_ids,
            *before,
        )?
        else {
            return Ok(false);
        };
        // Decode the edited anchor and every new block before the first write. Check the typed
        // content, not only the flavour.
        let Some(mut anchor) = decode_block(page, anchor_id)? else {
            return Ok(false);
        };
        let Some(parent) = resolve_node_ref(snap, &parent_path) else {
            return Ok(false);
        };
        let has_numbered = || parent.children.iter().any(|n| is_numbered_list(&n.content));
        let mut fresh = Vec::with_capacity(inserted_ids.len());
        for id in inserted_ids {
            let Some(mut leaf) = decode_block(page, id)? else {
                return Ok(false);
            };
            if !is_body_leaf_block(&leaf) && (!is_divider(&leaf) || has_numbered()) {
                return Ok(false);
            }
            let LeafPayload::Owned(owned) =
                std::mem::replace(&mut leaf.payload, LeafPayload::InAssembled)
            else {
                return Ok(false);
            };
            fresh.push((leaf, owned));
        }
        if !is_body_leaf_block(&anchor)
            || !can_patch_node_from_leaf(&parent.children[slot], anchor_id, &anchor)
        {
            return Ok(false);
        }

        // All checks passed. Write in place.
        let (Some(snap), Some(parent_leaf)) = (
            self.assembled.as_mut().and_then(Arc::get_mut),
            self.leaves.get_mut(parent_id),
        ) else {
            return Ok(false);
        };
        let Some(parent) = resolve_node_mut(snap, &parent_path) else {
            return Ok(false);
        };
        let old_anchor_flags = NodeContentFlags::of(&parent.children[slot]);
        apply_patch_node_from_leaf(&mut parent.children[slot], &mut anchor);
        let new_anchor_flags = NodeContentFlags::of(&parent.children[slot]);
        let mut flags = Vec::with_capacity(fresh.len() + 1);
        flags.push((
            anchor_id.clone(),
            anchor.flavour().to_owned(),
            anchor.trimmed_flags,
        ));
        let mut nodes = Vec::with_capacity(fresh.len());
        let mut leaves = Vec::with_capacity(fresh.len());
        for (id, (leaf, owned)) in inserted_ids.iter().zip(fresh) {
            let flavour = leaf.flavour().to_owned();
            flags.push((id.clone(), flavour.clone(), leaf.trimmed_flags));
            nodes.push(BlockNode {
                id: id.clone(),
                flavour,
                version: leaf.version(),
                content: owned.content,
                props: owned.props,
                children: Vec::new(),
            });
            leaves.push((id.clone(), leaf));
        }
        let inserted_summary = SubtreeSummary::of_slice(&nodes);
        let first = if *before { slot } else { slot + 1 };
        reserve_block_children(&mut parent.children, nodes.len());
        parent.children.splice(first..first, nodes);
        let parent_children = parent_leaf.children_mut();
        reserve_block_children(parent_children, inserted_ids.len());
        parent_children.splice(first..first, inserted_ids.iter().cloned());
        self.assembled_paths.insert_children(
            parent_id,
            first,
            parent_leaf.children(),
            inserted_ids.iter().map(String::as_str),
        );
        snap.insert_lookup_children(parent_id, first, inserted_ids);
        snap.lookup
            .replace_root_node(Some(old_anchor_flags), Some(new_anchor_flags));
        snap.lookup.add_root_summary(inserted_summary);
        for (id, flavour, bits) in &flags {
            snap.lookup.update_trimmed_flag(id, flavour, *bits);
        }
        self.leaves.insert(anchor_id.clone(), anchor);
        // The tree now holds the anchor payload, so a kept dirty mark would force a full read.
        self.dirty_blocks.remove(anchor_id);
        self.assembled_dirty_blocks.remove(anchor_id);
        self.leaves.extend(leaves);
        #[cfg(test)]
        {
            self.insert_batch_splice_hits += 1;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use y_octo::{
        Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget,
    };

    use crate::{
        DocResult,
        read::{
            PageSnapshot,
            cache_splice::{
                AssembledUpdate, DirectTopologyHint,
                tests::{para, seed_multi_note_page, verify_snapshot_and_paths},
            },
        },
        schema::{BlockSpec, ListType, ParagraphType},
        session::{LeafPaste, PageDocSession},
    };

    type Leaf = (String, &'static str, Vec<(String, SessionValue)>);

    fn text(s: &str) -> Vec<TextDeltaOp> {
        if s.is_empty() {
            return Vec::new();
        }
        vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format: None,
        }]
    }

    /// New blocks whose IDs sort in the reverse of their paste order. Every third one is a
    /// bulleted list.
    fn leaves(prefix: &str, count: usize) -> Vec<Leaf> {
        (0..count)
            .map(|n| {
                let body = SessionValue::Text(text(&format!("pasted {n}")));
                let (flavour, kind) = if n % 3 == 2 {
                    ("affine:list", "bulleted")
                } else {
                    ("affine:paragraph", "text")
                };
                let props = vec![
                    (
                        "prop:type".into(),
                        SessionValue::Any(Any::String(kind.into())),
                    ),
                    ("prop:text".into(), body),
                ];
                (format!("{prefix}-{:03}", count - n), flavour, props)
            })
            .collect()
    }

    /// A page with a bold run in each anchor, opened from a stored update.
    fn load(
        count: usize,
        extra: impl FnOnce(&mut PageDocSession) -> DocResult,
    ) -> DocResult<PageDocSession> {
        let mut seed = seed_multi_note_page(count)?;
        let bold = TextAttributes::from([("bold".to_owned(), Any::True)]);
        for id in ["p0", &format!("p{}", count / 2), "p-last"] {
            seed.format_text_untracked(id, "prop:text", 2, 5, bold.clone())?;
        }
        extra(&mut seed)?;
        let mut page = PageDocSession::new(seed.guid(), 44)?;
        page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
        Ok(page)
    }

    fn slot_of(page: &PageDocSession, id: &str) -> DocResult<u64> {
        let snap = page.read_page_snapshot_arc()?;
        let note = snap.block("note").expect("note");
        Ok(note
            .children
            .iter()
            .position(|c| c.id == id)
            .expect("anchor") as u64)
    }

    #[allow(clippy::too_many_arguments)]
    fn paste(
        page: &mut PageDocSession,
        anchor: &str,
        slot: u64,
        from: u64,
        end: u64,
        head: &str,
        leaves: &[Leaf],
        now: u64,
    ) -> DocResult {
        let paste = LeafPaste {
            block_id: anchor,
            parent_id: "note",
            slot: slot + 1,
            from,
            end,
            head: text(head),
            leaves: leaves
                .iter()
                .map(|(id, f, p)| (id.as_str(), *f, 1, p.as_slice()))
                .collect(),
        };
        let commit = page.paste_leaves_direct(&paste, now)?;
        assert!(commit.is_some_and(|c| c.is_some()), "direct paste refused");
        Ok(())
    }

    fn hits(page: &PageDocSession) -> usize {
        page.snapshot_cache_mut().insert_batch_splice_hits
    }

    fn pending_batch(page: &PageDocSession) -> bool {
        matches!(
            page.snapshot_cache_mut().pending_topology_patch,
            Some(DirectTopologyHint::InsertBatch { .. })
        )
    }

    fn cold_parity(page: &PageDocSession, label: &str) -> DocResult<Arc<PageSnapshot>> {
        let hot = verify_snapshot_and_paths(page, label)?;
        let mut cold = PageDocSession::new(page.guid(), 45)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(*hot, cold.read_page_snapshot()?, "{label}");
        Ok(hot)
    }

    #[test]
    fn paste_batch_splices_in_place_for_each_anchor_size_and_text_edit() -> DocResult {
        const COUNT: usize = 120;
        let mid = format!("p{}", COUNT / 2);
        for anchor in ["p0", mid.as_str(), "p-last"] {
            for k in [1, 5, 49] {
                // (label, from, end, head, anchor text changes)
                for (mode, from, end, head, changed) in [
                    ("empty first line at end", None, None, "", false),
                    ("insert inside marks", Some(4), Some(4), "Head", true),
                    ("replace selection", Some(1), Some(6), "X", true),
                ] {
                    let label = format!("{anchor} k={k} {mode}");
                    let mut page = load(COUNT, |_| Ok(()))?;
                    let slot = slot_of(&page, anchor)?;
                    let warm = page.read_page_snapshot_arc()?;
                    assert!(warm.ensure_indexed());
                    let ptr = Arc::as_ptr(&warm);
                    let len = match anchor.strip_prefix('p') {
                        Some("-last") => "last line".len(),
                        Some(n) => format!("line-{n} tail").len(),
                        None => unreachable!(),
                    } as u64;
                    drop(warm);
                    let batch = leaves(&format!("{anchor}-{k}"), k);
                    let (from, end) = (from.unwrap_or(len), end.unwrap_or(len));
                    paste(&mut page, anchor, slot, from, end, head, &batch, 10)?;
                    assert!(pending_batch(&page), "{label}");
                    if let Some(DirectTopologyHint::InsertBatch { anchor_changed, .. }) =
                        &page.snapshot_cache_mut().pending_topology_patch
                    {
                        assert_eq!(*anchor_changed, changed, "{label}");
                    }
                    assert!(page.read_page_snapshot_arc()?.has_live_index(), "{label}");
                    let hot = cold_parity(&page, &label)?;
                    assert_eq!(Arc::as_ptr(&hot), ptr, "{label}");
                    assert_eq!(hits(&page), 1, "{label}");
                    let note = hot.block("note").unwrap();
                    let ids: Vec<&str> = note.children[slot as usize..=slot as usize + k]
                        .iter()
                        .map(|c| c.id.as_str())
                        .collect();
                    let want: Vec<&str> = std::iter::once(anchor)
                        .chain(batch.iter().map(|(id, ..)| id.as_str()))
                        .collect();
                    assert_eq!(ids, want, "{label}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn large_child_list_keeps_capacity_through_repeated_inserts_and_history() -> DocResult {
        const COUNT: usize = 9_998;
        let middle = format!("p{}", COUNT / 2);
        for anchor in ["p0", middle.as_str(), "p-last"] {
            let mut page = load(COUNT, |_| Ok(()))?;
            let slot = slot_of(&page, anchor)?;
            let cold = page.read_page_snapshot_arc()?;
            assert!(cold.ensure_indexed());
            let children = &cold.block("note").unwrap().children;
            let len = children.len();
            assert_eq!(len, 10_000);
            assert_eq!(children.capacity(), len);
            let ptr = Arc::as_ptr(&cold);
            drop(cold);

            for step in 0..3 {
                let batch = leaves(&format!("batch-{step}"), 50);
                paste(&mut page, anchor, slot, 0, 0, "", &batch, 10 + step)?;
                page.stop_capturing()?;
                let hot = page.read_page_snapshot_arc()?;
                assert_eq!(Arc::as_ptr(&hot), ptr);
                let children = &hot.block("note").unwrap().children;
                assert_eq!(children.len(), len + 50 * (step as usize + 1));
                assert_eq!(children.capacity(), len + len / 32);
            }
            assert_eq!(hits(&page), 3);
            assert!(page.undo()?.is_some());
            let undone = cold_parity(&page, "undo batch")?;
            assert_eq!(undone.block("note").unwrap().children.len(), len + 100);
            drop(undone);
            assert!(page.redo()?.is_some());
            let redone = cold_parity(&page, "redo batch")?;
            assert_eq!(Arc::as_ptr(&redone), ptr);
            assert_eq!(
                redone.block("note").unwrap().children.capacity(),
                len + len / 32
            );
            let exported = page.export_doc_json()?;
            for node in redone.root.iter().flat_map(|root| root.walk()) {
                let fields = &exported["blocks"][&node.id];
                assert_eq!(fields["sys:id"], node.id);
                assert_eq!(fields["sys:flavour"], node.flavour);
                assert_eq!(fields["sys:version"].as_i64(), node.version);
                let ids: Vec<_> = node.children.iter().map(|child| &child.id).collect();
                assert_eq!(fields["sys:children"], serde_json::json!(ids));
                let props: serde_json::Map<_, _> = fields
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(key, _)| key.starts_with("prop:"))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                let materialized: serde_json::Map<_, _> =
                    redone.materialized_props(node).into_iter().collect();
                assert_eq!(materialized, props, "{}", node.id);
            }
        }

        let mut page = load(COUNT, |_| Ok(()))?;
        let cold = page.read_page_snapshot_arc()?;
        let ptr = Arc::as_ptr(&cold);
        drop(cold);
        let mut anchor = middle;
        for step in 0..10 {
            let tail = format!("split-{step}");
            assert!(
                page.split_text_block(&anchor, &tail, 0, para(""), 20 + step)?
                    .is_some()
            );
            let hot = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&hot), ptr);
            let children = &hot.block("note").unwrap().children;
            assert_eq!(children.len(), 10_001 + step as usize);
            assert_eq!(children.capacity(), 10_312);
            anchor = tail;
        }
        cold_parity(&page, "ten splits")?;
        Ok(())
    }

    #[test]
    fn paste_batch_falls_back_for_shared_snapshot_second_commit_searchable_remote_and_unsafe_neighbors()
    -> DocResult {
        let numbered = |page: &mut PageDocSession, id: &str, slot: u64| -> DocResult {
            let spec = BlockSpec::List {
                list_type: ListType::Numbered,
                text: "numbered".into(),
                checked: false,
                order: Some(1),
            };
            page.add_block(id, spec, Some("note"), Some(slot), 3)?;
            Ok(())
        };
        for case in [
            "shared arc",
            "weak snapshot",
            "second commit before read",
            "searchable read",
            "remote update",
            "numbered next sibling",
            "numbered anchor",
            "collapsed heading",
        ] {
            let mut page = load(10, |seed| match case {
                "numbered next sibling" => numbered(seed, "num", 4),
                "numbered anchor" => numbered(seed, "num", 3),
                "collapsed heading" => {
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Heading".into(),
                    };
                    seed.add_block("h", spec, Some("note"), Some(1), 3)?;
                    seed.set_block_prop("h", "prop:collapsed", SessionValue::Any(Any::True), 4)?;
                    Ok(())
                }
                _ => Ok(()),
            })?;
            let anchor = if case == "numbered anchor" {
                "num"
            } else {
                "p3"
            };
            let slot = slot_of(&page, anchor)?;
            let warm = page.read_page_snapshot_arc()?;
            let held = (case == "shared arc").then(|| ((*warm).clone(), Arc::clone(&warm)));
            let weak = (case == "weak snapshot").then(|| Arc::downgrade(&warm));
            drop(warm);
            let batch = leaves("new", 5);
            paste(&mut page, anchor, slot, 2, 2, "Head", &batch, 10)?;
            match case {
                "second commit before read" => {
                    let more = leaves("more", 3);
                    let last = &batch[4].0;
                    paste(&mut page, last, slot + 5, 0, 0, "", &more, 11)?;
                    assert!(!pending_batch(&page), "{case}");
                }
                "searchable read" => {
                    let searchable = page.read_searchable_page_snapshot()?;
                    assert!(searchable.block(&batch[0].0).is_some(), "{case}");
                    assert!(!pending_batch(&page), "{case}");
                }
                "remote update" => {
                    let mut peer = PageDocSession::new(page.guid(), 2)?;
                    peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
                    let remote = peer.split_text_block("p5", "p5-remote", 2, para(""), 20)?;
                    page.apply_remote_update_v1(&remote.unwrap().update)?;
                    assert!(!pending_batch(&page), "{case}");
                }
                _ => {}
            }
            let hot = cold_parity(&page, case)?;
            assert_eq!(hits(&page), 0, "{case}");
            assert!(hot.block(&batch[0].0).is_some(), "{case}");
            if let Some((old, arc)) = held {
                assert_ne!(Arc::as_ptr(&arc), Arc::as_ptr(&hot), "{case}");
                assert_eq!(*arc, old, "{case}");
            }
            drop(weak);
        }
        Ok(())
    }

    #[test]
    fn paste_batch_keeps_splice_across_title_read_and_matches_cold_after_undo_redo() -> DocResult {
        let mut page = load(40, |_| Ok(()))?;
        let slot = slot_of(&page, "p7")?;
        let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
        let batch = leaves("t", 12);
        paste(&mut page, "p7", slot, 3, 3, "Head", &batch, 10)?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
        assert!(pending_batch(&page));
        let hot = cold_parity(&page, "after title read")?;
        assert_eq!(Arc::as_ptr(&hot), ptr);
        assert_eq!(hits(&page), 1);
        drop(hot);
        let before = page.read_page_snapshot()?;
        assert!(page.undo()?.is_some());
        let undone = cold_parity(&page, "undo")?;
        assert!(undone.block(&batch[0].0).is_none());
        drop(undone);
        assert!(page.redo()?.is_some());
        let redone = cold_parity(&page, "redo")?;
        assert_eq!(*redone, before);
        Ok(())
    }

    #[test]
    fn insert_batch_checks_the_window_and_tail_before_reusing_the_tree() -> DocResult {
        for before in [false, true] {
            for (anchor, count, damage) in [
                ("p0", 5, "none"),
                ("p3", 5, "none"),
                ("penultimate", 5, "none"),
                ("p-last", 5, "none"),
                ("p3", 5, "moved tail"),
                ("p3", 5, "tail boolean"),
                ("penultimate", 5, "tail boolean"),
                ("p3", 5, "wrong middle ID"),
                ("p3", 5, "middle boolean"),
                ("p3", 5, "extra child"),
                ("p3", 5, "missing child"),
                ("p3", 65, "none"),
                ("p3", 65, "wrong middle ID"),
            ] {
                let label = format!("{anchor} before={before} count={count} damage={damage}");
                let mut page = load(20, |seed| {
                    seed.add_block(
                        "penultimate",
                        para("next to last"),
                        Some("note"),
                        Some(21),
                        2,
                    )?;
                    Ok(())
                })?;
                let slot = slot_of(&page, anchor)?;
                let old_len = page
                    .read_page_snapshot_arc()?
                    .block("note")
                    .unwrap()
                    .children
                    .len();
                let batch = leaves("batch", count);
                paste(&mut page, anchor, slot, 0, 0, "", &batch, 10)?;
                assert!(pending_batch(&page), "{label}");

                // Keep the queued hint and warm cache while changing only the live child list.
                let mut cache = std::mem::take(&mut *page.snapshot_cache_mut());
                let children =
                    TypeTarget::Path(TypePath::root("blocks").key("note").key("sys:children"));
                let id = |value: &str| SessionValue::Any(Any::String(value.into()));
                let boolean = SessionValue::Any(Any::True);
                if before {
                    let Some(DirectTopologyHint::InsertBatch { before, .. }) =
                        &mut cache.pending_topology_patch
                    else {
                        unreachable!();
                    };
                    *before = true;
                    let inner = page.inner_mut();
                    inner.array_remove(&children, slot, 1)?;
                    inner.array_insert(&children, slot + batch.len() as u64, vec![id(anchor)])?;
                }
                let middle = slot + u64::from(!before) + (count / 2) as u64;
                let last = (old_len + batch.len() - 1) as u64;
                match damage {
                    "none" => {}
                    "moved tail" => {
                        let inner = page.inner_mut();
                        inner.array_remove(&children, last, 1)?;
                        inner.array_insert(&children, last - 1, vec![id("p-last")])?;
                    }
                    "tail boolean" | "wrong middle ID" | "middle boolean" => {
                        let (at, value) = match damage {
                            "tail boolean" => (last, boolean),
                            "wrong middle ID" => (middle, id("")),
                            _ => (middle, boolean),
                        };
                        let inner = page.inner_mut();
                        inner.array_remove(&children, at, 1)?;
                        inner.array_insert(&children, at, vec![value])?;
                    }
                    "extra child" => {
                        page.inner_mut().array_push(&children, vec![id("extra")])?;
                    }
                    "missing child" => {
                        // Remove a child outside the window and keep the old last child.
                        page.inner_mut().array_remove(&children, last - 1, 1)?;
                    }
                    _ => unreachable!(),
                }
                let accepted = damage == "none";
                cache.finish_pending_insert_batch(&page)?;
                assert_eq!(
                    cache.insert_batch_splice_hits,
                    usize::from(accepted),
                    "{label}"
                );
                assert_eq!(cache.assembled_full_rebuild, !accepted, "{label}");
                *page.snapshot_cache_mut() = cache;

                let hot = cold_parity(&page, &label)?;
                let exported = page.export_doc_json()?;
                for node in hot
                    .root
                    .iter()
                    .chain(&hot.detached)
                    .flat_map(|root| root.walk())
                {
                    let fields = exported["blocks"][&node.id].as_object().unwrap();
                    let expected: serde_json::Map<_, _> = fields
                        .iter()
                        .filter(|(key, _)| key.starts_with("prop:"))
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect();
                    let materialized: serde_json::Map<_, _> =
                        hot.materialized_props(node).into_iter().collect();
                    assert_eq!(materialized, expected, "{label} {}", node.id);
                }
            }
        }
        Ok(())
    }

    /// One divider insert beside `anchor`.
    #[derive(Clone, Copy)]
    struct Divider {
        anchor: &'static str,
        before: bool,
        strip: Option<(u64, u64)>,
        trailing: bool,
    }

    impl Divider {
        fn markdown(anchor: &'static str) -> Self {
            Self {
                anchor,
                before: true,
                strip: Some((0, 4)),
                trailing: false,
            }
        }

        fn after(anchor: &'static str, strip: Option<(u64, u64)>, trailing: bool) -> Self {
            Self {
                anchor,
                before: false,
                strip,
                trailing,
            }
        }

        fn insert(self, page: &mut PageDocSession, slot: u64) -> DocResult {
            let slot = slot as usize;
            let commit = if self.before {
                let end = self.strip.expect("prefix").1;
                page.insert_markdown_divider(self.anchor, "note", slot, end, "rule", 20)?
            } else {
                let trailing = self.trailing.then_some("trailing");
                let at = ("note", slot);
                page.insert_divider_after(self.anchor, at, self.strip, "rule", trailing, 20)?
            };
            assert!(commit.is_some());
            Ok(())
        }

        fn insert_structurally(self, page: &mut PageDocSession, slot: u64) -> DocResult {
            let at = slot + u64::from(!self.before);
            page.structural_edit(20, |page| {
                if let Some((start, len)) = self.strip {
                    page.remove_text(self.anchor, "prop:text", start, len, 20)?;
                }
                page.add_block("rule", BlockSpec::Divider, Some("note"), Some(at), 20)?;
                if self.trailing {
                    page.add_block("trailing", para(""), Some("note"), Some(at + 1), 20)?;
                }
                Ok(())
            })?;
            Ok(())
        }
    }

    /// Put `---` before the anchor text and read it, as the frames before the last key do.
    /// `warm` also keeps a child graph from a split.
    fn prepare_divider(
        base: &[u8],
        guid: &str,
        anchor: &str,
        warm: bool,
    ) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new(guid, 44)?;
        page.apply_remote_update_v1(base)?;
        drop(page.read_page_snapshot_arc()?);
        if warm {
            page.split_text_block("p6", "p6-tail", 2, para(""), 5)?;
        }
        page.insert_text(anchor, "prop:text", 0, "---", 6)?;
        page.stop_capturing()?;
        let shown = page.read_page_snapshot_arc()?;
        // The second lookup builds the index that the splice must reset.
        assert!(shown.block(anchor).is_some() && shown.block("p1").is_some());
        assert_eq!(page.has_clean_topology(), warm);
        Ok(page)
    }

    fn type_space(page: &mut PageDocSession, anchor: &str) -> DocResult {
        page.insert_text(anchor, "prop:text", 3, " ", 10)?;
        page.stop_capturing()?;
        Ok(())
    }

    fn dirty_ids(page: &PageDocSession) -> (Vec<String>, Vec<String>) {
        let cache = page.snapshot_cache_mut();
        (
            cache.dirty_blocks.iter().cloned().collect(),
            cache.assembled_dirty_blocks.iter().cloned().collect(),
        )
    }

    fn assert_next_read_keeps_tree(page: &PageDocSession, label: &str) {
        assert_eq!(dirty_ids(page), (vec![], vec![]), "{label}");
        let registration = page.surface_ref_registration();
        let mut cache = page.snapshot_cache_mut();
        assert!(!cache.assembled_full_rebuild, "{label}");
        assert!(
            matches!(
                cache.try_update_assembled_in_place(&registration),
                AssembledUpdate::Kept
            ),
            "{label}"
        );
    }

    #[test]
    fn divider_splices_match_structural_edits_cold_reads_and_history() -> DocResult {
        let seed = load(20, |_| Ok(()))?;
        let base = seed.encode_update_v1()?;
        let at_end = Some((3, 0));
        for (case, unread_space) in [
            (Divider::markdown("p0"), true),
            (Divider::markdown("p10"), true),
            (Divider::markdown("p-last"), true),
            (Divider::markdown("p10"), false),
            (Divider::after("p0", Some((1, 2)), false), false),
            (Divider::after("p10", None, false), false),
            (Divider::after("p10", at_end, false), false),
            (Divider::after("p10", Some((1, 2)), false), true),
            (Divider::after("p-last", Some((1, 2)), true), false),
            (Divider::after("p-last", None, true), false),
            (Divider::after("p-last", at_end, true), true),
            (Divider::after("p-last", None, false), false),
        ] {
            for (warm, title_read) in [(false, false), (true, false), (false, true)] {
                let Divider {
                    anchor,
                    before,
                    strip,
                    trailing,
                } = case;
                let label = format!(
                    "{anchor} before={before} strip={strip:?} trailing={trailing} \
                     unread={unread_space} warm={warm} title={title_read}"
                );
                let mut page = prepare_divider(&base, seed.guid(), anchor, warm)?;
                let mut reference = prepare_divider(&base, seed.guid(), anchor, warm)?;
                let slot = slot_of(&page, anchor)?;
                let siblings = page
                    .read_page_snapshot()?
                    .block("note")
                    .unwrap()
                    .children
                    .len();
                if unread_space {
                    type_space(&mut page, anchor)?;
                    type_space(&mut reference, anchor)?;
                    let anchor = vec![anchor.to_owned()];
                    assert_eq!(dirty_ids(&page), (anchor.clone(), anchor), "{label}");
                }
                case.insert(&mut page, slot)?;
                case.insert_structurally(&mut reference, slot)?;
                assert!(pending_batch(&page), "{label}");
                if let Some(DirectTopologyHint::InsertBatch { anchor_changed, .. }) =
                    &page.snapshot_cache_mut().pending_topology_patch
                {
                    let removes = strip.is_some_and(|(_, len)| len > 0);
                    assert_eq!(*anchor_changed, removes, "{label}");
                }
                if title_read {
                    assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
                    assert!(pending_batch(&page), "{label}");
                }

                let hot = page.read_page_snapshot_arc()?;
                assert_eq!(hits(&page), 1, "{label}");
                assert_next_read_keeps_tree(&page, &label);
                drop(hot);
                let hot = cold_parity(&page, &label)?;
                let note = hot.block("note").unwrap();
                assert_eq!(note.children.len(), siblings + 1 + usize::from(trailing));
                let first = slot as usize + usize::from(!before);
                assert_eq!(note.children[first].id, "rule", "{label}");
                let anchor_at = slot as usize + usize::from(before);
                assert_eq!(note.children[anchor_at].id, anchor, "{label}");
                if trailing {
                    assert_eq!(note.children[first + 1].id, "trailing", "{label}");
                }
                assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
                assert_eq!(page.export_doc_json()?, reference.export_doc_json()?);
                assert_eq!(*hot, reference.read_page_snapshot()?, "{label}");
                drop(hot);

                // A later text edit patches the anchor in the spliced tree.
                page.insert_text(anchor, "prop:text", 0, "x", 30)?;
                drop(cold_parity(&page, &label)?);
                assert_next_read_keeps_tree(&page, &label);
                for redo in [false, false, true, true] {
                    let commit = if redo { page.redo()? } else { page.undo()? };
                    assert!(commit.is_some(), "{label}");
                    drop(cold_parity(&page, &label)?);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn divider_insert_rebuilds_without_a_safe_tree_and_keeps_unread_edits() -> DocResult {
        for case in [
            "divider in an earlier parent",
            "trailing in an earlier parent",
            "repeated child",
            "value that is not an ID",
            "numbered list in the parent",
            "collapsed heading",
            "other unread edit",
            "shared snapshot",
            "second edit before read",
        ] {
            let seed = load(20, |seed| {
                seed.add_block(
                    "early",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    Some(0),
                    2,
                )?;
                let child = match case {
                    "divider in an earlier parent" => Some(Any::String("rule".into())),
                    "trailing in an earlier parent" => Some(Any::String("trailing".into())),
                    "repeated child" => Some(Any::String("p3".into())),
                    "value that is not an ID" => Some(Any::True),
                    _ => None,
                };
                if let Some(child) = child {
                    let path = TypePath::root("blocks").key("early").key("sys:children");
                    seed.inner_mut()
                        .array_push(&TypeTarget::Path(path), vec![SessionValue::Any(child)])?;
                }
                if case == "numbered list in the parent" {
                    let spec = BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "numbered".into(),
                        checked: false,
                        order: Some(1),
                    };
                    seed.add_block("num", spec, Some("note"), Some(2), 3)?;
                }
                if case == "collapsed heading" {
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "Heading".into(),
                    };
                    seed.add_block("h", spec, Some("note"), Some(1), 3)?;
                    seed.set_block_prop("h", "prop:collapsed", SessionValue::Any(Any::True), 4)?;
                }
                Ok(())
            })?;
            let base = seed.encode_update_v1()?;
            for divider in [
                Divider::markdown("p10"),
                Divider::after("p-last", Some((1, 2)), true),
            ] {
                let mut page = prepare_divider(&base, seed.guid(), divider.anchor, false)?;
                let slot = slot_of(&page, divider.anchor)?;
                let held = (case == "shared snapshot")
                    .then(|| page.read_page_snapshot_arc())
                    .transpose()?;
                let old = held.as_deref().cloned();
                type_space(&mut page, divider.anchor)?;
                if case == "other unread edit" {
                    page.insert_text("p4", "prop:text", 0, "unread ", 11)?;
                }
                divider.insert(&mut page, slot)?;
                // Only the live tree or a later edit can refuse these after the commit.
                let late = matches!(
                    case,
                    "numbered list in the parent"
                        | "collapsed heading"
                        | "shared snapshot"
                        | "second edit before read"
                );
                let label = format!("{case} before={}", divider.before);
                // The proof covers every child ID, also one that this insert does not use.
                assert_eq!(pending_batch(&page), late, "{label}");
                if case == "other unread edit" {
                    let (dirty, assembled) = dirty_ids(&page);
                    for id in ["p4", divider.anchor] {
                        assert!(dirty.iter().any(|d| d == id), "{label} {id}");
                        assert!(assembled.iter().any(|d| d == id), "{label} {id}");
                    }
                }
                if case == "second edit before read" {
                    page.insert_text("p4", "prop:text", 0, "second ", 21)?;
                    assert!(!pending_batch(&page), "{label}");
                }
                let hot = cold_parity(&page, &label)?;
                assert_eq!(hits(&page), 0, "{label}");
                if case == "divider in an earlier parent" {
                    let early = hot.block("early").unwrap();
                    assert_eq!(early.children[0].id, "rule", "{label}");
                }
                if let (Some(held), Some(old)) = (held, old) {
                    assert_eq!(*held, old, "{label}");
                }
            }
        }
        Ok(())
    }
}

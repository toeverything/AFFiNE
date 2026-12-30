use super::{
    BlockLookup, BlockNode, DEAD, Index, LOOKUP_MIN_BLOCKS, MAX_BLOCK_DEPTH, MAX_SAME_HASH,
    PageSnapshot, TOP, id_hash, node_at, peek_indexed_position,
};

type Entry = (u64, u32);

#[derive(Default)]
struct Entries {
    inline: [Entry; 4],
    overflow: Vec<Entry>,
    len: usize,
}

impl Entries {
    fn new(len: usize) -> Self {
        Self {
            overflow: if len > 4 {
                Vec::with_capacity(len)
            } else {
                Vec::new()
            },
            ..Self::default()
        }
    }

    fn push(&mut self, entry: Entry) {
        if self.overflow.capacity() == 0 {
            self.inline[self.len] = entry;
        } else {
            self.overflow.push(entry);
        }
        self.len += 1;
    }

    fn as_mut_slice(&mut self) -> &mut [Entry] {
        if self.overflow.capacity() == 0 {
            &mut self.inline[..self.len]
        } else {
            &mut self.overflow
        }
    }
}

pub(in crate::read) struct RemoveChildren(Option<(u32, u32, Entries)>);
pub(in crate::read) struct ReparentChild(Option<(u32, u32, u32, u32)>);

impl BlockLookup {
    fn patch_index(&mut self, edit: impl FnOnce(&mut Index) -> Option<()>) {
        let Some(index) = self.index.get_mut() else {
            *self.looked_up.get_mut() = false;
            return;
        };
        if index.ids.is_empty()
            || edit(index).is_none()
            || index.live_len < LOOKUP_MIN_BLOCKS
            || index.nodes.len() - index.live_len > index.live_len / 4
        {
            self.reset_index();
        }
    }

    fn live_index(&self) -> Option<&Index> {
        self.index.get().filter(|index| !index.ids.is_empty())
    }
}

fn depth_of(index: &Index, mut position: u32, excluded: Option<u32>) -> Option<usize> {
    for depth in 0..=MAX_BLOCK_DEPTH {
        if excluded == Some(position) {
            return None;
        }
        let &(parent, _) = index.nodes.get(position as usize)?;
        match parent {
            TOP => return Some(depth),
            DEAD => return None,
            _ => position = parent,
        }
    }
    None
}

fn indexed_child<'a>(
    root: Option<&'a BlockNode>,
    detached: &'a [BlockNode],
    index: &Index,
    id: &str,
    parent: u32,
    slot: u32,
) -> Option<(u32, &'a BlockNode)> {
    let position = peek_indexed_position(root, detached, index, id)?;
    let node = node_at(root, detached, index, position, MAX_BLOCK_DEPTH)?;
    (index.nodes[position as usize] == (parent, slot) && node.id == id).then_some((position, node))
}

impl BlockNode {
    pub(in crate::read) fn subtree_height(&self, valid: &impl Fn(&Self) -> bool) -> Option<usize> {
        if !valid(self) {
            return None;
        }
        let mut height = 0;
        for child in &self.children {
            height = height.max(1 + child.subtree_height(valid)?);
        }
        Some(height)
    }
}

impl PageSnapshot {
    pub(in crate::read) fn insert_lookup_children(
        &mut self,
        parent_id: &str,
        first: usize,
        ids: &[impl AsRef<str>],
    ) {
        if ids.is_empty() {
            return;
        }
        let Self {
            root,
            detached,
            lookup,
            ..
        } = self;
        let root = root.as_ref();
        lookup.patch_index(|index| {
            let start = index.nodes.len();
            if start.checked_add(ids.len())? > DEAD as usize {
                return None;
            }
            let end = first.checked_add(ids.len())?;
            let shift = u32::try_from(ids.len()).ok()?;
            let first_slot = u32::try_from(first).ok()?;
            u32::try_from(end).ok()?;
            let parent_pos = peek_indexed_position(root, detached, index, parent_id)?;
            if depth_of(index, parent_pos, None)? >= MAX_BLOCK_DEPTH {
                return None;
            }
            let parent = node_at(root, detached, index, parent_pos, MAX_BLOCK_DEPTH)?;
            let inserted = parent.children.get(first..end)?;
            if !inserted
                .iter()
                .zip(ids)
                .all(|(node, id)| node.id == id.as_ref() && node.children.is_empty())
            {
                return None;
            }

            let grow = ids.len().max(64);
            if index.nodes.len() + ids.len() > index.nodes.capacity() {
                index.nodes.reserve_exact(grow);
            }
            if index.ids.len() + ids.len() > index.ids.capacity() {
                index.ids.reserve_exact(grow);
            }
            for (parent, slot) in &mut index.nodes {
                if *parent == parent_pos && *slot >= first_slot {
                    *slot += shift;
                }
            }
            let mut added = Entries::new(ids.len());
            for (i, (slot, id)) in (first..end).zip(ids).enumerate() {
                index.nodes.push((parent_pos, slot as u32));
                added.push((id_hash(id.as_ref()), (start + i) as u32));
            }
            index.live_len += ids.len();
            let added = added.as_mut_slice();
            index.insert_ids(added);

            for (i, id) in ids.iter().enumerate() {
                let node = node_at(root, detached, index, (start + i) as u32, MAX_BLOCK_DEPTH)?;
                if node.id != id.as_ref() {
                    return None;
                }
            }
            for group in added.chunk_by(|a, b| a.0 == b.0) {
                let hash = group[0].0;
                let group = index.bucket(hash);
                if group.len() > MAX_SAME_HASH {
                    return None;
                }
                let mut seen = [""; MAX_SAME_HASH];
                for (i, &(_, position)) in group.iter().enumerate() {
                    let node = node_at(root, detached, index, position, MAX_BLOCK_DEPTH)?;
                    if seen[..i].contains(&node.id.as_str()) {
                        return None;
                    }
                    seen[i] = &node.id;
                }
            }
            Some(())
        });
    }

    pub(in crate::read) fn prepare_remove_children(
        &self,
        parent_id: &str,
        first: usize,
        ids: &[impl AsRef<str>],
    ) -> RemoveChildren {
        let prepare = || {
            let index = self.lookup.live_index()?;
            let root = self.root.as_ref();
            let parent = peek_indexed_position(root, &self.detached, index, parent_id)?;
            let end = u32::try_from(first.checked_add(ids.len())?).ok()?;
            let mut removed = Entries::new(ids.len());
            for (slot, id) in (u32::try_from(first).ok()?..end).zip(ids) {
                let id = id.as_ref();
                let (position, node) =
                    indexed_child(root, &self.detached, index, id, parent, slot)?;
                if !node.children.is_empty() {
                    return None;
                }
                removed.push((id_hash(id), position));
            }
            Some((parent, end, removed))
        };
        RemoveChildren(prepare())
    }

    pub(in crate::read) fn commit_remove_children(&mut self, patch: RemoveChildren) {
        self.lookup.patch_index(|index| {
            let (parent_pos, end, mut removed) = patch.0?;
            let removed = removed.as_mut_slice();
            let count = removed.len();
            for &(_, position) in removed.iter() {
                index.nodes[position as usize] = (DEAD, 0);
            }
            for (parent, slot) in &mut index.nodes {
                if *parent == parent_pos && *slot >= end {
                    *slot -= count as u32;
                }
            }
            index.live_len -= count;
            index.remove_ids(removed)?;
            (index.ids.len() == index.live_len).then_some(())
        });
    }

    pub(in crate::read) fn reorder_lookup_child(
        &mut self,
        parent_id: &str,
        old_slot: usize,
        new_slot: usize,
    ) {
        if old_slot == new_slot {
            return;
        }
        let Self {
            root,
            detached,
            lookup,
            ..
        } = self;
        let root = root.as_ref();
        lookup.patch_index(|index| {
            let old = u32::try_from(old_slot).ok()?;
            let new = u32::try_from(new_slot).ok()?;
            let lo = old.min(new);
            let hi = old.max(new);
            let parent_pos = peek_indexed_position(root, detached, index, parent_id)?;
            let span = (hi - lo) as usize + 1;
            if span <= 32 {
                let parent = node_at(root, detached, index, parent_pos, MAX_BLOCK_DEPTH)?;
                let children = parent.children.get(lo as usize..=hi as usize)?;
                let mut updates = [(0, 0); 32];
                let updates = &mut updates[..span];
                for ((slot, child), update) in (lo..=hi).zip(children).zip(updates.iter_mut()) {
                    let previous = rotated_slot(slot, new, old);
                    let mut matches = index
                        .bucket(id_hash(&child.id))
                        .iter()
                        .map(|&(_, position)| position)
                        .filter(|&position| {
                            index.nodes.get(position as usize) == Some(&(parent_pos, previous))
                        });
                    let position = matches.next()?;
                    if matches.next().is_some() {
                        return None;
                    }
                    *update = (position, slot);
                }
                for &(position, slot) in updates.iter() {
                    index.nodes[position as usize].1 = slot;
                }
                for (&(position, _), child) in updates.iter().zip(children) {
                    let node = node_at(root, detached, index, position, MAX_BLOCK_DEPTH)?;
                    if node.id != child.id {
                        return None;
                    }
                }
            } else {
                let mut matched = 0;
                for (parent, slot) in &mut index.nodes {
                    if *parent == parent_pos && (lo..=hi).contains(slot) {
                        *slot = rotated_slot(*slot, old, new);
                        matched += 1;
                    }
                }
                if matched != span {
                    return None;
                }
            }
            Some(())
        });
    }

    pub(in crate::read) fn prepare_reparent_child(
        &self,
        old_parent_id: &str,
        new_parent_id: &str,
        moved_id: &str,
        old_slot: usize,
    ) -> ReparentChild {
        let prepare = || {
            let index = self.lookup.live_index()?;
            let root = self.root.as_ref();
            let old = peek_indexed_position(root, &self.detached, index, old_parent_id)?;
            let new = peek_indexed_position(root, &self.detached, index, new_parent_id)?;
            if old == new {
                return None;
            }
            let slot = u32::try_from(old_slot).ok()?;
            let (moved, node) = indexed_child(root, &self.detached, index, moved_id, old, slot)?;
            if !node.children.is_empty() && !node.is_body_parent() {
                return None;
            }
            let new_depth = depth_of(index, new, Some(moved))?;
            if new_depth + 1 + node.subtree_height(&|_| true)? > MAX_BLOCK_DEPTH {
                return None;
            }
            Some((old, new, moved, slot))
        };
        ReparentChild(prepare())
    }

    pub(in crate::read) fn commit_reparent_child(
        &mut self,
        patch: ReparentChild,
        moved_id: &str,
        new_slot: usize,
    ) {
        let Self {
            root,
            detached,
            lookup,
            ..
        } = self;
        let root = root.as_ref();
        lookup.patch_index(|index| {
            let (old, new, moved, old_slot) = patch.0?;
            let new_slot = u32::try_from(new_slot).ok()?;
            for (parent, slot) in &mut index.nodes {
                if *parent == old && *slot > old_slot {
                    *slot -= 1;
                } else if *parent == new && *slot >= new_slot {
                    *slot += 1;
                }
            }
            index.nodes[moved as usize] = (new, new_slot);
            let node = node_at(root, detached, index, moved, MAX_BLOCK_DEPTH)?;
            (node.id == moved_id).then_some(())
        });
    }
}

fn rotated_slot(slot: u32, from: u32, to: u32) -> u32 {
    if slot == from {
        to
    } else if from < to {
        slot - 1
    } else {
        slot + 1
    }
}

impl Index {
    fn insert_ids(&mut self, added: &mut [Entry]) {
        crate::wasm_sort::sort_unstable(added);
        if added.len() <= 4 {
            for &entry in added.iter() {
                let at = self.ids.partition_point(|&other| other < entry);
                self.ids.insert(at, entry);
            }
            return;
        }

        let mut old = self.ids.len();
        let mut new = added.len();
        self.ids.resize(old + new, (0, 0));
        while new != 0 {
            let at = old + new - 1;
            if old > 0 && self.ids[old - 1] > added[new - 1] {
                old -= 1;
                self.ids[at] = self.ids[old];
            } else {
                new -= 1;
                self.ids[at] = added[new];
            }
        }
    }

    fn remove_ids(&mut self, removed: &mut [Entry]) -> Option<()> {
        if removed.len() <= 4 {
            for entry in removed {
                let at = self.ids.binary_search(entry).ok()?;
                self.ids.remove(at);
            }
            return Some(());
        }

        crate::wasm_sort::sort_unstable(removed);
        let mut pending = removed.iter().peekable();
        self.ids.retain(|entry| {
            if pending.peek().is_some_and(|&next| next == entry) {
                pending.next();
                false
            } else {
                true
            }
        });
        pending.next().is_none().then_some(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        DocResult,
        read::MAX_BLOCK_DEPTH,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    #[test]
    fn indexed_subtree_reparent_checks_destination_cycle_and_depth() -> DocResult {
        let mut page = PageDocSession::new("reparent-lookup", 1)?;
        page.add_block("root", BlockSpec::Page { title: "".into() }, None, None, 1)?;
        let para = || BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "".into(),
        };
        page.add_block("moved", para(), Some("root"), None, 1)?;
        page.add_block("tip", para(), Some("moved"), None, 1)?;
        let mut parent = "root".to_owned();
        for depth in 1..MAX_BLOCK_DEPTH {
            let child = format!("deep{depth}");
            page.add_block(&child, para(), Some(&parent), None, 1)?;
            parent = child;
        }
        let snap = page.read_page_snapshot_arc()?;
        assert!(snap.ensure_indexed());
        let just_inside = format!("deep{}", MAX_BLOCK_DEPTH - 2);
        for (destination, accepts) in [
            (just_inside.as_str(), true),
            (parent.as_str(), false),
            ("moved", false),
            ("tip", false),
        ] {
            assert_eq!(
                snap.prepare_reparent_child("root", destination, "moved", 0)
                    .0
                    .is_some(),
                accepts,
                "{destination}"
            );
        }
        Ok(())
    }
}

//! An index from block ID to tree position over one [`PageSnapshot`].

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use super::{BlockNode, PageSnapshot};

/// Snapshots with fewer blocks walk the tree: an index costs more than it saves.
const LOOKUP_MIN_BLOCKS: usize = 64;
/// The parent of a node in `root` or `detached`.
const TOP: u32 = u32::MAX;

/// The ID index of one snapshot. The first lookup walks the tree, and the second builds the
/// index, so a snapshot that is read once costs no index. A tree with a repeated ID gets no
/// index. Each hit is checked against the ID of the node that it reaches, and a lookup without
/// a checked hit walks the tree, so a lookup never gives a block of another ID.
///
/// A change of the tree shape after the second lookup costs walks. A change that repeats an
/// ID must reset this value to its default, or a lookup can give a later block of that ID.
/// A clone starts without an index, as private copies are the snapshots that edits reshape.
/// Equality and debug output ignore the index.
#[derive(Default)]
pub struct BlockLookup {
    looked_up: AtomicBool,
    index: OnceLock<Index>,
}

impl Clone for BlockLookup {
    fn clone(&self) -> Self {
        Self::default()
    }
}

struct Index {
    /// `(parent position, child slot)` of each node in walk order. A node in `root` or
    /// `detached` has the parent `TOP` and its slot in `root` followed by `detached`.
    nodes: Box<[(u32, u32)]>,
    /// `(id_hash(id), position)` of each node, sorted. Empty for a short snapshot and for a
    /// snapshot with a repeated ID.
    ids: Box<[(u64, u32)]>,
}

impl PartialEq for BlockLookup {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for BlockLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlockLookup")
    }
}

/// FNV-1a: a short ID hashes in a few instructions, and equal hashes are compared by ID.
fn id_hash(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Index {
    fn build(snapshot: &PageSnapshot) -> Self {
        let mut nodes = Vec::new();
        let mut ids = Vec::new();
        let mut names: Vec<&str> = Vec::new();
        let mut stack: Vec<(&BlockNode, u32, u32)> = Vec::new();
        let tops: Vec<&BlockNode> = snapshot.root.iter().chain(&snapshot.detached).collect();
        for (slot, top) in tops.into_iter().enumerate().rev() {
            let Ok(slot) = u32::try_from(slot) else {
                return Self::empty();
            };
            stack.push((top, TOP, slot));
        }
        // The order of `BlockNode::walk`: a node, then its children in order.
        while let Some((node, parent, slot)) = stack.pop() {
            let Ok(position) = u32::try_from(nodes.len()) else {
                return Self::empty();
            };
            nodes.push((parent, slot));
            ids.push((id_hash(&node.id), position));
            names.push(&node.id);
            for (child_slot, child) in node.children.iter().enumerate().rev() {
                let Ok(child_slot) = u32::try_from(child_slot) else {
                    return Self::empty();
                };
                stack.push((child, position, child_slot));
            }
        }
        if nodes.len() < LOOKUP_MIN_BLOCKS {
            return Self::empty();
        }
        ids.sort_unstable();
        let repeated = ids.windows(2).any(|pair| {
            pair[0].0 == pair[1].0 && names.get(pair[0].1 as usize) == names.get(pair[1].1 as usize)
        });
        if repeated {
            return Self::empty();
        }
        Self {
            nodes: nodes.into_boxed_slice(),
            ids: ids.into_boxed_slice(),
        }
    }

    fn empty() -> Self {
        Self {
            nodes: Box::default(),
            ids: Box::default(),
        }
    }

    /// The positions whose ID hash equals that of `id`, in walk order.
    fn candidates(&self, id: &str) -> impl Iterator<Item = u32> + '_ {
        let hash = id_hash(id);
        let start = self.ids.partition_point(|&(h, _)| h < hash);
        self.ids[start..]
            .iter()
            .take_while(move |&&(h, _)| h == hash)
            .map(|&(_, position)| position)
    }
}

impl PageSnapshot {
    fn top(&self, slot: usize) -> Option<&BlockNode> {
        match (&self.root, slot) {
            (Some(root), 0) => Some(root),
            (Some(_), slot) => self.detached.get(slot - 1),
            (None, slot) => self.detached.get(slot),
        }
    }

    /// The index, or `None` on the first lookup and for a short snapshot.
    fn index(&self) -> Option<&Index> {
        if !self.lookup.looked_up.load(Ordering::Relaxed) {
            self.lookup.looked_up.store(true, Ordering::Relaxed);
            return None;
        }
        let index = self.lookup.index.get_or_init(|| Index::build(self));
        (!index.ids.is_empty()).then_some(index)
    }

    /// The node at `position` of `index`. A parent precedes its children in walk order, so a
    /// stale index ends too.
    fn node_at(&self, index: &Index, position: u32) -> Option<&BlockNode> {
        let &(parent, slot) = index.nodes.get(position as usize)?;
        if parent == TOP {
            return self.top(slot as usize);
        }
        (parent < position)
            .then(|| self.node_at(index, parent))??
            .children
            .get(slot as usize)
    }

    /// The position of the first block with `id` that the index finds.
    fn indexed_position(&self, id: &str) -> Option<(&Index, u32)> {
        let index = self.index()?;
        let position = index.candidates(id).find(|&position| {
            self.node_at(index, position)
                .is_some_and(|node| node.id == id)
        })?;
        Some((index, position))
    }

    /// Find a block by id anywhere in the snapshot.
    pub fn block(&self, id: &str) -> Option<&BlockNode> {
        if let Some((index, position)) = self.indexed_position(id) {
            return self.node_at(index, position);
        }
        self.root
            .iter()
            .chain(self.detached.iter())
            .flat_map(BlockNode::walk)
            .find(|node| node.id == id)
    }

    /// Find a block by id in the tree under `root`, for a change that keeps the tree shape.
    pub fn root_block_mut(&mut self, id: &str) -> Option<&mut BlockNode> {
        let position = self.indexed_position(id).map(|(_, position)| position);
        let Self { root, lookup, .. } = self;
        let root = root.as_mut()?;
        match (position, lookup.index.get()) {
            (Some(position), Some(index)) => root_node_at_mut(root, index, position),
            _ => first_mut(root, id),
        }
    }
}

/// The node at `position` of `index` in the tree under `root`.
fn root_node_at_mut<'a>(
    root: &'a mut BlockNode,
    index: &Index,
    position: u32,
) -> Option<&'a mut BlockNode> {
    let &(parent, slot) = index.nodes.get(position as usize)?;
    if parent == TOP {
        return (slot == 0).then_some(root);
    }
    (parent < position)
        .then(|| root_node_at_mut(root, index, parent))??
        .children
        .get_mut(slot as usize)
}

/// The first node with `id` in walk order.
fn first_mut<'a>(node: &'a mut BlockNode, id: &str) -> Option<&'a mut BlockNode> {
    if node.id == id {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| first_mut(child, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::BlockContent;

    fn node(id: &str, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: "affine:divider".into(),
            version: None,
            content: BlockContent::Divider,
            props: Default::default(),
            children,
        }
    }

    /// A root with `notes` notes of 30 blocks each, the last of each with two children, and
    /// a detached block with a child. With `repeat`, the second child of each last block and
    /// the detached child have the ID `dup`.
    fn snapshot(notes: usize, repeat: bool) -> PageSnapshot {
        let note = |n: usize| {
            let mut blocks: Vec<_> = (0..30)
                .map(|i| node(&format!("b{n}-{i}"), vec![]))
                .collect();
            let second = if repeat {
                "dup".into()
            } else {
                format!("d{n}")
            };
            blocks[29].children = vec![node(&format!("c{n}-0"), vec![]), node(&second, vec![])];
            node(&format!("note{n}"), blocks)
        };
        let lost_child = if repeat { "dup" } else { "lost-0" };
        PageSnapshot {
            doc_id: "page".into(),
            root: Some(node("page", (0..notes).map(note).collect())),
            detached: vec![node("lost", vec![node(lost_child, vec![])])],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    fn walk_first<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<&'a BlockNode> {
        snapshot
            .root
            .iter()
            .chain(snapshot.detached.iter())
            .flat_map(BlockNode::walk)
            .find(|node| node.id == id)
    }

    fn assert_matches_walk(name: &str, snapshot: &PageSnapshot) {
        // The first two rounds cover the first lookup and the built index.
        for round in 0..2 {
            for id in [
                "page", "note0", "b0-0", "b0-29", "b1-3", "b1-29", "c1-0", "d2", "dup", "lost",
                "lost-0", "new", "",
            ] {
                assert_eq!(
                    snapshot.block(id).map(std::ptr::from_ref),
                    walk_first(snapshot, id).map(std::ptr::from_ref),
                    "{name} round {round} {id}"
                );
            }
        }
    }

    #[test]
    fn block_lookups_match_the_first_walk_match_before_and_after_tree_changes() {
        type Change = fn(&mut PageSnapshot);
        let changes: [(&str, usize, bool, Change); 7] = [
            ("short", 1, false, |_| {}),
            ("long", 3, false, |_| {}),
            ("repeated id", 3, true, |s| {
                let notes = &mut s.root.as_mut().unwrap().children;
                let moved = notes[1].children.remove(3);
                notes[0].children.insert(0, moved);
            }),
            ("moved block", 3, false, |s| {
                let notes = &mut s.root.as_mut().unwrap().children;
                let moved = notes[1].children.remove(3);
                notes[0].children.insert(0, moved);
            }),
            ("removed note", 3, false, |s| {
                s.root.as_mut().unwrap().children.remove(0);
            }),
            ("added block", 3, false, |s| {
                s.root.as_mut().unwrap().children[2].children[5]
                    .children
                    .push(node("new", vec![]));
            }),
            ("dropped root", 3, false, |s| s.root = None),
        ];
        for (name, notes, repeat, change) in changes {
            let mut snapshot = snapshot(notes, repeat);
            assert_matches_walk(name, &snapshot);
            let indexed = snapshot
                .lookup
                .index
                .get()
                .is_some_and(|index| !index.ids.is_empty());
            assert_eq!(indexed, notes > 1 && !repeat, "{name}");
            change(&mut snapshot);
            assert_matches_walk(&format!("{name} changed"), &snapshot);
            let copy = snapshot.clone();
            assert!(copy.lookup.index.get().is_none(), "{name}");
            assert_matches_walk(&format!("{name} cloned"), &copy);
        }
    }

    #[test]
    fn root_block_mut_finds_the_first_block_under_the_root_only() {
        let mut snapshot = snapshot(3, false);
        for _ in 0..2 {
            snapshot.block("b2-3");
        }
        for (id, found) in [
            ("b2-3", true),
            ("c0-0", true),
            ("lost", false),
            ("new", false),
        ] {
            let want = snapshot
                .root
                .iter()
                .flat_map(BlockNode::walk)
                .find(|node| node.id == id)
                .map(std::ptr::from_ref);
            let got = snapshot
                .root_block_mut(id)
                .map(|node| std::ptr::from_ref(&*node));
            assert_eq!(got.is_some(), found, "{id}");
            assert_eq!(got, want, "{id}");
        }
        assert_eq!(snapshot.clone(), snapshot, "equality ignores the index");
    }
}

use std::collections::{HashMap, hash_map::Entry};

use super::{BlockNode, MAX_BLOCK_DEPTH, PageSnapshot};

pub(super) const TOP_ROOT: u32 = u32::MAX;
pub(super) const TOP_DETACHED: u32 = u32::MAX - 1;
pub(super) const DEAD: u32 = u32::MAX - 2;

#[derive(Debug)]
pub(super) enum PathSteps {
    Inline([usize; 4], usize),
    Heap(Vec<usize>),
}

impl PathSteps {
    pub(super) fn as_slice(&self) -> &[usize] {
        match self {
            Self::Inline(buf, len) => &buf[..*len],
            Self::Heap(steps) => steps,
        }
    }

    fn from_slice(steps: &[usize]) -> Self {
        if steps.len() <= 4 {
            let mut buf = [0; 4];
            buf[..steps.len()].copy_from_slice(steps);
            Self::Inline(buf, steps.len())
        } else {
            Self::Heap(steps.to_vec())
        }
    }
}

#[derive(Debug)]
pub(super) enum NodePath {
    Root(PathSteps),
    Detached(usize, PathSteps),
}

impl NodePath {
    pub(super) fn depth(&self) -> usize {
        match self {
            Self::Root(steps) | Self::Detached(_, steps) => steps.as_slice().len(),
        }
    }

    pub(super) fn parent(&self) -> Option<Self> {
        match self {
            Self::Root(steps) => Some(Self::Root(PathSteps::from_slice(
                steps.as_slice().split_last()?.1,
            ))),
            Self::Detached(idx, steps) => Some(Self::Detached(
                *idx,
                PathSteps::from_slice(steps.as_slice().split_last()?.1),
            )),
        }
    }
}

/// One parent index and child slot per block. A move keeps all descendant indices.
#[derive(Default)]
pub(super) struct AssembledPaths {
    nodes: Vec<(u32, u32)>,
    ids: HashMap<Box<str>, u32>,
    live_len: usize,
}

impl AssembledPaths {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        if capacity >= DEAD as usize {
            return Self::default();
        }
        Self {
            nodes: Vec::with_capacity(capacity),
            ids: HashMap::with_capacity(capacity),
            live_len: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn len(&self) -> usize {
        self.live_len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn contains_key(&self, id: &str) -> bool {
        self.ids.contains_key(id)
    }

    pub(super) fn register(&mut self, id: String, parent: u32, slot: u32) -> Option<u32> {
        if self.nodes.len() >= DEAD as usize || parent == DEAD {
            self.clear();
            return None;
        }
        let idx = self.nodes.len() as u32;
        let Entry::Vacant(entry) = self.ids.entry(id.into_boxed_str()) else {
            self.clear();
            return None;
        };
        entry.insert(idx);
        self.nodes.push((parent, slot));
        self.live_len += 1;
        Some(idx)
    }

    fn walk_to_top(&self, id: &str, mut step: impl FnMut(usize)) -> Option<(u32, usize)> {
        let mut position = *self.ids.get(id)?;
        for depth in 0..=MAX_BLOCK_DEPTH {
            let &(parent, slot) = self.nodes.get(position as usize)?;
            match parent {
                TOP_ROOT | TOP_DETACHED => return Some((parent, slot as usize)),
                DEAD => return None,
                _ if depth < MAX_BLOCK_DEPTH => step(slot as usize),
                _ => return None,
            }
            position = parent;
        }
        None
    }

    pub(super) fn get(&self, id: &str) -> Option<NodePath> {
        let mut steps = PathSteps::Inline([0; 4], 0);
        let (top, idx) = self.walk_to_top(id, |slot| match &mut steps {
            PathSteps::Inline(buf, len) if *len < buf.len() => {
                buf[*len] = slot;
                *len += 1;
            }
            PathSteps::Inline(buf, _) => {
                let mut spill = Vec::with_capacity(8);
                spill.extend_from_slice(buf);
                spill.push(slot);
                steps = PathSteps::Heap(spill);
            }
            PathSteps::Heap(spill) => spill.push(slot),
        })?;
        match &mut steps {
            PathSteps::Inline(buf, len) => buf[..*len].reverse(),
            PathSteps::Heap(spill) => spill.reverse(),
        }
        if top == TOP_ROOT {
            Some(NodePath::Root(steps))
        } else {
            Some(NodePath::Detached(idx, steps))
        }
    }

    pub(super) fn is_in_root(&self, id: &str) -> bool {
        matches!(self.walk_to_top(id, |_| {}), Some((TOP_ROOT, _)))
    }

    pub(super) fn child_slot_of(&self, child: &str, parent: &str) -> Option<usize> {
        let child_idx = *self.ids.get(child)?;
        let parent_idx = *self.ids.get(parent)?;
        let &(actual, slot) = self.nodes.get(child_idx as usize)?;
        (actual == parent_idx).then_some(slot as usize)
    }

    fn prefer_sibling_slice(&self, span: usize) -> bool {
        span < self.nodes.len() / 32
    }

    fn update_sibling_slot(
        &mut self,
        id: &str,
        parent: u32,
        old_slot: u32,
        new_slot: u32,
    ) -> Option<()> {
        let node = self.nodes.get_mut(*self.ids.get(id)? as usize)?;
        if *node != (parent, old_slot) {
            return None;
        }
        node.1 = new_slot;
        Some(())
    }

    pub(super) fn insert_children<'a>(
        &mut self,
        parent: &str,
        first: usize,
        siblings: &[String],
        ids: impl ExactSizeIterator<Item = &'a str>,
    ) {
        let Some(&parent_idx) = self.ids.get(parent) else {
            return self.clear();
        };
        let add = ids.len();
        let Some(old_len) = siblings.len().checked_sub(add) else {
            return self.clear();
        };
        if add > DEAD as usize - self.nodes.len() || first > old_len || old_len > self.live_len {
            return self.clear();
        }
        if add > self.nodes.capacity() - self.nodes.len() {
            self.nodes.reserve_exact(add.max(64));
        }
        let suffix = &siblings[first + add..];
        let first = first as u32;
        let count = add as u32;
        if self.prefer_sibling_slice(suffix.len()) {
            for (slot, id) in (first..).zip(suffix) {
                if self
                    .update_sibling_slot(id, parent_idx, slot, slot + count)
                    .is_none()
                {
                    return self.clear();
                }
            }
        } else if !suffix.is_empty() {
            for (parent, slot) in &mut self.nodes {
                if *parent == parent_idx && *slot >= first {
                    *slot += count;
                }
            }
        }
        for (slot, id) in (first..).zip(ids) {
            if self.register(id.to_owned(), parent_idx, slot).is_none() {
                return;
            }
        }
    }

    pub(super) fn remove_children<'a>(
        &mut self,
        parent: &str,
        first: usize,
        siblings: &[String],
        ids: impl ExactSizeIterator<Item = &'a str>,
        snapshot: &PageSnapshot,
    ) {
        let Some(&parent_idx) = self.ids.get(parent) else {
            return self.clear();
        };
        let count = ids.len();
        let Some(end) = first.checked_add(count).filter(|end| {
            first <= siblings.len()
                && *end <= self.live_len
                && siblings.len() <= self.live_len - count
        }) else {
            return self.clear();
        };
        for (slot, id) in (first..).zip(ids) {
            let Some(idx) = self.ids.remove(id) else {
                return self.clear();
            };
            let Some(node) = self.nodes.get_mut(idx as usize) else {
                return self.clear();
            };
            if *node != (parent_idx, slot as u32) {
                return self.clear();
            }
            *node = (DEAD, 0);
            self.live_len -= 1;
        }
        if self.nodes.len() - self.live_len > self.live_len / 4 {
            self.rebuild_from_snapshot(snapshot);
        } else if self.prefer_sibling_slice(siblings.len() - first) {
            for (slot, id) in (first as u32..).zip(&siblings[first..]) {
                if self
                    .update_sibling_slot(id, parent_idx, slot + count as u32, slot)
                    .is_none()
                {
                    return self.clear();
                }
            }
        } else if first < siblings.len() {
            let (end, count) = (end as u32, count as u32);
            for (parent, slot) in &mut self.nodes {
                if *parent == parent_idx && *slot >= end {
                    *slot -= count;
                }
            }
        }
    }

    fn rebuild_from_snapshot(&mut self, snapshot: &PageSnapshot) {
        fn visit(
            paths: &mut AssembledPaths,
            node: &BlockNode,
            parent: u32,
            slot: usize,
            depth: usize,
        ) -> Option<()> {
            if depth > MAX_BLOCK_DEPTH {
                return None;
            }
            let idx = paths.register(node.id.clone(), parent, u32::try_from(slot).ok()?)?;
            for (slot, child) in node.children.iter().enumerate() {
                visit(paths, child, idx, slot, depth + 1)?;
            }
            Some(())
        }

        let expected = self.live_len;
        self.clear();
        *self = Self::with_capacity(expected);
        if snapshot
            .root
            .as_ref()
            .is_some_and(|root| visit(self, root, TOP_ROOT, 0, 0).is_none())
        {
            return self.clear();
        }
        for (slot, root) in snapshot.detached.iter().enumerate() {
            if visit(self, root, TOP_DETACHED, slot, 0).is_none() {
                return self.clear();
            }
        }
        if self.live_len != expected {
            self.clear();
        }
    }

    pub(super) fn reparent(
        &mut self,
        moved: &str,
        old_parent: &str,
        new_parent: &str,
        from: usize,
        to: usize,
        siblings: &[String],
    ) {
        let (Some(&moved_idx), Some(&old), Some(&new)) = (
            self.ids.get(moved),
            self.ids.get(old_parent),
            self.ids.get(new_parent),
        ) else {
            return self.clear();
        };
        if from >= self.live_len
            || to >= self.live_len
            || self.nodes.get(moved_idx as usize) != Some(&(old, from as u32))
        {
            return self.clear();
        }
        let (from, to) = (from as u32, to as u32);
        if old == new {
            let lo = from.min(to);
            let hi = from.max(to);
            if self.prefer_sibling_slice((hi - lo + 1) as usize) {
                let Some(shifted) = siblings.get(lo as usize..=hi as usize) else {
                    return self.clear();
                };
                if shifted[(to - lo) as usize] != moved {
                    return self.clear();
                }
                for (slot, id) in (lo..=hi).zip(shifted) {
                    let previous = if slot == to {
                        from
                    } else if from < to {
                        slot + 1
                    } else {
                        slot - 1
                    };
                    if self.update_sibling_slot(id, old, previous, slot).is_none() {
                        return self.clear();
                    }
                }
                return;
            }
            for (parent, slot) in &mut self.nodes {
                if *parent == old && *slot >= lo && *slot <= hi && *slot != from {
                    *slot = if from < to { *slot - 1 } else { *slot + 1 };
                }
            }
        } else {
            for (parent, slot) in &mut self.nodes {
                if *parent == old && *slot > from {
                    *slot -= 1;
                } else if *parent == new && *slot >= to {
                    *slot += 1;
                }
            }
        }
        self.nodes[moved_idx as usize] = (new, to);
    }

    #[cfg(test)]
    pub(super) fn slot_count(&self) -> usize {
        self.nodes.len()
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, Option<NodePath>)> {
        self.ids.keys().map(|id| (id.as_ref(), self.get(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_path(paths: &AssembledPaths, id: &str, detached: Option<usize>, slots: &[usize]) {
        let actual = paths
            .get(id)
            .unwrap_or_else(|| panic!("missing path for {id}"));
        let (top, steps) = match actual {
            NodePath::Root(steps) => (None, steps),
            NodePath::Detached(top, steps) => (Some(top), steps),
        };
        assert_eq!(top, detached, "{id}");
        assert_eq!(steps.as_slice(), slots, "{id}");
        assert_eq!(paths.is_in_root(id), detached.is_none(), "{id}");
    }

    #[test]
    fn reparent_updates_full_paths_for_both_parents_and_all_descendants() {
        let mut paths = AssembledPaths::with_capacity(12);
        let root = paths.register("root".into(), TOP_ROOT, 0).unwrap();
        let a = paths.register("a".into(), root, 0).unwrap();
        let b = paths.register("b".into(), root, 1).unwrap();
        let moved = paths.register("moved".into(), a, 1).unwrap();
        paths.register("before".into(), a, 0).unwrap();
        paths.register("after".into(), a, 2).unwrap();
        paths.register("other".into(), b, 0).unwrap();
        let one = paths.register("one".into(), moved, 0).unwrap();
        let two = paths.register("two".into(), one, 0).unwrap();
        let three = paths.register("three".into(), two, 0).unwrap();
        paths.register("four".into(), three, 0).unwrap();
        paths.register("five".into(), three, 1).unwrap();

        for (old, new, from, to, a_children, b_children) in [
            (
                "a",
                "a",
                1,
                0,
                &["moved", "before", "after"][..],
                &["other"][..],
            ),
            (
                "a",
                "a",
                0,
                2,
                &["before", "after", "moved"][..],
                &["other"][..],
            ),
            (
                "a",
                "b",
                2,
                0,
                &["before", "after"][..],
                &["moved", "other"][..],
            ),
            (
                "b",
                "a",
                0,
                1,
                &["before", "moved", "after"][..],
                &["other"][..],
            ),
        ] {
            paths.reparent("moved", old, new, from, to, &[]);
            check_path(&paths, "root", None, &[]);
            for (index, (parent, siblings)) in [("a", a_children), ("b", b_children)]
                .into_iter()
                .enumerate()
            {
                check_path(&paths, parent, None, &[index]);
                for (slot, id) in siblings.iter().enumerate() {
                    check_path(&paths, id, None, &[index, slot]);
                    assert_eq!(paths.child_slot_of(id, parent), Some(slot));
                    if *id == "moved" {
                        for (descendant, suffix) in [
                            ("one", &[0][..]),
                            ("two", &[0, 0][..]),
                            ("three", &[0, 0, 0][..]),
                            ("four", &[0, 0, 0, 0][..]),
                            ("five", &[0, 0, 0, 1][..]),
                        ] {
                            let steps = [&[index, slot][..], suffix].concat();
                            check_path(&paths, descendant, None, &steps);
                        }
                    }
                }
            }
            assert_eq!(paths.len(), 12);
            assert_eq!(paths.nodes[one as usize], (moved, 0));
            assert_eq!(paths.nodes[two as usize], (one, 0));
            assert_eq!(paths.nodes[three as usize], (two, 0));
        }
    }

    #[test]
    fn depth_cycles_and_slot_boundaries_fail_closed() {
        let mut paths = AssembledPaths::default();
        assert!(paths.is_empty());
        let top = paths.register("top".into(), TOP_DETACHED, 1).unwrap();
        let mut parent = top;
        for depth in 1..=MAX_BLOCK_DEPTH {
            parent = paths.register(depth.to_string(), parent, 0).unwrap();
        }
        check_path(
            &paths,
            &MAX_BLOCK_DEPTH.to_string(),
            Some(1),
            &[0; MAX_BLOCK_DEPTH],
        );
        let too_deep = paths.register("too-deep".into(), parent, 0).unwrap();
        assert!(paths.get("too-deep").is_none());
        paths.nodes[top as usize] = (too_deep, 0);
        assert!(paths.get("top").is_none());
        assert!(!paths.is_in_root("top"));

        paths.insert_children("top", usize::MAX, &[], std::iter::once("overflow"));
        assert!(paths.is_empty());
        assert!(paths.ids.is_empty() && paths.nodes.is_empty());
        assert_eq!(
            AssembledPaths::with_capacity(DEAD as usize)
                .nodes
                .capacity(),
            0
        );
    }

    #[test]
    fn sibling_slices_update_near_tail_paths_and_clear_on_slot_mismatch() {
        let mut paths = AssembledPaths::with_capacity(1024);
        let root = paths.register("root".into(), TOP_ROOT, 0).unwrap();
        let mut siblings: Vec<_> = (0..1023).map(|slot| slot.to_string()).collect();
        for (slot, id) in siblings.iter().enumerate() {
            paths.register(id.clone(), root, slot as u32).unwrap();
        }
        assert!(paths.prefer_sibling_slice(31));
        assert!(!paths.prefer_sibling_slice(32));
        assert!(!paths.prefer_sibling_slice(512));

        siblings.insert(1010, "inserted".into());
        paths.insert_children("root", 1010, &siblings, std::iter::once("inserted"));
        let moved = siblings.remove(1015);
        siblings.insert(1011, moved.clone());
        paths.reparent(&moved, "root", "root", 1015, 1011, &siblings);
        siblings.remove(1010);
        let snapshot = crate::session::PageDocSession::new("empty", 1)
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        paths.remove_children(
            "root",
            1010,
            &siblings,
            std::iter::once("inserted"),
            &snapshot,
        );

        for (slot, id) in siblings.iter().enumerate() {
            check_path(&paths, id, None, &[slot]);
        }
        assert!(!paths.contains_key("inserted"));

        siblings.insert(1010, "invalid".into());
        siblings.swap(1012, 1013);
        paths.insert_children("root", 1010, &siblings, std::iter::once("invalid"));
        assert!(paths.is_empty());
        assert!(paths.ids.is_empty() && paths.nodes.is_empty());
    }

    #[test]
    fn first_insert_reserves_small_slack_for_a_ten_thousand_node_arena() {
        const SIZE: usize = 10_000;
        for count in [1, 50] {
            let mut paths = AssembledPaths::with_capacity(SIZE);
            let root = paths.register("root".into(), TOP_ROOT, 0).unwrap();
            for slot in 0..SIZE - 1 {
                paths.register(slot.to_string(), root, slot as u32).unwrap();
            }
            assert_eq!(paths.nodes.capacity(), SIZE);
            let inserted: Vec<_> = (0..count).map(|slot| format!("new-{slot}")).collect();
            let mut siblings: Vec<String> = (0..SIZE - 1).map(|slot| slot.to_string()).collect();
            siblings.splice(SIZE / 2..SIZE / 2, inserted.iter().cloned());
            paths.insert_children(
                "root",
                SIZE / 2,
                &siblings,
                inserted.iter().map(String::as_str),
            );
            assert_eq!(paths.nodes.capacity(), SIZE + 64);
            assert_eq!(paths.len(), SIZE + count);
            for slot in 0..SIZE - 1 {
                let expected = slot + if slot >= SIZE / 2 { count } else { 0 };
                check_path(&paths, &slot.to_string(), None, &[expected]);
            }
            for (offset, id) in inserted.iter().enumerate() {
                check_path(&paths, id, None, &[SIZE / 2 + offset]);
            }
        }
    }
}

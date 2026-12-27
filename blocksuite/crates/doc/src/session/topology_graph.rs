use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use crate::{DocError, DocResult};

use super::ChildGraph;

#[cfg_attr(test, derive(Clone, Debug))]
pub(super) struct Node {
    pub(super) id: Arc<str>,
    /// `Some(parent)` for a child of one parent, or `None` when unreferenced or multi-parent.
    pub(super) parent: Option<Arc<str>>,
    /// Boxed so childless leaves keep `Node` at 48 B. Always `None` when empty.
    #[allow(clippy::box_collection)]
    pub(super) children: Option<Box<Vec<Arc<str>>>>,
    pub(super) present: bool,
    pub(super) referenced: bool,
    seen_gen: u32,
}

impl Node {
    pub(super) fn new(
        id: Arc<str>,
        parent: Option<Arc<str>>,
        present: bool,
        referenced: bool,
    ) -> Self {
        Self {
            id,
            parent,
            children: None,
            present,
            referenced,
            seen_gen: 0,
        }
    }

    fn record_parent(&mut self, parent: Arc<str>) -> bool {
        if self.referenced {
            self.parent = None;
            return false;
        }
        self.parent = Some(parent);
        self.referenced = true;
        true
    }

    pub(super) fn children_slice(&self) -> &[Arc<str>] {
        self.children.as_deref().map_or(&[], Vec::as_slice)
    }

    fn children_mut(&mut self) -> &mut Vec<Arc<str>> {
        self.children.get_or_insert_with(|| Box::new(Vec::new()))
    }

    fn edit_children<R>(&mut self, f: impl FnOnce(&mut Vec<Arc<str>>) -> R) -> Option<R> {
        let out = f(self.children.as_deref_mut()?);
        if self.children.as_deref().is_some_and(Vec::is_empty) {
            self.children = None;
        }
        Some(out)
    }
}

/// Wire `raw_children` under `parent_arc`, reusing interned `Arc<str>` ids in `nodes`.
/// When `DEDUP` is true, skips duplicate child ids within this parent and non-string items.
pub(super) fn wire_parent_children<'a, const DEDUP: bool>(
    nodes: &mut HashMap<Arc<str>, Node>,
    parent_arc: &Arc<str>,
    raw_children: impl ExactSizeIterator<Item = Option<&'a str>>,
    indexed: bool,
    allow_multi: bool,
    dedup_gen: u32,
) -> (bool, bool, bool) {
    let mut all_unique = true;
    let mut had_dups = false;
    let mut irregular = false;
    let mut dangling_seen: Option<HashSet<&'a str>> = None;
    let mut child_arcs = Vec::with_capacity(raw_children.len());
    for item in raw_children {
        let Some(child) = item else {
            irregular = true;
            continue;
        };
        let child_arc = if let Some(node) = nodes.get_mut(child) {
            if DEDUP {
                if node.seen_gen == dedup_gen {
                    had_dups = true;
                    continue;
                }
                node.seen_gen = dedup_gen;
            }
            if indexed && !node.record_parent(Arc::clone(parent_arc)) {
                all_unique = false;
                if !allow_multi {
                    return (false, had_dups, irregular);
                }
            }
            Arc::clone(&node.id)
        } else {
            if DEDUP && !indexed && !dangling_seen.get_or_insert_default().insert(child) {
                had_dups = true;
                continue;
            }
            let id: Arc<str> = Arc::from(child);
            if indexed {
                let mut node =
                    Node::new(Arc::clone(&id), Some(Arc::clone(parent_arc)), false, true);
                if DEDUP {
                    node.seen_gen = dedup_gen;
                }
                nodes.insert(Arc::clone(&id), node);
            }
            id
        };
        child_arcs.push(child_arc);
    }
    if let Some(parent_node) = nodes.get_mut(parent_arc) {
        parent_node.children = (!child_arcs.is_empty()).then(|| Box::new(child_arcs));
    }
    (all_unique, had_dups, irregular)
}

/// The unique child lists of all blocks. A top-level compound edit keeps one for the
/// structural commands in it, so that the commands read the block tree once.
#[cfg_attr(test, derive(Clone, Debug, PartialEq))]
pub(super) struct TxChildGraph {
    pub(super) nodes: HashMap<Arc<str>, Node>,
    pub(super) block_count: usize,
    pub(super) dup_parents: BTreeSet<String>,
    pub(super) indexed: bool,
    pub(super) has_multi_parent: bool,
    /// A child list holds a value that is not a block id.
    pub(super) irregular: bool,
}

impl TxChildGraph {
    pub(super) fn block_count(&self) -> usize {
        self.block_count
    }

    pub(super) fn contains_block(&self, id: &str) -> bool {
        self.nodes.get(id).is_some_and(|n| n.present)
    }

    pub(super) fn children(&self, id: &str) -> Option<&[Arc<str>]> {
        self.nodes
            .get(id)
            .filter(|n| n.present)
            .map(Node::children_slice)
    }

    pub(super) fn child_slot(&self, parent: &str, child: &str) -> DocResult<u64> {
        self.children(parent)
            .and_then(|v| v.iter().position(|id| id.as_ref() == child))
            .map(|i| i as u64)
            .ok_or_else(|| DocError::InvalidState(format!("{child} is not a child of {parent}")))
    }

    pub(super) fn into_child_graph(self) -> ChildGraph {
        self.nodes
            .into_iter()
            .filter(|(_, n)| n.present)
            .map(|(id, n)| (id, n.children.map_or_else(Vec::new, |v| *v)))
            .collect()
    }

    pub(super) fn had_dups(&self, id: &str) -> bool {
        self.dup_parents.contains(id)
    }

    pub(super) fn single_parent_index(&self) -> bool {
        self.indexed && !self.has_multi_parent
    }

    pub(super) fn is_clean_single_parent(&self) -> bool {
        self.single_parent_index() && !self.irregular && self.dup_parents.is_empty()
    }

    pub(super) fn is_referenced(&self, id: &str) -> bool {
        self.nodes.get(id).is_some_and(|n| n.referenced)
    }

    /// The first parent in id order that lists `id`, and the slot of `id` in it.
    pub(super) fn parent_slot(&self, id: &str) -> DocResult<(&str, u64)> {
        let slot_in = |p: &str| self.children(p)?.iter().position(|c| c.as_ref() == id);
        let found = match self.nodes.get(id) {
            None if self.indexed => None,
            Some(node) if self.indexed && !node.referenced => None,
            Some(node) if self.indexed && node.parent.is_some() => node
                .parent
                .as_ref()
                .and_then(|p| slot_in(p).map(|slot| (p.as_ref(), slot))),
            _ => self
                .nodes
                .iter()
                .filter(|(_, node)| node.present)
                .filter_map(|(p, node)| {
                    node.children_slice()
                        .iter()
                        .position(|c| c.as_ref() == id)
                        .map(|slot| (p.as_ref(), slot))
                })
                .min_by_key(|(p, _)| *p),
        };
        found
            .map(|(p, slot)| (p, slot as u64))
            .ok_or_else(|| DocError::InvalidState(format!("block {id} has no parent")))
    }

    /// `true` when `id` is `root` or a descendant of `root`.
    pub(super) fn is_descendant(&self, root: &str, id: &str) -> bool {
        if !self.single_parent_index() {
            return self.reach(None, vec![root]).contains(id);
        }
        // With one parent for each block, the parent chain of `id` is the only path to it.
        let mut current = id;
        for _ in 0..=self.nodes.len() {
            if current == root {
                return true;
            }
            match self.nodes.get(current).and_then(|n| n.parent.as_ref()) {
                Some(parent) => current = parent,
                None => return false,
            }
        }
        false
    }

    /// The blocks that removing child `slot` of `parent` (the block `root`) leaves without a
    /// path from a remaining block: `root` and its descendants minus the subtrees that another
    /// parent still lists.
    pub(super) fn removed_subtree(
        &self,
        parent: &str,
        slot: usize,
        root: &str,
    ) -> BTreeSet<String> {
        let candidates = self.reach(Some((parent, slot)), vec![root]);
        let lists = |c: &str, p: &str| !candidates.contains(p) && (p != parent || c != root);
        let external: Vec<&str> = if self.single_parent_index() {
            candidates
                .iter()
                .filter(|c| {
                    matches!(
                        self.nodes.get(c.as_str()).and_then(|n| n.parent.as_ref()),
                        Some(p) if lists(c, p)
                    )
                })
                .map(String::as_str)
                .collect()
        } else {
            let mut external = Vec::new();
            for (id, node) in self
                .nodes
                .iter()
                .filter(|(id, node)| node.present && !candidates.contains(id.as_ref()))
            {
                for (i, c) in node.children_slice().iter().enumerate() {
                    if (id.as_ref() != parent || i != slot) && candidates.contains(c.as_ref()) {
                        external.push(c.as_ref());
                    }
                }
            }
            external
        };
        if external.is_empty() {
            return candidates;
        }
        let retained = self.reach(Some((parent, slot)), external);
        candidates.difference(&retained).cloned().collect()
    }

    /// The blocks reachable from `pending`, optionally skipping child `slot` of `parent`.
    fn reach<'a>(
        &'a self,
        skip: Option<(&str, usize)>,
        mut pending: Vec<&'a str>,
    ) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if found.insert(id.to_owned())
                && let Some(children) = self.children(id)
            {
                for (i, c) in children.iter().enumerate() {
                    if skip != Some((id, i)) {
                        pending.push(c);
                    }
                }
            }
        }
        found
    }

    fn present_node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.get_mut(id).filter(|node| node.present)
    }

    fn intern_id(&self, id: &str) -> Arc<str> {
        self.nodes
            .get(id)
            .map(|node| Arc::clone(&node.id))
            .unwrap_or_else(|| Arc::from(id))
    }

    fn set_parent(&mut self, ids: &[Arc<str>], parent: &str) {
        if ids.is_empty() {
            return;
        }
        let parent = self.intern_id(parent);
        for id in ids {
            if let Some(node) = self.nodes.get_mut(id.as_ref()) {
                node.parent = Some(Arc::clone(&parent));
                node.referenced = true;
            } else {
                let node = Node::new(Arc::clone(id), Some(Arc::clone(&parent)), false, true);
                self.nodes.insert(Arc::clone(id), node);
            }
        }
    }

    /// Move `id` from child `slot` of `old` to child `new_slot` of `new`, as `array_remove`
    /// and then `array_insert` do.
    pub(super) fn move_child(
        &mut self,
        id: &str,
        old: &str,
        slot: usize,
        new: &str,
        new_slot: usize,
    ) -> bool {
        let Some(moved) = self
            .present_node_mut(old)
            .filter(|n| {
                n.children_slice()
                    .get(slot)
                    .is_some_and(|c| c.as_ref() == id)
            })
            .and_then(|n| n.edit_children(|list| list.remove(slot)))
        else {
            return false;
        };
        let Some(new_node) = self
            .present_node_mut(new)
            .filter(|n| new_slot <= n.children_slice().len())
        else {
            return false;
        };
        let new_parent = Arc::clone(&new_node.id);
        new_node.children_mut().insert(new_slot, moved);
        if old != new {
            let Some(child_node) = self.nodes.get_mut(id).filter(|n| n.referenced) else {
                return false;
            };
            child_node.parent = Some(new_parent);
        }
        self.dup_parents.remove(old);
        self.dup_parents.remove(new);
        true
    }

    /// Move the children of `from` after the first `keep` to the end of `to`.
    pub(super) fn move_tail(&mut self, from: &str, keep: usize, to: &str) -> bool {
        let Some(from_node) = self
            .present_node_mut(from)
            .filter(|n| keep <= n.children_slice().len())
        else {
            return false;
        };
        let tail = from_node
            .edit_children(|list| {
                if keep < list.len() {
                    list.split_off(keep)
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default();
        self.set_parent(&tail, to);
        let Some(to_node) = self.present_node_mut(to) else {
            return false;
        };
        if !tail.is_empty() {
            to_node.children_mut().extend(tail);
        }
        true
    }

    /// Remove child `slot` of `parent` and the blocks `removed`.
    pub(super) fn remove_subtree(
        &mut self,
        parent: &str,
        slot: usize,
        removed: &BTreeSet<String>,
    ) -> bool {
        let Some(parent_node) = self
            .present_node_mut(parent)
            .filter(|n| slot < n.children_slice().len())
        else {
            return false;
        };
        parent_node.edit_children(|list| list.remove(slot));
        self.drop_removed(parent, removed.iter().map(String::as_str));
        true
    }

    /// Remove childless `ids` from contiguous slots of `parent` starting at `slot`.
    pub(super) fn remove_contiguous_leaves(
        &mut self,
        parent: &str,
        slot: usize,
        ids: &[String],
    ) -> bool {
        let Some(end) = slot.checked_add(ids.len()) else {
            return false;
        };
        let Some(parent_node) = self.present_node_mut(parent).filter(|n| {
            n.children_slice()
                .get(slot..end)
                .is_some_and(|slice| slice.iter().zip(ids).all(|(a, b)| a.as_ref() == b.as_str()))
        }) else {
            return false;
        };
        if !ids.is_empty() {
            parent_node.edit_children(|list| {
                list.drain(slot..end);
            });
        }
        self.drop_removed(parent, ids.iter().map(String::as_str));
        true
    }

    fn drop_removed<'a>(&mut self, parent: &str, ids: impl IntoIterator<Item = &'a str>) {
        self.dup_parents.remove(parent);
        for id in ids {
            if self.nodes.remove(id).is_some_and(|n| n.present) {
                self.block_count -= 1;
            }
            self.dup_parents.remove(id);
        }
    }

    /// Remove the block `old` at child `slot` of `parent` and give its children to `new` when
    /// `to_new`, or else to `parent` at the same slot.
    pub(super) fn replace_block(
        &mut self,
        parent: &str,
        (slot, old): (usize, &str),
        new: &str,
        (children, to_new): (&[String], bool),
    ) -> bool {
        if !self
            .children(parent)
            .is_some_and(|c| c.get(slot).is_some_and(|c| c.as_ref() == old))
        {
            return false;
        }
        let interned: Vec<Arc<str>> = children.iter().map(|c| self.intern_id(c)).collect();
        let Some(parent_node) = self.present_node_mut(parent) else {
            return false;
        };
        parent_node.edit_children(|list| {
            list.splice(
                slot..=slot,
                if to_new { &[][..] } else { &interned[..] }.iter().cloned(),
            );
        });
        if self.nodes.remove(old).is_some_and(|n| n.present) {
            self.block_count -= 1;
        }
        self.dup_parents.remove(old);
        self.set_parent(&interned, if to_new { new } else { parent });
        if to_new {
            let Some(new_node) = self.present_node_mut(new) else {
                return false;
            };
            if !interned.is_empty() {
                new_node.children_mut().extend(interned);
            }
        }
        true
    }

    /// Add the new childless block `id`, listed by `parent` at `index` or at the end.
    pub(super) fn add_block(&mut self, id: &str, parent: Option<&str>, index: Option<u64>) -> bool {
        if self.nodes.contains_key(id) {
            return false;
        }
        let id_arc: Arc<str> = Arc::from(id);
        let parent_arc = if let Some(p) = parent {
            let Some(parent_node) = self.present_node_mut(p) else {
                return false;
            };
            let parent_arc = Arc::clone(&parent_node.id);
            let len = parent_node.children_slice().len();
            match index.map(|i| i as usize) {
                Some(i) if i <= len => parent_node.children_mut().insert(i, Arc::clone(&id_arc)),
                Some(_) => return false,
                None => parent_node.children_mut().push(Arc::clone(&id_arc)),
            }
            if index.is_some() {
                self.dup_parents.remove(p);
            }
            Some(parent_arc)
        } else {
            None
        };
        let mut node = Node::new(Arc::clone(&id_arc), parent_arc, true, false);
        node.referenced = node.parent.is_some();
        self.nodes.insert(id_arc, node);
        self.block_count += 1;
        true
    }
}

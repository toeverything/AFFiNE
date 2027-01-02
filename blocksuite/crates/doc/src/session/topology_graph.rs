use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, OnceLock},
};

use crate::{DocError, DocResult};

use super::{
    ChildGraph,
    topology::{MIN_TABLE_CAP, hash_id, table_cap_for},
};

const NO_PARENT: u32 = u32::MAX;
const EMPTY: u32 = u32::MAX;
const TOMBSTONE: u32 = u32::MAX - 1;
const MAX_SLOTS: usize = (u32::MAX - 2) as usize;
const SLOTS_SLACK: usize = 64;

const FLAG_PRESENT: u32 = 1 << 31;
const FLAG_REFERENCED: u32 = 1 << 30;
const FLAG_DUP_PARENT: u32 = 1 << 29;
const FLAGS_MASK: u32 = FLAG_PRESENT | FLAG_REFERENCED | FLAG_DUP_PARENT;
const CHILDREN_MASK: u32 = !FLAGS_MASK;
const NO_CHILDREN: u32 = CHILDREN_MASK;

fn empty_id_arc() -> Arc<str> {
    static EMPTY_ID: OnceLock<Arc<str>> = OnceLock::new();
    Arc::clone(EMPTY_ID.get_or_init(|| Arc::from("")))
}

#[cfg_attr(test, derive(Clone, Debug))]
pub(super) struct NodeSlot {
    pub(super) id: Arc<str>,
    /// Parent slot index for a single-parent child, or `NO_PARENT` when unreferenced or multi-parent.
    pub(super) parent: u32,
    /// High 3 bits hold flags, and low 29 bits hold the `children_lists` index or `NO_CHILDREN`.
    meta: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<NodeSlot>() == 24);

impl NodeSlot {
    fn new(id: Arc<str>, parent: u32, flags: u32) -> Self {
        Self {
            id,
            parent,
            meta: (flags & FLAGS_MASK) | NO_CHILDREN,
        }
    }

    pub(super) fn is_present(&self) -> bool {
        self.meta & FLAG_PRESENT != 0
    }

    pub(super) fn is_referenced(&self) -> bool {
        self.meta & FLAG_REFERENCED != 0
    }

    pub(super) fn is_live(&self) -> bool {
        self.meta & (FLAG_PRESENT | FLAG_REFERENCED) != 0
    }

    pub(super) fn has_dup_parent(&self) -> bool {
        self.meta & FLAG_DUP_PARENT != 0
    }

    fn children_idx(&self) -> Option<usize> {
        let idx = self.meta & CHILDREN_MASK;
        (idx != NO_CHILDREN).then_some(idx as usize)
    }

    fn set_children_idx(&mut self, idx: u32) {
        debug_assert!(idx <= NO_CHILDREN);
        self.meta = (self.meta & FLAGS_MASK) | (idx & CHILDREN_MASK);
    }

    fn record_parent(&mut self, parent: u32) -> bool {
        if self.is_referenced() {
            self.parent = NO_PARENT;
            return false;
        }
        self.parent = parent;
        self.meta |= FLAG_REFERENCED;
        true
    }
}

/// The unique child lists of all blocks. A top-level compound edit keeps one for the
/// structural commands in it, so that the commands read the block tree once.
#[cfg_attr(test, derive(Clone, Debug))]
pub(super) struct TxChildGraph {
    slots: Vec<NodeSlot>,
    table: Vec<u32>,
    children_lists: Vec<Vec<Arc<str>>>,
    free_slots: Vec<u32>,
    free_children: Vec<u32>,
    live_slots: usize,
    tombstones: usize,
    pub(super) block_count: usize,
    dup_count: usize,
    pub(super) indexed: bool,
    pub(super) has_multi_parent: bool,
    /// A child list holds a value that is not a block id.
    pub(super) irregular: bool,
}

impl TxChildGraph {
    pub(super) fn with_capacity(capacity: usize, indexed: bool) -> Self {
        Self {
            slots: Vec::with_capacity(if capacity == 0 {
                0
            } else {
                capacity.saturating_add(SLOTS_SLACK)
            }),
            table: vec![EMPTY; table_cap_for(capacity)],
            children_lists: Vec::new(),
            free_slots: Vec::new(),
            free_children: Vec::new(),
            live_slots: 0,
            tombstones: 0,
            block_count: 0,
            dup_count: 0,
            indexed,
            has_multi_parent: false,
            irregular: false,
        }
    }

    fn insert_slot_inner(&mut self, id: Arc<str>, parent: u32, flags: u32, check_dup: bool) -> u32 {
        if self.table.is_empty()
            || (self.live_slots + self.tombstones + 1) * 4 >= self.table.len() * 3
        {
            let needed = table_cap_for(self.live_slots + 1);
            let cap = if self.tombstones > self.table.len() / 4 && needed <= self.table.len() {
                self.table.len()
            } else {
                needed
                    .max(self.table.len().saturating_mul(2))
                    .max(MIN_TABLE_CAP)
            };
            self.rehash_table(cap);
        }
        let mask = self.table.len() - 1;
        let mut pos = (hash_id(&id) as usize) & mask;
        let mut first_tomb: Option<usize> = None;
        loop {
            let entry = self.table[pos];
            if entry == EMPTY || (!check_dup && entry == TOMBSTONE) {
                let target = first_tomb.unwrap_or(pos);
                let slot = NodeSlot::new(id, parent, flags);
                let idx = if let Some(reused) = self.free_slots.pop() {
                    self.slots[reused as usize] = slot;
                    reused
                } else {
                    debug_assert!(self.slots.len() < MAX_SLOTS);
                    let i = self.slots.len() as u32;
                    self.slots.push(slot);
                    i
                };
                if self.table[target] == TOMBSTONE {
                    self.tombstones -= 1;
                }
                self.table[target] = idx;
                self.live_slots += 1;
                if flags & FLAG_PRESENT != 0 {
                    self.block_count += 1;
                }
                return idx;
            }
            if entry == TOMBSTONE {
                first_tomb.get_or_insert(pos);
            } else if check_dup && self.slots[entry as usize].id.as_ref() == id.as_ref() {
                let node = &mut self.slots[entry as usize];
                if flags & FLAG_PRESENT != 0 && !node.is_present() {
                    node.meta |= FLAG_PRESENT;
                    self.block_count += 1;
                }
                return entry;
            }
            pos = (pos + 1) & mask;
        }
    }

    pub(super) fn insert_present_block(&mut self, id: Arc<str>) -> u32 {
        self.insert_slot_inner(id, NO_PARENT, FLAG_PRESENT, true)
    }

    fn rehash_table(&mut self, new_cap: usize) {
        let mut new_table = vec![EMPTY; new_cap];
        let mask = new_cap - 1;
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.is_live() {
                continue;
            }
            let mut pos = (hash_id(&slot.id) as usize) & mask;
            while new_table[pos] != EMPTY {
                pos = (pos + 1) & mask;
            }
            new_table[pos] = idx as u32;
        }
        self.table = new_table;
        self.tombstones = 0;
    }

    #[inline]
    fn find_table_pos(&self, id: &str) -> Option<(usize, u32)> {
        if self.table.is_empty() {
            return None;
        }
        let mask = self.table.len() - 1;
        let mut pos = (hash_id(id) as usize) & mask;
        loop {
            let entry = self.table[pos];
            if entry == EMPTY {
                return None;
            }
            if entry != TOMBSTONE && self.slots[entry as usize].id.as_ref() == id {
                return Some((pos, entry));
            }
            pos = (pos + 1) & mask;
        }
    }

    #[inline]
    pub(super) fn get_slot(&self, id: &str) -> Option<u32> {
        self.find_table_pos(id).map(|(_, idx)| idx)
    }

    #[inline]
    fn slot_children(&self, slot_idx: u32) -> &[Arc<str>] {
        self.slots[slot_idx as usize]
            .children_idx()
            .map_or(&[], |c| self.children_lists[c].as_slice())
    }

    fn children_mut(&mut self, slot_idx: u32) -> &mut Vec<Arc<str>> {
        let c_idx = if let Some(existing) = self.slots[slot_idx as usize].children_idx() {
            existing
        } else if let Some(reused) = self.free_children.pop() {
            self.slots[slot_idx as usize].set_children_idx(reused);
            reused as usize
        } else {
            let idx = self.children_lists.len();
            debug_assert!(idx < NO_CHILDREN as usize);
            self.children_lists.push(Vec::new());
            self.slots[slot_idx as usize].set_children_idx(idx as u32);
            idx
        };
        &mut self.children_lists[c_idx]
    }

    fn edit_children<R>(
        &mut self,
        slot_idx: u32,
        f: impl FnOnce(&mut Vec<Arc<str>>) -> R,
    ) -> Option<R> {
        let c_idx = self.slots[slot_idx as usize].children_idx()?;
        let out = f(&mut self.children_lists[c_idx]);
        if self.children_lists[c_idx].is_empty() {
            self.children_lists[c_idx] = Vec::new();
            self.free_children.push(c_idx as u32);
            self.slots[slot_idx as usize].set_children_idx(NO_CHILDREN);
        }
        Some(out)
    }

    fn remove_slot(&mut self, id: &str) -> bool {
        let Some((pos, slot_idx)) = self.find_table_pos(id) else {
            return false;
        };
        self.table[pos] = TOMBSTONE;
        self.live_slots -= 1;
        self.tombstones += 1;

        let slot = &mut self.slots[slot_idx as usize];
        let old_c_idx = slot.children_idx();
        let was_present = slot.is_present();
        if slot.has_dup_parent() {
            self.dup_count -= 1;
        }
        if was_present {
            self.block_count -= 1;
        }
        slot.id = empty_id_arc();
        slot.parent = NO_PARENT;
        slot.meta = NO_CHILDREN;
        self.free_slots.push(slot_idx);

        if let Some(c_idx) = old_c_idx {
            let children = std::mem::take(&mut self.children_lists[c_idx]);
            self.free_children.push(c_idx as u32);
            for child in &children {
                if let Some(child_slot) = self.get_slot(child)
                    && self.slots[child_slot as usize].parent == slot_idx
                {
                    self.slots[child_slot as usize].parent = NO_PARENT;
                }
            }
        }
        if self.tombstones > self.table.len() / 4 {
            let cap = table_cap_for(self.live_slots).max(MIN_TABLE_CAP);
            self.rehash_table(cap);
        }
        was_present
    }

    pub(super) fn mark_dup_parent(&mut self, slot: u32) {
        let node = &mut self.slots[slot as usize];
        if node.is_live() && !node.has_dup_parent() {
            node.meta |= FLAG_DUP_PARENT;
            self.dup_count += 1;
        }
    }

    pub(super) fn clear_dup_parent(&mut self, id: &str) {
        if let Some(slot) = self.get_slot(id) {
            self.clear_dup_parent_slot(slot);
        }
    }

    fn clear_dup_parent_slot(&mut self, slot: u32) {
        let node = &mut self.slots[slot as usize];
        if node.has_dup_parent() {
            node.meta &= !FLAG_DUP_PARENT;
            self.dup_count -= 1;
        }
    }

    pub(super) fn dup_parents_set(&self) -> BTreeSet<String> {
        if self.dup_count == 0 {
            return BTreeSet::new();
        }
        self.slots
            .iter()
            .filter(|s| s.is_live() && s.has_dup_parent())
            .map(|s| s.id.as_ref().to_owned())
            .collect()
    }

    /// Wire `raw_children` under `parent_slot`, reusing interned `Arc<str>` ids in `self`.
    /// When `DEDUP` is true, skips duplicate child ids within this parent and non-string items.
    pub(super) fn wire_parent_children<'a, const DEDUP: bool>(
        &mut self,
        parent_slot: u32,
        raw_children: impl ExactSizeIterator<Item = Option<&'a str>>,
        allow_multi: bool,
        seen_gen: &mut Vec<u32>,
        dedup_gen: u32,
    ) -> (bool, bool, bool) {
        let (mut all_unique, mut had_dups, mut irregular) = (true, false, false);
        let mut dangling_seen: Option<HashSet<&'a str>> = None;
        let mut child_arcs = Vec::with_capacity(raw_children.len());
        let indexed = self.indexed;
        let mut mark_seen = |pos: usize, slots_len: usize| -> bool {
            if pos >= seen_gen.len() {
                seen_gen.resize(slots_len, 0);
            }
            if seen_gen[pos] == dedup_gen {
                return false;
            }
            seen_gen[pos] = dedup_gen;
            true
        };
        for item in raw_children {
            let Some(child) = item else {
                irregular = true;
                continue;
            };
            let child_arc = if let Some(child_idx) = self.get_slot(child) {
                if DEDUP && !mark_seen(child_idx as usize, self.slots.len()) {
                    had_dups = true;
                    continue;
                }
                let node = &mut self.slots[child_idx as usize];
                if indexed && !node.record_parent(parent_slot) {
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
                    let pos = self.insert_slot_inner(
                        Arc::clone(&id),
                        parent_slot,
                        FLAG_REFERENCED,
                        false,
                    ) as usize;
                    if DEDUP {
                        mark_seen(pos, self.slots.len());
                    }
                }
                id
            };
            child_arcs.push(child_arc);
        }
        if !child_arcs.is_empty() {
            *self.children_mut(parent_slot) = child_arcs;
        }
        if had_dups {
            self.mark_dup_parent(parent_slot);
        }
        (all_unique, had_dups, irregular)
    }

    pub(super) fn block_count(&self) -> usize {
        self.block_count
    }

    pub(super) fn contains_block(&self, id: &str) -> bool {
        self.present_slot(id).is_some()
    }

    pub(super) fn children(&self, id: &str) -> Option<&[Arc<str>]> {
        self.present_slot(id).map(|idx| self.slot_children(idx))
    }

    pub(super) fn child_slot(&self, parent: &str, child: &str) -> DocResult<u64> {
        self.children(parent)
            .and_then(|v| v.iter().position(|id| id.as_ref() == child))
            .map(|i| i as u64)
            .ok_or_else(|| DocError::InvalidState(format!("{child} is not a child of {parent}")))
    }

    pub(super) fn into_child_graph(mut self) -> ChildGraph {
        let mut out = ChildGraph::with_capacity(self.block_count);
        for slot in self.slots {
            if slot.is_present() {
                let children = slot
                    .children_idx()
                    .map_or_else(Vec::new, |c| std::mem::take(&mut self.children_lists[c]));
                out.insert(slot.id, children);
            }
        }
        out
    }

    pub(super) fn had_dups(&self, id: &str) -> bool {
        self.get_slot(id)
            .is_some_and(|idx| self.slots[idx as usize].has_dup_parent())
    }

    pub(super) fn single_parent_index(&self) -> bool {
        self.indexed && !self.has_multi_parent
    }

    pub(super) fn is_clean_single_parent(&self) -> bool {
        self.single_parent_index() && !self.irregular && self.dup_count == 0
    }

    pub(super) fn is_referenced(&self, id: &str) -> bool {
        self.get_slot(id)
            .is_some_and(|idx| self.slots[idx as usize].is_referenced())
    }

    /// The first parent in id order that lists `id`, and the slot of `id` in it.
    pub(super) fn parent_slot(&self, id: &str) -> DocResult<(&str, u64)> {
        let slot_in = |p_idx: u32| {
            let p = self.slots.get(p_idx as usize).filter(|p| p.is_present())?;
            let pos = self
                .slot_children(p_idx)
                .iter()
                .position(|c| c.as_ref() == id)?;
            Some((p.id.as_ref(), pos))
        };
        let found = match self.get_slot(id).map(|idx| &self.slots[idx as usize]) {
            None if self.indexed => None,
            Some(node) if self.indexed && !node.is_referenced() => None,
            Some(node) if self.indexed && node.parent != NO_PARENT => slot_in(node.parent),
            _ => self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, n)| n.is_present())
                .filter_map(|(i, n)| {
                    self.slot_children(i as u32)
                        .iter()
                        .position(|c| c.as_ref() == id)
                        .map(|s| (n.id.as_ref(), s))
                })
                .min_by_key(|(p, _)| *p),
        };
        found
            .map(|(p, s)| (p, s as u64))
            .ok_or_else(|| DocError::InvalidState(format!("block {id} has no parent")))
    }

    /// `true` when `id` is `root` or a descendant of `root`.
    pub(super) fn is_descendant(&self, root: &str, id: &str) -> bool {
        if !self.single_parent_index() {
            return self.reach(None, vec![root]).contains(id);
        }
        if id == root {
            return true;
        }
        let (Some(root_idx), Some(mut cur_idx)) = (self.get_slot(root), self.get_slot(id)) else {
            return false;
        };
        for _ in 0..=self.live_slots {
            if cur_idx == root_idx {
                return true;
            }
            let parent = self.slots[cur_idx as usize].parent;
            if parent == NO_PARENT {
                return false;
            }
            cur_idx = parent;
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
                    self.get_slot(c.as_str()).is_some_and(|idx| {
                        let p = self.slots[idx as usize].parent;
                        p != NO_PARENT && lists(c, self.slots[p as usize].id.as_ref())
                    })
                })
                .map(String::as_str)
                .collect()
        } else {
            let mut external = Vec::new();
            for (idx, node) in self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, n)| n.is_present() && !candidates.contains(n.id.as_ref()))
            {
                for (i, c) in self.slot_children(idx as u32).iter().enumerate() {
                    if (node.id.as_ref() != parent || i != slot) && candidates.contains(c.as_ref())
                    {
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

    fn present_slot(&self, id: &str) -> Option<u32> {
        self.get_slot(id)
            .filter(|&idx| self.slots[idx as usize].is_present())
    }

    fn intern_id(&self, id: &str) -> Arc<str> {
        self.get_slot(id)
            .map(|idx| Arc::clone(&self.slots[idx as usize].id))
            .unwrap_or_else(|| Arc::from(id))
    }

    fn set_parent(&mut self, ids: &[Arc<str>], parent_slot: u32) {
        for id in ids {
            if let Some(idx) = self.get_slot(id.as_ref()) {
                let node = &mut self.slots[idx as usize];
                node.parent = parent_slot;
                node.meta |= FLAG_REFERENCED;
            } else {
                self.insert_slot_inner(Arc::clone(id), parent_slot, FLAG_REFERENCED, false);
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
        let Some(old_idx) = self.present_slot(old).filter(|&i| {
            self.slot_children(i)
                .get(slot)
                .is_some_and(|c| c.as_ref() == id)
        }) else {
            return false;
        };
        let Some(moved) = self.edit_children(old_idx, |l| l.remove(slot)) else {
            return false;
        };
        let Some(new_idx) = self
            .present_slot(new)
            .filter(|&i| new_slot <= self.slot_children(i).len())
        else {
            return false;
        };
        self.children_mut(new_idx).insert(new_slot, moved);
        if old_idx != new_idx {
            let Some(c_idx) = self
                .get_slot(id)
                .filter(|&i| self.slots[i as usize].is_referenced())
            else {
                return false;
            };
            self.slots[c_idx as usize].parent = new_idx;
        }
        self.clear_dup_parent_slot(old_idx);
        self.clear_dup_parent_slot(new_idx);
        true
    }

    /// Move the children of `from` after the first `keep` to the end of `to`.
    pub(super) fn move_tail(&mut self, from: &str, keep: usize, to: &str) -> bool {
        let Some(from_idx) = self
            .present_slot(from)
            .filter(|&i| keep <= self.slot_children(i).len())
        else {
            return false;
        };
        let tail = self
            .edit_children(from_idx, |l| {
                if keep < l.len() {
                    l.split_off(keep)
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default();
        let Some(to_idx) = self.present_slot(to) else {
            return false;
        };
        self.set_parent(&tail, to_idx);
        if !tail.is_empty() {
            self.children_mut(to_idx).extend(tail);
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
        let Some(p_idx) = self
            .present_slot(parent)
            .filter(|&i| slot < self.slot_children(i).len())
        else {
            return false;
        };
        self.edit_children(p_idx, |l| l.remove(slot));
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
        let Some(p_idx) = self.present_slot(parent).filter(|&i| {
            self.slot_children(i)
                .get(slot..end)
                .is_some_and(|s| s.iter().zip(ids).all(|(a, b)| a.as_ref() == b.as_str()))
        }) else {
            return false;
        };
        if !ids.is_empty() {
            self.edit_children(p_idx, |l| {
                l.drain(slot..end);
            });
        }
        self.drop_removed(parent, ids.iter().map(String::as_str));
        true
    }

    fn drop_removed<'a>(&mut self, parent: &str, ids: impl IntoIterator<Item = &'a str>) {
        self.clear_dup_parent(parent);
        for id in ids {
            self.remove_slot(id);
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
        let Some(p_idx) = self.present_slot(parent).filter(|&i| {
            self.slot_children(i)
                .get(slot)
                .is_some_and(|c| c.as_ref() == old)
        }) else {
            return false;
        };
        let interned: Vec<Arc<str>> = children.iter().map(|c| self.intern_id(c)).collect();
        self.edit_children(p_idx, |l| {
            l.splice(
                slot..=slot,
                if to_new { &[][..] } else { &interned[..] }.iter().cloned(),
            );
        });
        self.remove_slot(old);
        let Some(dest) = self.present_slot(if to_new { new } else { parent }) else {
            return false;
        };
        self.set_parent(&interned, dest);
        if to_new && !interned.is_empty() {
            self.children_mut(dest).extend(interned);
        }
        true
    }

    /// Add the new childless block `id`, listed by `parent` at `index` or at the end.
    pub(super) fn add_block(&mut self, id: &str, parent: Option<&str>, index: Option<u64>) -> bool {
        if self.get_slot(id).is_some() {
            return false;
        }
        let id_arc: Arc<str> = Arc::from(id);
        let mut parent_idx = NO_PARENT;
        if let Some(p) = parent {
            let Some(p_idx) = self.present_slot(p) else {
                return false;
            };
            let len = self.slot_children(p_idx).len();
            match index.map(|i| i as usize) {
                Some(i) if i <= len => {
                    self.children_mut(p_idx).insert(i, Arc::clone(&id_arc));
                    self.clear_dup_parent_slot(p_idx);
                }
                Some(_) => return false,
                None => self.children_mut(p_idx).push(Arc::clone(&id_arc)),
            }
            parent_idx = p_idx;
        }
        let flags = FLAG_PRESENT
            | if parent_idx != NO_PARENT {
                FLAG_REFERENCED
            } else {
                0
            };
        self.insert_slot_inner(id_arc, parent_idx, flags, false);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl PartialEq for TxChildGraph {
        fn eq(&self, other: &Self) -> bool {
            if self.block_count != other.block_count
                || self.live_slots != other.live_slots
                || self.dup_count != other.dup_count
                || self.indexed != other.indexed
                || self.has_multi_parent != other.has_multi_parent
                || self.irregular != other.irregular
            {
                return false;
            }
            self.slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.is_live())
                .all(|(idx, s)| {
                    let Some(oi) = other.get_slot(&s.id) else {
                        return false;
                    };
                    let o = &other.slots[oi as usize];
                    let p_self =
                        (s.parent != NO_PARENT).then(|| self.slots[s.parent as usize].id.as_ref());
                    let p_other =
                        (o.parent != NO_PARENT).then(|| other.slots[o.parent as usize].id.as_ref());
                    (s.meta & FLAGS_MASK) == (o.meta & FLAGS_MASK)
                        && p_self == p_other
                        && self.slot_children(idx as u32) == other.slot_children(oi)
                })
        }
    }

    impl TxChildGraph {
        pub(in super::super) fn live_slots_iter(&self) -> impl Iterator<Item = &NodeSlot> {
            self.slots.iter().filter(|s| s.is_live())
        }

        pub(in super::super) fn slot_children_of(&self, id: &str) -> &[Arc<str>] {
            self.get_slot(id).map_or(&[], |idx| self.slot_children(idx))
        }

        pub(in super::super) fn parent_slot_index(&self, id: &str) -> Option<u32> {
            let p = self.slots[self.get_slot(id)? as usize].parent;
            (p != NO_PARENT).then_some(p)
        }

        pub(in super::super) fn slot_by_id(&self, id: &str) -> Option<&NodeSlot> {
            self.get_slot(id).map(|idx| &self.slots[idx as usize])
        }

        pub(in super::super) fn slot_by_index(&self, idx: u32) -> &NodeSlot {
            &self.slots[idx as usize]
        }

        pub(in super::super) fn tombstones(&self) -> usize {
            self.tombstones
        }

        pub(in super::super) fn table_len(&self) -> usize {
            self.table.len()
        }

        pub(in super::super) fn dup_count(&self) -> usize {
            self.dup_count
        }
    }
}

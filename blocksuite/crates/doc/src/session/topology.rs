use std::{
    collections::{BTreeSet, HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};

use y_octo::{Any, SessionReadValue, TypeTarget};

use crate::{DocError, DocResult, read::SnapshotReadCache};

use super::{ChildGraph, PageDocSession, block_target, children_target, descendants};
#[cfg(test)]
use super::{blocks::CHILD_SCANS, child_values};

/// The most dirty blocks that a graph from the snapshot cache reads from the document.
const MAX_PARTIAL_DIRTY_BLOCKS: usize = 64;

/// The unique child lists of all blocks. A top-level compound edit keeps one for the
/// structural commands in it, so that the commands read the block tree once.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct TxChildGraph {
    graph: ChildGraph,
    dup_parents: BTreeSet<String>,
    /// `Some(parent)` for a child of one parent, `None` for a child of more than one.
    /// Empty when the graph has no parent index.
    parent_of: HashMap<String, Option<Arc<str>>>,
    indexed: bool,
    has_multi_parent: bool,
    /// A child list holds a value that is not a block id.
    irregular: bool,
}

impl TxChildGraph {
    pub(super) fn graph(&self) -> &ChildGraph {
        &self.graph
    }

    pub(super) fn children(&self, id: &str) -> Option<&[String]> {
        self.graph.get(id).map(Vec::as_slice)
    }

    pub(super) fn had_dups(&self, id: &str) -> bool {
        self.dup_parents.contains(id)
    }

    fn single_parent_index(&self) -> bool {
        self.indexed && !self.has_multi_parent
    }

    pub(super) fn is_clean_single_parent(&self) -> bool {
        self.single_parent_index() && !self.irregular && self.dup_parents.is_empty()
    }

    pub(super) fn is_referenced(&self, id: &str) -> bool {
        self.parent_of.contains_key(id)
    }

    /// The first parent in id order that lists `id`, and the slot of `id` in it.
    pub(super) fn parent_slot(&self, id: &str) -> DocResult<(&str, u64)> {
        let slot_in = |p: &str| self.graph.get(p)?.iter().position(|c| c == id);
        let found = match self.parent_of.get(id) {
            None if self.indexed => None,
            Some(Some(p)) if self.indexed => slot_in(p).map(|slot| (p.as_ref(), slot)),
            _ => self
                .graph
                .keys()
                .find_map(|p| slot_in(p).map(|slot| (p.as_str(), slot))),
        };
        found
            .map(|(p, slot)| (p, slot as u64))
            .ok_or_else(|| DocError::InvalidState(format!("block {id} has no parent")))
    }

    /// `true` when `id` is `root` or a descendant of `root`.
    pub(super) fn is_descendant(&self, root: &str, id: &str) -> bool {
        if !self.single_parent_index() {
            return descendants(&self.graph, [root.to_owned()]).contains(id);
        }
        // With one parent for each block, the parent chain of `id` is the only path to it.
        let mut current = id;
        for _ in 0..=self.parent_of.len() {
            if current == root {
                return true;
            }
            match self.parent_of.get(current) {
                Some(Some(parent)) => current = parent,
                _ => return false,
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
        let candidates = self.reach_without(parent, slot, vec![root]);
        let lists = |c: &str, p: &str| !candidates.contains(p) && (p != parent || c != root);
        let external: Vec<&str> = if self.single_parent_index() {
            candidates
                .iter()
                .filter(|c| matches!(self.parent_of.get(c.as_str()), Some(Some(p)) if lists(c, p)))
                .map(String::as_str)
                .collect()
        } else {
            let mut external = Vec::new();
            for (id, children) in self
                .graph
                .iter()
                .filter(|(id, _)| !candidates.contains(*id))
            {
                for (i, c) in children.iter().enumerate() {
                    if (id != parent || i != slot) && candidates.contains(c) {
                        external.push(c.as_str());
                    }
                }
            }
            external
        };
        if external.is_empty() {
            return candidates;
        }
        let retained = self.reach_without(parent, slot, external);
        candidates.difference(&retained).cloned().collect()
    }

    /// The blocks reachable from `pending` without the edge to child `slot` of `parent`.
    fn reach_without<'a>(
        &'a self,
        parent: &str,
        slot: usize,
        mut pending: Vec<&'a str>,
    ) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if found.insert(id.to_owned())
                && let Some(children) = self.graph.get(id)
            {
                for (i, c) in children.iter().enumerate() {
                    if id != parent || i != slot {
                        pending.push(c);
                    }
                }
            }
        }
        found
    }

    fn list_mut(&mut self, id: &str) -> Option<&mut Vec<String>> {
        self.graph.get_mut(id)
    }

    fn parent_id(&self, parent: &str) -> Arc<str> {
        self.graph
            .get(parent)
            .into_iter()
            .flatten()
            .find_map(|id| {
                self.parent_of
                    .get(id)
                    .and_then(Option::as_ref)
                    .filter(|existing| existing.as_ref() == parent)
            })
            .cloned()
            .unwrap_or_else(|| Arc::from(parent))
    }

    fn set_parent(&mut self, ids: &[String], parent: &str) {
        if ids.is_empty() {
            return;
        }
        let parent = self.parent_id(parent);
        for id in ids {
            self.parent_of.insert(id.clone(), Some(Arc::clone(&parent)));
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
        let Some(list) = self
            .list_mut(old)
            .filter(|c| c.get(slot).is_some_and(|c| c == id))
        else {
            return false;
        };
        list.remove(slot);
        let Some(list) = self.list_mut(new).filter(|c| new_slot <= c.len()) else {
            return false;
        };
        list.insert(new_slot, id.to_owned());
        if old != new {
            let parent = self.parent_id(new);
            let Some(entry) = self.parent_of.get_mut(id) else {
                return false;
            };
            *entry = Some(parent);
        }
        self.dup_parents.remove(old);
        self.dup_parents.remove(new);
        true
    }

    /// Move the children of `from` after the first `keep` to the end of `to`.
    pub(super) fn move_tail(&mut self, from: &str, keep: usize, to: &str) -> bool {
        let Some(tail) = self
            .list_mut(from)
            .filter(|c| keep <= c.len())
            .map(|c| c.split_off(keep))
        else {
            return false;
        };
        self.set_parent(&tail, to);
        let Some(list) = self.list_mut(to) else {
            return false;
        };
        list.extend(tail);
        true
    }

    /// Remove child `slot` of `parent` and the blocks `removed`.
    pub(super) fn remove_subtree(
        &mut self,
        parent: &str,
        slot: usize,
        removed: &BTreeSet<String>,
    ) -> bool {
        let Some(list) = self.list_mut(parent).filter(|c| slot < c.len()) else {
            return false;
        };
        list.remove(slot);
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
        let Some(list) = slot.checked_add(ids.len()).and_then(|end| {
            self.list_mut(parent)
                .filter(|c| c.get(slot..end) == Some(ids))
        }) else {
            return false;
        };
        list.drain(slot..slot + ids.len());
        self.drop_removed(parent, ids.iter().map(String::as_str));
        true
    }

    fn drop_removed<'a>(&mut self, parent: &str, ids: impl IntoIterator<Item = &'a str>) {
        self.dup_parents.remove(parent);
        for id in ids {
            self.graph.remove(id);
            self.parent_of.remove(id);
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
        let Some(list) = self
            .list_mut(parent)
            .filter(|c| c.get(slot).is_some_and(|c| c == old))
        else {
            return false;
        };
        list.splice(
            slot..=slot,
            if to_new { &[][..] } else { children }.iter().cloned(),
        );
        self.graph.remove(old);
        self.parent_of.remove(old);
        self.dup_parents.remove(old);
        self.set_parent(children, if to_new { new } else { parent });
        if to_new {
            let Some(list) = self.list_mut(new) else {
                return false;
            };
            list.extend_from_slice(children);
        }
        true
    }

    /// Add the new childless block `id`, listed by `parent` at `index` or at the end.
    pub(super) fn add_block(&mut self, id: &str, parent: Option<&str>, index: Option<u64>) -> bool {
        if self.parent_of.contains_key(id) || self.graph.contains_key(id) {
            return false;
        }
        if let Some(p) = parent {
            let Some(list) = self.list_mut(p) else {
                return false;
            };
            match index.map(|i| i as usize) {
                Some(i) if i <= list.len() => list.insert(i, id.to_owned()),
                Some(_) => return false,
                None => list.push(id.to_owned()),
            }
            let parent = self.parent_id(p);
            self.parent_of.insert(id.to_owned(), Some(parent));
            if index.is_some() {
                self.dup_parents.remove(p);
            }
        }
        self.graph.insert(id.to_owned(), Vec::new());
        true
    }
}

impl PageDocSession {
    pub(super) fn unique_children_with_dups(
        &self,
        block_id: &str,
    ) -> DocResult<(Vec<String>, bool)> {
        let (children, had_dups, _) = self.scan_children(block_id)?;
        Ok((children, had_dups))
    }

    /// The unique child ids of `block_id`, whether some repeat, and whether the list holds a
    /// value that is not a block id.
    pub(super) fn scan_children(&self, block_id: &str) -> DocResult<(Vec<String>, bool, bool)> {
        self.scan_children_at(block_id, block_target(block_id))
    }

    fn scan_children_at(
        &self,
        block_id: &str,
        target: TypeTarget,
    ) -> DocResult<(Vec<String>, bool, bool)> {
        #[cfg(test)]
        CHILD_SCANS.with(|count| count.set(count.get() + 1));
        let children_val = self
            .session
            .get_map_value(&target, "sys:children")
            .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;
        let Some(SessionReadValue::Array(arr_id)) = children_val else {
            return Ok((Vec::new(), false, false));
        };
        let mut raw = self.session.read_array(&TypeTarget::Identity(arr_id))?;
        if raw.is_empty() {
            return Ok((Vec::new(), false, false));
        }
        if raw.len() == 1 {
            return match raw.pop() {
                Some(SessionReadValue::Any(Any::String(id))) => Ok((vec![id], false, false)),
                _ => Ok((Vec::new(), false, true)),
            };
        }
        let clean = {
            let mut seen = HashSet::with_capacity(raw.len());
            raw.iter().all(|item| {
                matches!(item, SessionReadValue::Any(Any::String(id)) if seen.insert(id.as_str()))
            })
        };
        let mut out = Vec::with_capacity(raw.len());
        if clean {
            out.extend(raw.into_iter().filter_map(|item| match item {
                SessionReadValue::Any(Any::String(id)) => Some(id),
                _ => None,
            }));
            return Ok((out, false, false));
        }

        let mut seen = HashSet::with_capacity(raw.len());
        let mut had_dups = false;
        let mut irregular = false;
        for item in raw {
            if let SessionReadValue::Any(Any::String(s)) = item {
                if seen.insert(s.clone()) {
                    out.push(s);
                } else {
                    had_dups = true;
                }
            } else {
                irregular = true;
            }
        }
        Ok((out, had_dups, irregular))
    }

    pub(super) fn unique_children(&self, block_id: &str) -> DocResult<Vec<String>> {
        Ok(self.unique_children_with_dups(block_id)?.0)
    }

    pub(super) fn dedup_children_in_tx(&mut self, parent_id: &str) -> DocResult<()> {
        let target = children_target(parent_id);
        let items = self.session.read_array(&target)?;
        let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
        let mut dup_slots: Vec<u64> = Vec::new();
        for (idx, item) in items.into_iter().enumerate() {
            if let SessionReadValue::Any(Any::String(s)) = item
                && !seen.insert(s)
            {
                dup_slots.push(idx as u64);
            }
        }
        for slot in dup_slots.into_iter().rev() {
            self.session.array_remove(&target, slot, 1)?;
        }
        self.update_tx_child_graph(|g| {
            g.dup_parents.remove(parent_id);
            true
        });
        Ok(())
    }

    pub(super) fn child_graph_with_dups(&self) -> DocResult<(ChildGraph, BTreeSet<String>)> {
        let graph = self.build_child_graph(false)?;
        Ok((graph.graph, graph.dup_parents))
    }

    pub(super) fn child_graph(&self) -> DocResult<ChildGraph> {
        Ok(self.child_graph_with_dups()?.0)
    }

    pub(super) fn build_child_graph(&self, indexed: bool) -> DocResult<TxChildGraph> {
        if indexed
            && self.session.tx_depth() == 0
            && !self.had_failed_remote_apply
            && !self.had_raw_inner_mut
            && let Ok(cache) = self.snapshot_cache.try_borrow()
            && let Some(graph) = self.child_graph_from_snapshot(&cache)?
        {
            return Ok(graph);
        }

        let blocks = self.session.read_map(&self.blocks_target)?;
        let mut entries = Vec::with_capacity(blocks.len());
        let mut g = TxChildGraph {
            graph: ChildGraph::new(),
            dup_parents: BTreeSet::new(),
            parent_of: if indexed {
                HashMap::with_capacity(blocks.len())
            } else {
                HashMap::new()
            },
            indexed,
            has_multi_parent: false,
            irregular: false,
        };
        for (id, value) in blocks {
            let target = match value {
                SessionReadValue::Map(block) => TypeTarget::Identity(block),
                _ => block_target(&id),
            };
            let (children, had_dups, irregular) = self.scan_children_at(&id, target)?;
            g.irregular |= irregular;
            if had_dups {
                g.dup_parents.insert(id.clone());
            }
            if indexed && !children.is_empty() {
                let parent: Arc<str> = Arc::from(id.as_str());
                for child in &children {
                    match g.parent_of.entry(child.clone()) {
                        Entry::Vacant(e) => {
                            e.insert(Some(Arc::clone(&parent)));
                        }
                        Entry::Occupied(mut e) => {
                            e.insert(None);
                            g.has_multi_parent = true;
                        }
                    }
                }
            }
            entries.push((id, children));
        }
        g.graph = ChildGraph::from_iter(entries);
        Ok(g)
    }

    /// The graph from the cached blocks and a scan of each dirty block. `None` when the full
    /// scan must decide: a value is not a block or a block id, or a child id repeats.
    fn child_graph_from_snapshot(
        &self,
        cache: &SnapshotReadCache,
    ) -> DocResult<Option<TxChildGraph>> {
        let Some((leaves, dirty_blocks)) = cache.partial_topology_leaves(MAX_PARTIAL_DIRTY_BLOCKS)
        else {
            return Ok(None);
        };
        let capacity = leaves.len() + dirty_blocks.len();
        let mut parent_of = HashMap::with_capacity(capacity);
        let mut entries = Vec::with_capacity(capacity);
        let mut add_unique = |id: &String, children: Vec<String>| {
            if !children.is_empty() {
                let parent: Arc<str> = Arc::from(id.as_str());
                for child in &children {
                    let Entry::Vacant(entry) = parent_of.entry(child.clone()) else {
                        return false;
                    };
                    entry.insert(Some(Arc::clone(&parent)));
                }
            }
            entries.push((id.clone(), children));
            true
        };
        for (id, leaf) in leaves {
            if leaf.irregular_children || !add_unique(id, leaf.children.clone()) {
                return Ok(None);
            }
        }
        for id in dirty_blocks {
            if leaves.contains_key(id) {
                return Ok(None);
            }
            let block = match self.session.get_map_value(&self.blocks_target, id)? {
                None => continue,
                Some(SessionReadValue::Map(block)) => block,
                Some(_) => return Ok(None),
            };
            let (children, had_dups, irregular) =
                self.scan_children_at(id, TypeTarget::Identity(block))?;
            if had_dups || irregular || !add_unique(id, children) {
                return Ok(None);
            }
        }
        Ok(Some(TxChildGraph {
            graph: ChildGraph::from_iter(entries),
            dup_parents: BTreeSet::new(),
            parent_of,
            indexed: true,
            has_multi_parent: false,
            irregular: false,
        }))
    }

    /// Run `f` on the child graph. Inside a top-level compound edit, `keep` builds the graph
    /// once and keeps it for the next structural commands, which update it in place. A graph
    /// with a block under more than one parent, or with a value that is not a block id, is
    /// never kept.
    pub(super) fn with_child_graph<R>(
        &self,
        keep: bool,
        f: impl FnOnce(&TxChildGraph) -> DocResult<R>,
    ) -> DocResult<R> {
        let active = self.in_compound_graph_scope.get() && self.session.tx_depth() > 0;
        let graph = match self.tx_child_graph.take() {
            Some(graph) => graph,
            None => self.build_child_graph(active && keep)?,
        };
        let result = f(&graph);
        if active && graph.single_parent_index() && !graph.irregular {
            self.tx_child_graph.replace(Some(graph));
        }
        result
    }

    /// Apply `f` to the kept child graph. The graph is dropped when `f` returns `false`.
    pub(super) fn update_tx_child_graph(&self, f: impl FnOnce(&mut TxChildGraph) -> bool) {
        if let Some(mut graph) = self.tx_child_graph.take()
            && f(&mut graph)
        {
            self.tx_child_graph.replace(Some(graph));
        }
    }

    pub(super) fn clear_tx_child_graph(&self) {
        self.tx_child_graph.take();
    }

    /// The unique children of `parent`, or `None` when the kept child graph lists `parent`.
    pub(super) fn uncached_children(&self, parent: &str) -> DocResult<Option<Vec<String>>> {
        let graph = self.tx_child_graph.borrow();
        if graph.as_ref().is_some_and(|g| g.graph.contains_key(parent)) {
            return Ok(None);
        }
        self.unique_children(parent).map(Some)
    }

    /// Child `slot` of `parent` from `list`, or from the kept child graph without `list`.
    /// Copies the one id and keeps no borrow of the graph.
    pub(super) fn child_at(
        &self,
        parent: &str,
        list: Option<&[String]>,
        slot: usize,
    ) -> Option<String> {
        match list {
            Some(list) => list.get(slot).cloned(),
            None => self
                .tx_child_graph
                .borrow()
                .as_ref()?
                .children(parent)?
                .get(slot)
                .cloned(),
        }
    }

    /// The unique children of `id` and whether they repeat, from `g` when it lists `id`.
    pub(super) fn children_in(&self, g: &TxChildGraph, id: &str) -> DocResult<(Vec<String>, bool)> {
        match g.children(id) {
            Some(children) => Ok((children.to_vec(), g.had_dups(id))),
            None => self.unique_children_with_dups(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use y_octo::{SessionTxOrigin, SessionValue};

    use super::*;
    use crate::schema::{BlockSpec, ListType, ParagraphType};

    #[derive(Clone, Debug)]
    enum Op {
        Reparent(String, String, String, u64),
        Dedent(String),
        Delete(String, String),
        Convert(String, bool),
        Add(String, String, u64),
        Split(String),
        Lift(String),
        Raw(String),
        Remote(Vec<u8>),
        Clone,
    }

    fn list(list_type: ListType) -> BlockSpec {
        BlockSpec::List {
            list_type,
            text: "item".into(),
            checked: false,
            order: None,
        }
    }

    fn paragraph(paragraph_type: ParagraphType) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type,
            text: "text".into(),
        }
    }

    #[test]
    fn child_scan_keeps_first_strings_and_flags_irregular_values() -> DocResult {
        let mut page = PageDocSession::new("scan-children", 7)?;
        let string = |id: &str| SessionValue::Any(Any::String(id.into()));
        let number = SessionValue::Any(Any::Float64(7.0.into()));
        for (value, expected, had_dups, irregular) in [
            (None, vec![], false, false),
            (Some(string("a")), vec![], false, false),
            (Some(SessionValue::Array(vec![])), vec![], false, false),
            (
                Some(SessionValue::Array(vec![number.clone()])),
                vec![],
                false,
                true,
            ),
            (
                Some(SessionValue::Array(vec![string("")])),
                vec![""],
                false,
                false,
            ),
            (
                Some(SessionValue::Array(vec![
                    string("b"),
                    string(""),
                    string("a"),
                ])),
                vec!["b", "", "a"],
                false,
                false,
            ),
            (
                Some(SessionValue::Array(vec![
                    string("a"),
                    number.clone(),
                    string("a"),
                    string("b"),
                ])),
                vec!["a", "b"],
                true,
                true,
            ),
            (
                Some(SessionValue::Array(vec![
                    string("b"),
                    number,
                    string(""),
                    string("a"),
                    string(""),
                ])),
                vec!["b", "", "a"],
                true,
                true,
            ),
        ] {
            let entries = value
                .into_iter()
                .map(|value| ("sys:children".into(), value))
                .collect();
            let blocks = page.blocks_target.clone();
            page.inner_mut()
                .map_set(&blocks, "parent".into(), SessionValue::Map(entries))?;
            let children = expected.into_iter().map(String::from).collect();
            let scanned = page.scan_children("parent")?;
            assert_eq!(scanned, (children, had_dups, irregular));
            for indexed in [false, true] {
                let graph = page.build_child_graph(indexed)?;
                assert_eq!(graph.children("parent"), Some(scanned.0.as_slice()));
                assert_eq!(graph.had_dups("parent"), had_dups);
                assert_eq!(graph.irregular, irregular);
                assert!(!graph.has_multi_parent);
                assert_eq!(graph.parent_of.capacity() == 0, !indexed);
            }
        }
        Ok(())
    }

    #[test]
    fn graph_keeps_path_scan_error_for_non_map_blocks() -> DocResult {
        let mut page = PageDocSession::new("non-map-block", 7)?;
        let blocks = page.blocks_target.clone();
        for value in [SessionValue::Any(Any::True), SessionValue::Array(vec![])] {
            page.inner_mut().map_set(&blocks, "bad".into(), value)?;
            assert!(
                matches!(page.scan_children("bad"), Err(DocError::BlockNotFound(id)) if id == "bad")
            );
            for indexed in [false, true] {
                assert!(matches!(
                    page.build_child_graph(indexed),
                    Err(DocError::BlockNotFound(id)) if id == "bad"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn graph_orders_multiple_parents_and_handles_cycles_and_missing_children() -> DocResult {
        let mut page = PageDocSession::new("graph-edges", 7)?;
        page.add_block("z", paragraph(ParagraphType::Text), None, None, 1)?;
        page.add_block("a", paragraph(ParagraphType::Text), Some("z"), None, 1)?;
        page.inner_mut().array_push(
            &children_target("a"),
            child_values(&["z".into(), "missing".into(), "missing".into()]),
        )?;
        let graph = page.build_child_graph(true)?;
        assert!(graph.single_parent_index());
        assert!(graph.had_dups("a"));
        assert!(!graph.is_clean_single_parent());
        assert!(graph.is_descendant("z", "missing"));
        assert!(graph.is_descendant("a", "z"));
        assert!(!graph.is_descendant("unrelated", "z"));
        assert!(graph.is_referenced("missing"));
        assert_eq!(graph.children("missing"), None);
        assert!(Arc::ptr_eq(
            graph.parent_of["z"].as_ref().unwrap(),
            graph.parent_of["missing"].as_ref().unwrap()
        ));

        page.inner_mut().array_insert(
            &children_target("z"),
            0,
            child_values(&["missing".into()]),
        )?;
        for indexed in [false, true] {
            let graph = page.build_child_graph(indexed)?;
            assert_eq!(graph.parent_slot("missing")?, ("a", 1));
            assert!(graph.is_descendant("z", "missing"));
            assert!(!graph.is_descendant("unrelated", "z"));
            assert_eq!(graph.has_multi_parent, indexed);
            if indexed {
                assert_eq!(graph.parent_of["missing"], None);
            }
        }
        Ok(())
    }

    /// A note with `n` blocks: numbered and bulleted runs, headings (some collapsed), and
    /// blocks nested two levels deep.
    fn seed(n: usize) -> PageDocSession {
        let mut page = PageDocSession::new("tx-graph", 7).unwrap();
        let title = BlockSpec::Page { title: "T".into() };
        page.add_block("root", title, None, None, 1).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 1).unwrap();
        let (mut top, mut nested) = (None::<String>, None::<String>);
        for i in 0..n {
            let id = format!("b{i}");
            let spec = match i % 7 {
                0 => paragraph(ParagraphType::H2),
                1..=3 => list(ListType::Numbered),
                4 => list(ListType::Bulleted),
                _ => paragraph(ParagraphType::Text),
            };
            let parent = match (i % 8, &top, &nested) {
                (3 | 7, Some(top), _) => top.clone(),
                (6, _, Some(nested)) => nested.clone(),
                _ => "note".to_owned(),
            };
            page.add_block(&id, spec, Some(&parent), None, 1).unwrap();
            if i % 14 == 0 {
                page.set_block_prop(&id, "prop:collapsed", SessionValue::Any(Any::True), 1)
                    .unwrap();
            }
            if parent == "note" {
                top = Some(id);
            } else {
                nested = Some(id);
            }
        }
        page.stop_capturing().unwrap();
        page
    }

    fn block_count(page: &PageDocSession) -> DocResult<usize> {
        Ok(page.child_graph()?.len())
    }

    /// Build the graph with `expected_scans` child scans and compare it with a full scan.
    fn assert_snapshot_topology(
        page: &PageDocSession,
        expected_scans: usize,
    ) -> DocResult<TxChildGraph> {
        CHILD_SCANS.set(0);
        let graph = page.build_child_graph(true)?;
        assert_eq!(CHILD_SCANS.replace(0), expected_scans);
        let cold = {
            let _cache = page.snapshot_cache.borrow_mut();
            page.build_child_graph(true)?
        };
        assert_eq!(CHILD_SCANS.replace(0), cold.graph.len());
        assert_eq!(graph, cold);
        Ok(graph)
    }

    fn paragraph_page() -> DocResult<PageDocSession> {
        let mut page = seed(0);
        for id in ["a", "b", "c"] {
            page.add_block(id, paragraph(ParagraphType::Text), Some("note"), None, 1)?;
        }
        page.read_page_snapshot_arc()?;
        Ok(page)
    }

    #[test]
    fn snapshot_topology_matches_live_after_text_remote_and_history_edits() -> DocResult {
        let mut page = seed(3);
        page.read_page_snapshot_arc()?;
        let initial = assert_snapshot_topology(&page, 0)?;

        page.insert_text("b0", "prop:text", 0, "typed", 9)?;
        assert_eq!(assert_snapshot_topology(&page, 1)?, initial);
        // The build leaves the block dirty for the next snapshot read.
        assert_snapshot_topology(&page, 1)?;
        page.read_page_snapshot_arc()?;
        assert_eq!(assert_snapshot_topology(&page, 0)?, initial);

        let mut peer = PageDocSession::new(page.guid(), 19)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let state = page.encode_state_vector_v1()?;
        peer.add_block(
            "remote",
            paragraph(ParagraphType::Text),
            Some("b0"),
            None,
            1,
        )?;
        page.apply_remote_update_v1(&peer.encode_diff_v1(&state)?)?;
        assert_ne!(assert_snapshot_topology(&page, 2)?, initial);
        page.read_page_snapshot_arc()?;
        assert_eq!(
            assert_snapshot_topology(&page, 0)?.parent_slot("remote")?,
            ("b0", 0)
        );

        // Undo and redo of the text change one block. Those of the new block change its parent
        // too, and undo leaves no block to scan for it.
        for (add, undo_scans, redo_scans) in [(false, 1, 1), (true, 1, 2)] {
            if add {
                page.stop_capturing()?;
                let spec = paragraph(ParagraphType::Text);
                page.add_block("local", spec, Some("b0"), None, 9)?;
                page.read_page_snapshot_arc()?;
            }
            for (redo, scans) in [(false, undo_scans), (true, redo_scans)] {
                assert!(if redo { page.redo()? } else { page.undo()? }.is_some());
                let graph = assert_snapshot_topology(&page, scans)?;
                assert_eq!(graph.is_referenced("local"), add && redo);
                page.read_page_snapshot_arc()?;
                assert_eq!(assert_snapshot_topology(&page, 0)?, graph);
            }
        }
        Ok(())
    }

    #[test]
    fn snapshot_topology_scans_at_most_the_dirty_block_limit() -> DocResult {
        let mut page = seed(70);
        let all = block_count(&page)?;
        for (dirty, expected_scans) in [(0, 0), (1, 1), (64, 64), (65, all)] {
            page.read_page_snapshot_arc()?;
            for i in 0..dirty {
                page.insert_text(&format!("b{i}"), "prop:text", 0, "x", 9)?;
            }
            assert_snapshot_topology(&page, expected_scans)?;
        }
        Ok(())
    }

    #[test]
    fn snapshot_topology_matches_live_after_remote_delete_add_and_move() -> DocResult {
        let mut page = paragraph_page()?;
        let mut peer = PageDocSession::new(page.guid(), 19)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let mut sync = |edit: &dyn Fn(&mut PageDocSession) -> DocResult, scans| {
            let state = page.encode_state_vector_v1()?;
            edit(&mut peer)?;
            page.apply_remote_update_v1(&peer.encode_diff_v1(&state)?)?;
            let graph = assert_snapshot_topology(&page, scans)?;
            DocResult::Ok((graph, page.snapshot_cache_mut().is_initialized()))
        };

        // The deleted block stays dirty but has no children to scan.
        let (graph, warm) = sync(&|p| p.delete_block_subtree("note", "b", 9).map(|_| ()), 1)?;
        assert!(warm && graph.children("b").is_none() && !graph.is_referenced("b"));
        let add = |p: &mut PageDocSession| {
            p.add_block("b", paragraph(ParagraphType::Text), Some("a"), None, 9)
                .map(|_| ())
        };
        assert_eq!(sync(&add, 3)?.0.parent_slot("b")?, ("a", 0));
        let (graph, _) = sync(&|p| p.reparent_block("c", "note", "b", 0, 9).map(|_| ()), 3)?;
        assert_eq!(graph.parent_slot("c")?, ("b", 0));
        page.read_page_snapshot_arc()?;
        assert_eq!(assert_snapshot_topology(&page, 0)?, graph);
        Ok(())
    }

    #[test]
    fn snapshot_topology_reads_live_in_transaction_and_before_splice() -> DocResult {
        let mut page = paragraph_page()?;
        let all = block_count(&page)?;
        let initial = assert_snapshot_topology(&page, 0)?;

        page.session.begin_tx(SessionTxOrigin::Untracked)?;
        page.session
            .array_push(&children_target("c"), child_values(&["uncommitted".into()]))?;
        let inside = assert_snapshot_topology(&page, all)?;
        assert_eq!(inside.parent_slot("uncommitted")?, ("c", 0));
        page.session.array_remove(&children_target("c"), 0, 1)?;
        let commit = page.session.commit_tx()?;
        page.record_commit(commit);
        let snapshot_ptr_after_tx = Arc::as_ptr(&page.read_page_snapshot_arc()?);
        assert_eq!(assert_snapshot_topology(&page, 0)?, initial);

        assert!(page.reparent_block("b", "note", "a", 0, 9)?.is_some());
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
        assert_eq!(
            assert_snapshot_topology(&page, all)?.parent_slot("b")?,
            ("a", 0)
        );
        assert_eq!(
            Arc::as_ptr(&page.read_page_snapshot_arc()?),
            snapshot_ptr_after_tx
        );
        assert_eq!(
            assert_snapshot_topology(&page, 0)?.parent_slot("b")?,
            ("a", 0)
        );
        Ok(())
    }

    #[test]
    fn snapshot_topology_scans_both_parents_after_text_interrupts_a_splice() -> DocResult {
        let mut page = paragraph_page()?;
        assert!(page.reparent_block("b", "note", "a", 0, 9)?.is_some());
        assert!(page.snapshot_cache_mut().has_pending_topology_patch());
        page.insert_text("c", "prop:text", 0, "x", 9)?;
        assert!(!page.snapshot_cache_mut().has_pending_topology_patch());
        let graph = assert_snapshot_topology(&page, 3)?;
        assert_eq!(graph.parent_slot("b")?, ("a", 0));
        page.read_page_snapshot_arc()?;
        assert_eq!(assert_snapshot_topology(&page, 0)?, graph);
        Ok(())
    }

    #[test]
    fn snapshot_topology_reads_live_after_raw_access_or_failed_remote_update() -> DocResult {
        for raw in [false, true] {
            let mut page = paragraph_page()?;
            let all = block_count(&page)?;
            assert_snapshot_topology(&page, 0)?;
            if raw {
                page.inner_mut();
            } else {
                assert!(page.apply_remote_update_v1(&[0xff]).is_err());
            }
            page.read_page_snapshot_arc()?;
            assert_snapshot_topology(&page, all)?;
            page.insert_text("a", "prop:text", 0, "x", 9)?;
            assert_snapshot_topology(&page, all)?;
        }
        Ok(())
    }

    #[test]
    fn snapshot_topology_rejects_non_map_blocks_until_repaired_or_removed() -> DocResult {
        let assert_rejected = |page: &PageDocSession| {
            CHILD_SCANS.set(0);
            assert!(
                matches!(page.build_child_graph(true), Err(DocError::BlockNotFound(id)) if id == "bad")
            );
            assert!(CHILD_SCANS.replace(0) > 0);
        };
        for (warm, replace) in [(false, false), (true, false), (true, true)] {
            let mut page = seed(3);
            if warm {
                page.read_page_snapshot_arc()?;
                assert_snapshot_topology(&page, 0)?;
            }
            let commit = page.session.map_set(
                &page.blocks_target,
                "bad".into(),
                SessionValue::Any(Any::True),
            )?;
            page.record_commit(commit);
            if warm {
                assert!(page.snapshot_cache_mut().is_initialized());
            }
            assert_rejected(&page);
            page.read_page_snapshot_arc()?;
            assert!(page.snapshot_cache_mut().non_map_blocks.contains("bad"));
            assert_rejected(&page);

            let commit = if replace {
                page.session.map_set(
                    &page.blocks_target,
                    "bad".into(),
                    SessionValue::Map(vec![]),
                )?
            } else {
                page.session.map_remove(&page.blocks_target, "bad")?
            };
            page.record_commit(commit);
            assert_snapshot_topology(&page, block_count(&page)?)?;
            page.read_page_snapshot_arc()?;
            assert!(page.snapshot_cache_mut().non_map_blocks.is_empty());
            assert_snapshot_topology(&page, 0)?;
        }
        Ok(())
    }

    #[test]
    fn snapshot_topology_falls_back_for_invalid_children_and_keeps_dangling_ids() -> DocResult {
        let number = SessionValue::Any(Any::Float64(7.0.into()));
        for (parent, value, valid) in [
            ("note", vec![number], false),
            ("note", child_values(&["b0".into()]), false),
            ("root", child_values(&["b0".into()]), false),
            ("note", child_values(&["missing".into()]), true),
        ] {
            let mut page = seed(3);
            page.read_page_snapshot_arc()?;
            let fallback = if valid { 0 } else { block_count(&page)? };
            let commit = page.session.array_push(&children_target(parent), value)?;
            page.record_commit(commit);
            // The scan of the dirty parent finds the invalid child before the full scan.
            assert_snapshot_topology(&page, 1 + fallback)?;
            page.read_page_snapshot_arc()?;
            let graph = assert_snapshot_topology(&page, fallback)?;
            if valid {
                assert_eq!(graph.parent_slot("missing")?, ("note", 3));
                assert_eq!(graph.children("missing"), None);
            }
        }
        Ok(())
    }

    fn apply_op(page: &mut PageDocSession, op: &Op) -> DocResult {
        match op {
            Op::Reparent(id, from, to, at) => page.reparent_block(id, from, to, *at, 9),
            Op::Dedent(id) => page.dedent_block(id, 9),
            Op::Delete(parent, id) => page.delete_block_subtree(parent, id, 9),
            Op::Convert(id, numbered) => {
                let spec = if *numbered {
                    list(ListType::Numbered)
                } else {
                    paragraph(ParagraphType::Text)
                };
                page.convert_block_flavour(id, &format!("{id}-c"), spec, 9)
            }
            Op::Add(id, parent, at) => {
                page.add_block(id, list(ListType::Numbered), Some(parent), Some(*at), 9)
            }
            Op::Split(id) => {
                let spec = paragraph(ParagraphType::Text);
                page.split_text_block(id, &format!("{id}-s"), 2, spec, 9)
            }
            Op::Lift(id) => page.remove_lifting_children(id, 9),
            Op::Raw(id) => {
                let item = SessionValue::Any(Any::String(id.clone()));
                page.inner_mut()
                    .array_push(&children_target("note"), vec![item])
                    .map(|_| None)
                    .map_err(Into::into)
            }
            Op::Remote(update) => page.apply_remote_update_v1(update).map(|_| None),
            Op::Clone => {
                let source = seed(3);
                let mut next = 0;
                let mut fresh = || {
                    next += 1;
                    format!("clone-{next}")
                };
                page.clone_body_blocks_from(&source, &mut fresh, 9)
            }
        }
        .map(|_| ())
    }

    /// Run `ops` in one structural edit. `keep` runs each command directly, so that commands
    /// keep the child graph. Otherwise each command runs in a nested edit, which never keeps
    /// it. Returns the command results and how many commands left a kept graph.
    fn run(page: &mut PageDocSession, ops: &[Op], keep: bool) -> (Vec<String>, usize) {
        let results = RefCell::new(Vec::new());
        let kept = Cell::new(0);
        let commit = page.structural_edit(9, |page| {
            results.borrow_mut().clear();
            kept.set(0);
            for op in ops {
                let result = if keep {
                    apply_op(page, op)
                } else {
                    page.structural_edit(9, |page| apply_op(page, op))
                        .map(|_| ())
                };
                results.borrow_mut().push(format!("{result:?}"));
                if matches!(op, Op::Raw(_) | Op::Remote(_)) {
                    assert!(page.tx_child_graph.borrow().is_none(), "{op:?}");
                }
                if let Some(graph) = page.tx_child_graph.borrow().as_ref() {
                    assert!(keep);
                    assert_eq!(graph, &page.build_child_graph(true)?, "{op:?}");
                    kept.set(kept.get() + 1);
                }
            }
            Ok(())
        });
        commit.unwrap();
        assert!(page.tx_child_graph.borrow().is_none());
        assert!(!page.in_compound_graph_scope.get());
        (results.into_inner(), kept.get())
    }

    fn assert_same(kept: &PageDocSession, reference: &PageDocSession, step: &str) {
        assert_eq!(
            kept.encode_update_v1().unwrap(),
            reference.encode_update_v1().unwrap(),
            "{step}"
        );
        assert_eq!(
            kept.read_page_snapshot().unwrap(),
            reference.read_page_snapshot().unwrap(),
            "{step}"
        );
    }

    /// Run `ops` with and without the kept graph and compare the document, the page snapshot,
    /// the command results, and the undo and redo states. Returns how many commands kept a graph.
    fn check_against_reference(seed_page: &PageDocSession, ops: &[Op], name: &str) -> usize {
        let fork = || {
            let mut page = PageDocSession::new("tx-graph", 8).unwrap();
            page.apply_remote_update_v1(&seed_page.encode_update_v1().unwrap())
                .unwrap();
            page
        };
        let (mut a, mut b) = (fork(), fork());
        let (results_a, kept) = run(&mut a, ops, true);
        let (results_b, _) = run(&mut b, ops, false);
        assert_eq!(results_a, results_b, "{name}");
        assert_same(&a, &b, name);
        a.undo().unwrap();
        b.undo().unwrap();
        assert_same(&a, &b, &format!("{name} undo"));
        a.redo().unwrap();
        b.redo().unwrap();
        assert_same(&a, &b, &format!("{name} redo"));
        kept
    }

    fn parents(page: &PageDocSession) -> Vec<(String, String)> {
        let graph = page.child_graph().unwrap();
        let mut out = Vec::new();
        let mut pending = vec!["note".to_owned()];
        while let Some(parent) = pending.pop() {
            for child in graph.get(&parent).into_iter().flatten() {
                out.push((child.clone(), parent.clone()));
                pending.push(child.clone());
            }
        }
        out.sort_by_key(|(id, _)| id[1..].parse::<usize>().unwrap_or(0));
        out
    }

    #[test]
    fn kept_graph_matches_rebuild_after_add_move_replace_and_remove() -> DocResult {
        let mut page = seed(3);
        let before = page.build_child_graph(true)?;
        page.structural_edit(9, |page| {
            page.with_child_graph(true, |_| Ok(()))?;
            for op in [
                Op::Add("new".into(), "b0".into(), 0),
                Op::Reparent("new".into(), "b0".into(), "b1".into(), 0),
                Op::Convert("b1".into(), false),
                Op::Delete("note".into(), "b1-c".into()),
            ] {
                apply_op(page, &op)?;
                let kept = page.tx_child_graph.borrow();
                assert_eq!(
                    kept.as_ref(),
                    Some(&page.build_child_graph(true)?),
                    "{op:?}"
                );
            }
            Ok(())
        })?;
        let after = page.build_child_graph(true)?;
        assert_ne!(before, after);
        page.undo()?;
        assert_eq!(page.build_child_graph(true)?, before);
        page.redo()?;
        assert_eq!(page.build_child_graph(true)?, after);
        Ok(())
    }

    #[test]
    fn kept_child_graph_matches_uncached_commands() {
        let page = seed(120);
        let graph = page.child_graph().unwrap();
        let blocks = parents(&page);
        let note = &graph["note"];
        let indent: Vec<Op> =
            (1..note.len())
                .filter(|k| k % 3 != 0)
                .map(|k| {
                    let dest = &note[k - 1];
                    let at = graph[dest].len() as u64;
                    Op::Reparent(note[k].clone(), "note".into(), dest.clone(), at)
                })
                .chain((4..note.len()).step_by(5).map(|k| {
                    Op::Reparent(note[k].clone(), "note".into(), "note".into(), k as u64 - 3)
                }))
                .collect();
        let dedent: Vec<Op> = blocks
            .iter()
            .rev()
            .filter(|(_, parent)| parent != "note")
            .map(|(id, _)| Op::Dedent(id.clone()))
            .collect();
        let delete: Vec<Op> = blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 4 == 1)
            .map(|(_, (id, parent))| Op::Delete(parent.clone(), id.clone()))
            .collect();
        let convert: Vec<Op> = blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 3 == 0)
            .map(|(i, (id, _))| Op::Convert(id.clone(), i % 2 == 0))
            .collect();
        let mut peer = PageDocSession::new("tx-graph", 99).unwrap();
        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let state = page.encode_state_vector_v1().unwrap();
        peer.add_block("remote", list(ListType::Numbered), Some("note"), Some(0), 1)
            .unwrap();
        let remote = peer.encode_diff_v1(&state).unwrap();
        let mut mixed = Vec::new();
        for (i, op) in indent.iter().zip(&dedent).enumerate() {
            mixed.extend([op.0.clone(), op.1.clone()]);
            mixed.push(match i % 8 {
                0 => Op::Add(format!("new-{i}"), "note".into(), i as u64),
                1 => Op::Split(blocks[i * 3 % blocks.len()].0.clone()),
                2 => Op::Lift(blocks[(i * 2 + 1) % blocks.len()].0.clone()),
                3 => Op::Raw(format!("ghost-{i}")),
                4 => Op::Remote(remote.clone()),
                5 => delete[i % delete.len()].clone(),
                _ => convert[i % convert.len()].clone(),
            });
        }
        mixed.push(Op::Clone);
        mixed.push(Op::Dedent("clone-3".into()));
        mixed.extend(dedent.iter().take(5).cloned());
        for (name, ops) in [
            ("indent", &indent),
            ("dedent", &dedent),
            ("delete", &delete),
            ("convert", &convert),
            ("mixed", &mixed),
        ] {
            let kept = check_against_reference(&page, ops, name);
            assert!(kept * 2 > ops.len(), "{name}: {kept} of {}", ops.len());
        }
    }

    #[test]
    fn multi_parent_child_graph_is_never_kept() {
        let mut page = seed(40);
        let graph = page.child_graph().unwrap();
        let shared = graph["note"][4].clone();
        let item = SessionValue::Any(Any::String(shared.clone()));
        page.inner_mut()
            .array_push(&children_target(&graph["note"][1]), vec![item])
            .unwrap();
        let ops: Vec<Op> = parents(&page)
            .iter()
            .rev()
            .filter(|(_, parent)| parent != "note")
            .map(|(id, _)| Op::Dedent(id.clone()))
            .chain([
                Op::Dedent(shared.clone()),
                Op::Reparent(shared.clone(), "note".into(), graph["note"][2].clone(), 0),
                Op::Delete("note".into(), shared),
            ])
            .collect();
        assert_eq!(check_against_reference(&page, &ops, "multi-parent"), 0);
    }

    #[test]
    fn bare_transaction_never_keeps_child_graph() {
        let mut page = seed(20);
        let blocks = parents(&page);
        let (nested, _) = blocks.iter().find(|(_, p)| p != "note").unwrap();
        page.inner_mut().begin_tx(SessionTxOrigin::Tracked).unwrap();
        page.dedent_block(nested, 3).unwrap();
        page.reparent_block(nested, "note", "note", 0, 3).unwrap();
        assert!(page.tx_child_graph.borrow().is_none());
        assert!(!page.in_compound_graph_scope.get());
        page.inner_mut().commit_tx().unwrap();
    }
}

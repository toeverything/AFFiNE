use std::collections::{BTreeMap, BTreeSet, HashSet, btree_map::Entry};

use y_octo::{
    Any, SessionCommit, SessionReadValue, SessionTxOrigin, SessionValue, TextAttributes,
    TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{DocError, DocResult, schema::BlockSpec};

use super::{
    ChildGraph, PageCommit, PageDocSession, SelectionSnapshot, block_target, children_target,
    descendants, insertion_marks_at,
};

/// The unique child lists of all blocks. A top-level compound edit keeps one for the
/// structural commands in it, so that the commands read the block tree once.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct TxChildGraph {
    graph: ChildGraph,
    dup_parents: BTreeSet<String>,
    /// `Some(parent)` for a child of one parent, `None` for a child of more than one.
    /// Empty when the graph has no parent index.
    parent_of: BTreeMap<String, Option<String>>,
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

    /// The first parent in id order that lists `id`, and the slot of `id` in it.
    pub(super) fn parent_slot(&self, id: &str) -> DocResult<(&str, u64)> {
        let slot_in = |p: &str| self.graph.get(p)?.iter().position(|c| c == id);
        let found = match self.parent_of.get(id) {
            None if self.indexed => None,
            Some(Some(p)) if self.indexed => slot_in(p).map(|slot| (p.as_str(), slot)),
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

    fn set_parent(&mut self, ids: &[String], parent: &str) {
        for id in ids {
            self.parent_of.insert(id.clone(), Some(parent.to_owned()));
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
        self.parent_of.insert(id.to_owned(), Some(new.to_owned()));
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
        self.dup_parents.remove(parent);
        for id in removed {
            self.graph.remove(id);
            self.parent_of.remove(id);
            self.dup_parents.remove(id);
        }
        true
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
    fn add_block(&mut self, id: &str, parent: Option<&str>, index: Option<u64>) -> bool {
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
            self.parent_of.insert(id.to_owned(), Some(p.to_owned()));
            if index.is_some() {
                self.dup_parents.remove(p);
            }
        }
        self.graph.insert(id.to_owned(), Vec::new());
        true
    }
}

impl PageDocSession {
    /// Add a typed block of a supported flavour with all BlockSuite default properties populated.
    /// If `parent_id` is `Some`, appends `block_id` to `parent.sys:children` (or inserts at `index`).
    pub fn add_block(
        &mut self,
        block_id: impl Into<String>,
        spec: BlockSpec,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        let entries = spec.into_yblock_entries(&block_id);
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    /// Add a block of any flavour from explicit `prop:*` entries, for flavours without a
    /// typed [`BlockSpec`]. `sys:id`, `sys:flavour`, `sys:version` and an empty
    /// `sys:children` are written alongside `props`; parent handling matches [`Self::add_block`].
    pub fn add_raw_block(
        &mut self,
        block_id: impl Into<String>,
        flavour: &str,
        version: i32,
        props: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        if let Some((key, _)) = props.iter().find(|(key, _)| !key.starts_with("prop:")) {
            return Err(DocError::InvalidState(format!(
                "raw block property {key:?} must start with \"prop:\""
            )));
        }
        let mut entries = vec![
            (
                "sys:id".to_string(),
                SessionValue::Any(Any::String(block_id.clone())),
            ),
            (
                "sys:flavour".to_string(),
                SessionValue::Any(Any::String(flavour.to_string())),
            ),
            (
                "sys:version".to_string(),
                SessionValue::Any(Any::Integer(version)),
            ),
            ("sys:children".to_string(), SessionValue::Array(Vec::new())),
        ];
        entries.extend(props);
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    pub(super) fn insert_block(
        &mut self,
        block_id: String,
        entries: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if self
            .session
            .get_map_value(&self.blocks_target, &block_id)
            .ok()
            .flatten()
            .is_some()
        {
            return Err(DocError::InvalidState(format!(
                "duplicate block id: {block_id}"
            )));
        }
        let mut index_had_dups = false;
        if let Some(pid) = parent_id {
            let parent_target = TypeTarget::Path(TypePath::root("blocks").key(pid));
            let children_val = self
                .session
                .get_map_value(&parent_target, "sys:children")
                .map_err(|_| DocError::BlockNotFound(pid.to_string()))?;
            let Some(SessionReadValue::Array(_)) = children_val else {
                return Err(DocError::BlockNotFound(pid.to_string()));
            };
            if let Some(idx) = index {
                let (unique, had_dups) = self.unique_children_with_dups(pid)?;
                index_had_dups = had_dups;
                if idx > unique.len() as u64 {
                    return Err(DocError::Codec(y_octo::JwstCodecError::IndexOutOfBound(
                        idx,
                    )));
                }
            }
        }

        self.advance_time(now_ms)?;
        // Writes that fail part way leave the graph out of date, so the graph returns only
        // after all writes.
        let graph = self.tx_child_graph.take();
        let keeps_graph = !entries.iter().any(|(key, value)| {
            key == "sys:children" && !matches!(value, SessionValue::Array(v) if v.is_empty())
        });
        let graph_entry = graph.filter(|_| keeps_graph).map(|g| (g, block_id.clone()));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        self.session.map_set(
            &self.blocks_target,
            block_id.clone(),
            SessionValue::Map(entries),
        )?;
        if let Some(pid) = parent_id {
            let children_target =
                TypeTarget::Path(TypePath::root("blocks").key(pid).key("sys:children"));
            let child_val = vec![SessionValue::Any(Any::String(block_id))];
            match index {
                Some(idx) => {
                    if index_had_dups {
                        self.dedup_children_in_tx(pid)?;
                    }
                    self.session
                        .array_insert(&children_target, idx, child_val)?;
                }
                None => {
                    self.session.array_push(&children_target, child_val)?;
                }
            }
        }
        if let Some((mut graph, id)) = graph_entry
            && graph.add_block(&id, parent_id, index)
        {
            self.tx_child_graph.replace(Some(graph));
        }
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Move an existing child block to a new index within `parent_id`'s `sys:children`.
    pub fn reorder_child(
        &mut self,
        parent_id: &str,
        child_id: &str,
        new_index: u64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.clear_tx_child_graph();
        let (unique, had_dups) = self.unique_children_with_dups(parent_id)?;
        let old_pos = unique
            .iter()
            .position(|s| s == child_id)
            .ok_or_else(|| DocError::BlockNotFound(child_id.to_string()))?;
        let clamped_index = new_index.min((unique.len().saturating_sub(1)) as u64);

        self.advance_time(now_ms)?;
        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(parent_id).key("sys:children"));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        if had_dups {
            self.dedup_children_in_tx(parent_id)?;
        }
        self.session
            .array_remove(&children_target, old_pos as u64, 1)?;
        self.session.array_insert(
            &children_target,
            clamped_index,
            vec![SessionValue::Any(Any::String(child_id.to_string()))],
        )?;
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Insert text into a block's `Y.Text` property (e.g. `"prop:text"` or `"prop:title"`).
    pub fn insert_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        text: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_insert(&target, index, text)?;
        Ok(self.record_commit(commit))
    }

    /// Remove a UTF-16 range from a block's `Y.Text` property.
    pub fn remove_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_remove(&target, index, len)?;
        Ok(self.record_text_change(commit, block_id, prop_key, true, now_ms))
    }

    /// Apply formatting attributes to a range in a block's `Y.Text` property.
    pub fn format_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_format(&target, index, len, attrs)?;
        Ok(self.record_commit(commit))
    }

    /// Apply a raw delta to a block's `Y.Text` property.
    pub fn apply_text_delta(
        &mut self,
        block_id: &str,
        prop_key: &str,
        delta: &[TextDeltaOp],
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_apply_delta(&target, delta)?;
        let deleted = delta
            .iter()
            .any(|op| matches!(op, TextDeltaOp::Delete { .. }));
        Ok(self.record_text_change(commit, block_id, prop_key, deleted, now_ms))
    }

    /// Splice a UTF-16 range on an existing `Y.Text` target via a single tracked
    /// `text_apply_delta` without calling `structural_edit`, preserving the 500 ms undo
    /// merge window and applying [`insertion_marks_at`] so typing never leaks into adjacent
    /// `"code"`, `"link"`, `"reference"`, `"latex"`, `"footnote"`, or `"mention"` runs.
    pub(crate) fn splice_live_text(
        &mut self,
        target: &TypeTarget,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let len = self.session.read_text_len(target)?;
        let start = utf16_start.min(len);
        let del = utf16_delete_len.min(len.saturating_sub(start));
        if del == 0 && insert.is_empty() {
            return Ok(None);
        }
        let mut ops = Vec::with_capacity(3);
        if start > 0 {
            ops.push(TextDeltaOp::Retain {
                retain: start,
                format: None,
            });
        }
        if del > 0 {
            ops.push(TextDeltaOp::Delete { delete: del });
        }
        if !insert.is_empty() {
            let existing_delta = self.session.read_text_delta(target)?;
            let marks = insertion_marks_at(&existing_delta, start);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(insert.to_string()),
                format: (!marks.is_empty()).then_some(marks),
            });
        }
        self.advance_time(now_ms)?;
        let commit = self.session.text_apply_delta(target, &ops)?;
        Ok(self.record_commit(commit))
    }

    /// Set a scalar or nested property on a block (`prop:*`).
    pub fn set_block_prop(
        &mut self,
        block_id: &str,
        prop_key: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let commit = self.session.map_set(&target, prop_key.into(), value)?;
        Ok(self.record_commit(commit))
    }

    /// Resize an `affine:image` block (`prop:width` and `prop:height`) in one tracked undo step.
    pub fn set_image_size(
        &mut self,
        block_id: &str,
        width: f64,
        height: f64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let w = width.round().max(1.0);
        let h = height.round().max(1.0);
        let id = block_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let target = TypeTarget::Path(TypePath::root("blocks").key(&id));
            page.session.map_set(
                &target,
                "prop:width".to_string(),
                SessionValue::Any(Any::Float64(w.into())),
            )?;
            page.session.map_set(
                &target,
                "prop:height".to_string(),
                SessionValue::Any(Any::Float64(h.into())),
            )?;
            Ok(())
        })
    }

    /// Set `prop:caption` as an untrimmed `Any::String` (including `""` when cleared),
    /// coalescing within the 500 ms undo capture window.
    pub fn set_block_caption(
        &mut self,
        block_id: &str,
        caption: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let value = SessionValue::Any(Any::String(caption.to_string()));
        self.set_block_prop(block_id, "prop:caption", value, now_ms)
    }

    pub(super) fn unique_children_with_dups(
        &self,
        block_id: &str,
    ) -> DocResult<(Vec<String>, bool)> {
        let (children, had_dups, _) = self.scan_children(block_id)?;
        Ok((children, had_dups))
    }

    /// The unique child ids of `block_id`, whether some repeat, and whether the list holds a
    /// value that is not a block id.
    fn scan_children(&self, block_id: &str) -> DocResult<(Vec<String>, bool, bool)> {
        let block = block_target(block_id);
        let children_val = self
            .session
            .get_map_value(&block, "sys:children")
            .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;
        let Some(SessionReadValue::Array(arr_id)) = children_val else {
            return Ok((Vec::new(), false, false));
        };
        let raw = self.session.read_array(&TypeTarget::Identity(arr_id))?;
        let mut seen = HashSet::with_capacity(raw.len());
        let mut out = Vec::with_capacity(raw.len());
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

    fn build_child_graph(&self, indexed: bool) -> DocResult<TxChildGraph> {
        let mut g = TxChildGraph {
            graph: ChildGraph::new(),
            dup_parents: BTreeSet::new(),
            parent_of: BTreeMap::new(),
            indexed,
            has_multi_parent: false,
            irregular: false,
        };
        for (id, _) in self.session.read_map(&self.blocks_target)? {
            let (children, had_dups, irregular) = self.scan_children(&id)?;
            g.irregular |= irregular;
            if had_dups {
                g.dup_parents.insert(id.clone());
            }
            if indexed {
                for child in &children {
                    match g.parent_of.entry(child.clone()) {
                        Entry::Vacant(e) => {
                            e.insert(Some(id.clone()));
                        }
                        Entry::Occupied(mut e) => {
                            e.insert(None);
                            g.has_multi_parent = true;
                        }
                    }
                }
            }
            g.graph.insert(id, children);
        }
        Ok(g)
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

    /// The `sys:flavour` of block `id`, empty when the block has none.
    pub(super) fn block_flavour(&self, id: &str) -> DocResult<String> {
        match self.session.get_map_value(&block_target(id), "sys:flavour") {
            Ok(Some(SessionReadValue::Any(Any::String(f)))) => Ok(f),
            Ok(_) => Ok(String::new()),
            Err(_) => Err(DocError::BlockNotFound(id.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use y_octo::SessionTxOrigin;

    use super::*;
    use crate::schema::{ListType, ParagraphType};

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

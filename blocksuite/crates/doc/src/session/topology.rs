use std::{
    collections::{BTreeSet, HashSet, hash_map::RandomState},
    hash::BuildHasher,
    sync::{Arc, OnceLock},
};

use y_octo::{Any, SessionReadValue, TypeTarget};

use crate::{DocError, DocResult, read::SnapshotReadCache};

pub(super) use super::topology_graph::TxChildGraph;
use super::{ChildGraph, PageDocSession, block_target, children_target};
#[cfg(test)]
use super::{blocks::CHILD_SCANS, child_values};

/// The most dirty blocks that a graph from the snapshot cache reads from the document.
const MAX_PARTIAL_DIRTY_BLOCKS: usize = 64;
pub(super) const MIN_TABLE_CAP: usize = 16;

#[inline]
pub(super) fn hash_id(id: &str) -> u64 {
    static HASH_STATE: OnceLock<RandomState> = OnceLock::new();
    HASH_STATE.get_or_init(RandomState::new).hash_one(id)
}

pub(super) fn table_cap_for(expected: usize) -> usize {
    if expected == 0 {
        return 0;
    }
    (expected.saturating_mul(4) / 3 + 1)
        .next_power_of_two()
        .max(MIN_TABLE_CAP)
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

    fn raw_children_at(
        &self,
        block_id: &str,
        target: TypeTarget,
    ) -> DocResult<Vec<SessionReadValue>> {
        #[cfg(test)]
        CHILD_SCANS.with(|count| count.set(count.get() + 1));
        let children_val = self
            .session
            .get_map_value(&target, "sys:children")
            .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;
        let Some(SessionReadValue::Array(arr_id)) = children_val else {
            return Ok(Vec::new());
        };
        Ok(self.session.read_array(&TypeTarget::Identity(arr_id))?)
    }

    fn scan_children_at(
        &self,
        block_id: &str,
        target: TypeTarget,
    ) -> DocResult<(Vec<String>, bool, bool)> {
        let mut raw = self.raw_children_at(block_id, target)?;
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
            g.clear_dup_parent(parent_id);
            true
        });
        Ok(())
    }

    pub(super) fn child_graph_with_dups(&self) -> DocResult<(ChildGraph, BTreeSet<String>)> {
        let graph = self.build_child_graph(false)?;
        let dup_parents = graph.dup_parents_set();
        Ok((graph.into_child_graph(), dup_parents))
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
        let mut graph = TxChildGraph::with_capacity(blocks.len(), indexed);
        let mut non_empty: Vec<(u32, Vec<SessionReadValue>)> = Vec::new();
        for (id, value) in blocks {
            let target = match value {
                SessionReadValue::Map(block) => TypeTarget::Identity(block),
                _ => block_target(&id),
            };
            let raw = self.raw_children_at(&id, target)?;
            let id_arc: Arc<str> = Arc::from(id.as_str());
            let slot = graph.insert_present_block(id_arc);
            if !raw.is_empty() {
                non_empty.push((slot, raw));
            }
        }
        let mut seen_gen = vec![0u32; graph.block_count()];
        for (idx, (parent_slot, raw)) in non_empty.into_iter().enumerate() {
            let iter = raw.iter().map(|v| match v {
                SessionReadValue::Any(Any::String(s)) => Some(s.as_str()),
                _ => None,
            });
            let (unique, _had_dups, irregular) = graph.wire_parent_children::<true>(
                parent_slot,
                iter,
                true,
                &mut seen_gen,
                idx as u32 + 1,
            );
            graph.has_multi_parent |= !unique;
            graph.irregular |= irregular;
        }
        Ok(graph)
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
        let mut graph = TxChildGraph::with_capacity(leaves.len() + dirty_blocks.len(), true);
        let mut non_empty_leaves: Vec<(u32, &[String])> = Vec::new();
        for (id, leaf) in leaves {
            if leaf.irregular_children() {
                return Ok(None);
            }
            let id_arc: Arc<str> = Arc::from(id.as_str());
            let slot = graph.insert_present_block(id_arc);
            let children = leaf.children();
            if !children.is_empty() {
                non_empty_leaves.push((slot, children));
            }
        }
        let mut non_empty_dirty: Vec<(u32, Vec<String>)> = Vec::new();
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
            if had_dups || irregular {
                return Ok(None);
            }
            let id_arc: Arc<str> = Arc::from(id.as_str());
            let slot = graph.insert_present_block(id_arc);
            if !children.is_empty() {
                non_empty_dirty.push((slot, children));
            }
        }
        let mut no_seen = Vec::new();
        let wired = non_empty_leaves.into_iter().all(|(p, c)| {
            graph
                .wire_parent_children::<false>(
                    p,
                    c.iter().map(|s| Some(s.as_str())),
                    false,
                    &mut no_seen,
                    0,
                )
                .0
        }) && non_empty_dirty.into_iter().all(|(p, c)| {
            graph
                .wire_parent_children::<false>(
                    p,
                    c.iter().map(|s| Some(s.as_str())),
                    false,
                    &mut no_seen,
                    0,
                )
                .0
        });
        if !wired {
            return Ok(None);
        }
        Ok(Some(graph))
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
        if graph.as_ref().is_some_and(|g| g.contains_block(parent)) {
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
                .map(|id| id.as_ref().to_owned()),
        }
    }

    /// The unique children of `id` and whether they repeat, from `g` when it lists `id`.
    pub(super) fn children_in(&self, g: &TxChildGraph, id: &str) -> DocResult<(Vec<String>, bool)> {
        match g.children(id) {
            Some(children) => Ok((
                children.iter().map(|id| id.as_ref().to_owned()).collect(),
                g.had_dups(id),
            )),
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
                assert_eq!(
                    graph
                        .children("parent")
                        .map(|s| s.iter().map(Arc::as_ref).collect::<Vec<_>>()),
                    Some(scanned.0.iter().map(String::as_str).collect::<Vec<_>>())
                );
                assert_eq!(graph.had_dups("parent"), had_dups);
                assert_eq!(graph.irregular, irregular);
                assert!(!graph.has_multi_parent);
                assert_eq!(graph.indexed, indexed);
                if !indexed {
                    assert!(graph.live_slots_iter().all(|n| !n.is_referenced()));
                }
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
            child_values(&["z", "missing", "missing"]),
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
        assert_eq!(
            graph.parent_slot_index("z"),
            graph.parent_slot_index("missing")
        );
        assert!(graph.parent_slot_index("z").is_some());

        page.inner_mut()
            .array_insert(&children_target("z"), 0, child_values(&["missing"]))?;
        for indexed in [false, true] {
            let graph = page.build_child_graph(indexed)?;
            assert_eq!(graph.parent_slot("missing")?, ("a", 1));
            assert!(graph.is_descendant("z", "missing"));
            assert!(!graph.is_descendant("unrelated", "z"));
            assert_eq!(graph.has_multi_parent, indexed);
            if indexed {
                assert!(graph.is_referenced("missing"));
                assert_eq!(graph.parent_slot_index("missing"), None);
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
        assert_eq!(CHILD_SCANS.replace(0), cold.block_count());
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
            .array_push(&children_target("c"), child_values(&["uncommitted"]))?;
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
            ("note", child_values(&["b0"]), false),
            ("root", child_values(&["b0"]), false),
            ("note", child_values(&["missing"]), true),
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
            for child in graph.get(parent.as_str()).into_iter().flatten() {
                let child = child.as_ref().to_owned();
                out.push((child.clone(), parent.clone()));
                pending.push(child);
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
        let indent: Vec<Op> = (1..note.len())
            .filter(|k| k % 3 != 0)
            .map(|k| {
                let dest = note[k - 1].as_ref();
                let at = graph[dest].len() as u64;
                Op::Reparent(
                    note[k].as_ref().to_owned(),
                    "note".into(),
                    dest.to_owned(),
                    at,
                )
            })
            .chain((4..note.len()).step_by(5).map(|k| {
                Op::Reparent(
                    note[k].as_ref().to_owned(),
                    "note".into(),
                    "note".into(),
                    k as u64 - 3,
                )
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
        let shared = graph["note"][4].as_ref().to_owned();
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
                Op::Reparent(
                    shared.clone(),
                    "note".into(),
                    graph["note"][2].as_ref().to_owned(),
                    0,
                ),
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

    #[test]
    fn multi_parent_slot_picks_lexicographically_first_parent() -> DocResult {
        let mut page = PageDocSession::new("multi-parent-slot", 21)?;
        let blocks = page.blocks_target().clone();
        for (id, children) in [
            ("p-z", &["shared"][..]),
            ("p-m", &["other", "shared"]),
            ("p-a", &["first", "second", "shared"]),
            ("shared", &[]),
        ] {
            page.inner_mut().map_set(
                &blocks,
                id.into(),
                y_octo::SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        y_octo::SessionValue::Any(Any::String("affine:divider".into())),
                    ),
                    (
                        "sys:children".into(),
                        y_octo::SessionValue::Array(
                            children
                                .iter()
                                .map(|c| y_octo::SessionValue::Any(Any::String((*c).into())))
                                .collect(),
                        ),
                    ),
                ]),
            )?;
        }
        for indexed in [true, false] {
            let graph = page.build_child_graph(indexed)?;
            assert_eq!(graph.parent_slot("shared")?, ("p-a", 2));
        }
        Ok(())
    }

    fn assert_interned_arc_sharing(graph: &TxChildGraph, label: &str) {
        for parent_node in graph.live_slots_iter() {
            for child in graph.slot_children_of(&parent_node.id) {
                if let Some(child_node) = graph.slot_by_id(child.as_ref()) {
                    assert!(
                        Arc::ptr_eq(child, &child_node.id),
                        "{label}: child {child} in {} does not share node.id Arc",
                        parent_node.id
                    );
                    if graph.indexed {
                        assert!(child_node.is_referenced());
                        if let Some(parent_idx) = graph.parent_slot_index(child.as_ref()) {
                            assert!(
                                Arc::ptr_eq(&graph.slot_by_index(parent_idx).id, &parent_node.id),
                                "{label}: parent_of[{child}] does not share parent {} Arc",
                                parent_node.id
                            );
                        }
                    }
                } else {
                    assert!(
                        !graph.indexed,
                        "{label}: indexed child {child} missing from slots"
                    );
                }
            }
        }
    }

    #[test]
    fn child_graph_shares_interned_arc_ids_across_snapshot_full_scan_and_mutations() -> DocResult {
        // 1. Snapshot fast path (clean cache and dirty_blocks merge including a dangling child).
        let mut page = seed(6);
        page.read_page_snapshot_arc()?;
        let clean = assert_snapshot_topology(&page, 0)?;
        assert_interned_arc_sharing(&clean, "snapshot-clean");

        let commit = page
            .session
            .array_push(&children_target("b1"), child_values(&["ghost"]))?;
        page.record_commit(commit);
        page.insert_text("b0", "prop:text", 0, "edit", 9)?;
        let merged = assert_snapshot_topology(&page, 2)?;
        assert_interned_arc_sharing(&merged, "snapshot-dirty-merge");
        assert_eq!(merged.parent_slot("ghost")?, ("b1", 0));

        // 2. Full-scan path with multi-parent (both live and dangling) and duplicate children.
        let mut multi = seed(4);
        multi.inner_mut().array_push(
            &children_target("b0"),
            child_values(&["b2", "ghost", "ghost"]),
        )?;
        multi
            .inner_mut()
            .array_push(&children_target("b1"), child_values(&["ghost"]))?;
        for indexed in [true, false] {
            let graph = multi.build_child_graph(indexed)?;
            assert_interned_arc_sharing(&graph, if indexed { "full-indexed" } else { "full-raw" });
            assert!(graph.had_dups("b0"));
            assert_eq!(graph.has_multi_parent, indexed);
            if indexed {
                let b0_ghost = graph.children("b0").unwrap().last().unwrap();
                let b1_ghost = graph.children("b1").unwrap().last().unwrap();
                assert!(Arc::ptr_eq(b0_ghost, b1_ghost));
            }
        }

        // 3. Incremental TxChildGraph mutations keep Arc<str> sharing intact.
        let mut graph = clean;
        assert!(graph.add_block("fresh", Some("b0"), Some(0)));
        assert_interned_arc_sharing(&graph, "after-add");
        assert!(graph.move_child("fresh", "b0", 0, "b1", 0));
        assert_interned_arc_sharing(&graph, "after-move-child");
        assert!(graph.move_tail("b1", 0, "b2"));
        assert_interned_arc_sharing(&graph, "after-move-tail");
        assert!(graph.add_block("b2-repl", Some("note"), Some(0)));
        let b2_slot = graph.parent_slot("b2")?.1 as usize;
        assert!(graph.replace_block(
            "note",
            (b2_slot, "b2"),
            "b2-repl",
            (&["fresh".to_owned()], true),
        ));
        assert_interned_arc_sharing(&graph, "after-replace-block");
        assert!(graph.remove_contiguous_leaves("b2-repl", 0, &["fresh".to_owned()]));
        assert_interned_arc_sharing(&graph, "after-remove-contiguous-leaves");
        Ok(())
    }

    #[test]
    fn tombstone_compaction_and_same_id_reinsert_clear_stale_links() -> DocResult {
        let page = seed(32);
        let mut graph = page.build_child_graph(true)?;
        let initial_blocks = graph.block_count();
        let initial_cap = graph.table_len();

        // Remove one leaf and reinsert the same ID under a different parent: reuses tombstone
        // and clears stale parent/child links.
        let note_children: Vec<String> = graph
            .children("note")
            .unwrap()
            .iter()
            .map(|id| id.as_ref().to_owned())
            .collect();
        let target = note_children[0].clone();
        let other = note_children[1].clone();
        let removed = graph.removed_subtree("note", 0, &target);
        let removed_count = removed.len();
        assert!(graph.remove_subtree("note", 0, &removed));
        assert_eq!(graph.block_count(), initial_blocks - removed_count);
        assert!(graph.children(&target).is_none());
        assert!(graph.parent_slot(&target).is_err());

        assert!(graph.add_block(&target, Some(&other), Some(0)));
        assert_eq!(graph.block_count(), initial_blocks - removed_count + 1);
        assert_eq!(graph.parent_slot(&target)?, (other.as_str(), 0));
        assert_eq!(graph.children(&target), Some(&[][..]));

        // Delete > table_len / 4 blocks to trigger automatic tombstone compaction.
        let delete_goal = initial_cap / 4 + 2;
        let mut deleted = 0usize;
        while deleted < delete_goal {
            let Some(first) = graph.children("note").and_then(|c| c.first()).cloned() else {
                break;
            };
            let sub = graph.removed_subtree("note", 0, &first);
            assert!(graph.remove_subtree("note", 0, &sub));
            deleted += sub.len();
            assert!(graph.tombstones() <= graph.table_len() / 4);
        }
        assert!(deleted >= delete_goal);

        // Reinsert a deleted ID after compaction and verify clean state.
        assert!(graph.add_block("reborn", Some("root"), None));
        assert_eq!(graph.parent_slot("reborn")?.0, "root");
        let reborn_slot = graph.parent_slot("reborn")?.1 as usize;
        assert!(graph.remove_contiguous_leaves("root", reborn_slot, &["reborn".to_owned()]));
        assert!(graph.add_block("reborn", Some("note"), Some(0)));
        assert_eq!(graph.parent_slot("reborn")?, ("note", 0));
        Ok(())
    }

    #[test]
    fn multi_parent_fallback_orders_by_parent_id_not_slot_index() -> DocResult {
        // Insert parents in reverse lexicographic order so "p-z" gets a smaller u32 slot index
        // than "p-a". Fallback parent_slot must still pick "p-a" by parent ID order.
        let mut graph = TxChildGraph::with_capacity(8, true);
        let pz = graph.insert_present_block(Arc::from("p-z"));
        let pm = graph.insert_present_block(Arc::from("p-m"));
        let pa = graph.insert_present_block(Arc::from("p-a"));
        let _shared = graph.insert_present_block(Arc::from("shared"));
        assert!(pz < pa);

        let mut seen = vec![0u32; graph.block_count()];
        let (u1, _, _) = graph.wire_parent_children::<true>(
            pz,
            [Some("shared")].into_iter(),
            true,
            &mut seen,
            1,
        );
        let (u2, _, _) = graph.wire_parent_children::<true>(
            pm,
            [Some("other"), Some("shared")].into_iter(),
            true,
            &mut seen,
            2,
        );
        let (u3, _, _) = graph.wire_parent_children::<true>(
            pa,
            [Some("first"), Some("shared")].into_iter(),
            true,
            &mut seen,
            3,
        );
        assert!(u1 && !u2 && !u3);
        graph.has_multi_parent = true;

        assert_eq!(graph.parent_slot("shared")?, ("p-a", 1));
        assert_eq!(graph.parent_slot_index("shared"), None);

        // Removing "p-a" falls back to "p-m" (still lexicographically before "p-z").
        let mut rm = BTreeSet::new();
        rm.insert("p-a".to_owned());
        assert!(graph.remove_subtree("p-a", 1, &rm));
        assert_eq!(graph.parent_slot("shared")?, ("p-m", 1));
        Ok(())
    }

    #[test]
    fn dup_count_tracks_duplicate_parent_flag_idempotently() -> DocResult {
        let mut page = seed(4);
        page.inner_mut()
            .array_push(&children_target("b0"), child_values(&["b1", "b1", "b1"]))?;
        let mut graph = page.build_child_graph(true)?;
        assert!(graph.had_dups("b0"));
        assert_eq!(graph.dup_count(), 1);
        assert!(!graph.is_clean_single_parent());

        // Marking the same parent twice must not double-count.
        let b0_slot = graph.get_slot("b0").unwrap();
        graph.mark_dup_parent(b0_slot);
        assert_eq!(graph.dup_count(), 1);

        // Clearing via add_block with explicit index decrements to 0 and stays 0 on repeat clears.
        assert!(graph.add_block("fresh", Some("b0"), Some(0)));
        assert!(!graph.had_dups("b0"));
        assert_eq!(graph.dup_count(), 0);
        graph.clear_dup_parent("b0");
        assert_eq!(graph.dup_count(), 0);

        // Re-marking and deleting the parent block itself decrements dup_count cleanly.
        graph.mark_dup_parent(b0_slot);
        assert_eq!(graph.dup_count(), 1);
        let b0_pos = graph.parent_slot("b0")?.1 as usize;
        let removed = graph.removed_subtree("note", b0_pos, "b0");
        assert!(graph.remove_subtree("note", b0_pos, &removed));
        assert_eq!(graph.dup_count(), 0);
        assert!(!graph.had_dups("b0"));
        Ok(())
    }

    #[test]
    fn open_addressing_handles_heavy_collisions_and_resizing() -> DocResult {
        let mut graph = TxChildGraph::with_capacity(0, true);
        assert!(graph.add_block("root", None, None));
        assert!(graph.add_block("", Some("root"), None));
        for i in 0..256usize {
            let id = format!("block-{i:04}");
            assert!(graph.add_block(&id, Some("root"), None));
        }
        assert_eq!(graph.block_count(), 258);
        assert_eq!(graph.parent_slot("")?, ("root", 0));
        for i in 0..256usize {
            let id = format!("block-{i:04}");
            assert_eq!(graph.parent_slot(&id)?, ("root", (i + 1) as u64));
        }

        // Churn: delete and reinsert in waves to exercise tombstones, reuse, and compaction.
        for wave in 0..4usize {
            for i in (0..128usize).rev() {
                let id = format!("block-{i:04}");
                let slot = graph.child_slot("root", &id)? as usize;
                assert!(graph.remove_contiguous_leaves("root", slot, &[id]));
                assert!(graph.tombstones() <= graph.table_len() / 4);
            }
            assert_eq!(graph.block_count(), 130);
            for i in 0..128usize {
                let id = format!("block-{i:04}");
                assert!(graph.add_block(&id, Some("root"), None), "wave {wave}");
            }
            assert_eq!(graph.block_count(), 258);
        }
        assert_eq!(graph.parent_slot("block-0127")?.0, "root");
        Ok(())
    }
}

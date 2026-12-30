//! Atomic deletion of blocks and surface elements with Frame, Group, and Connector cascades.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use y_octo::{Any, SessionValue};

use super::{PageCommit, PageDocSession};
use crate::DocResult;
use crate::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind};

/// Read-only lookups over one snapshot, built in one pre-order pass.
struct SnapshotIndex<'a> {
    /// First block with each id over the root tree, then the detached subtrees.
    blocks: BTreeMap<&'a str, &'a BlockNode>,
    /// First surface block under the root that holds each element id.
    surface_owner: BTreeMap<&'a str, &'a str>,
    /// Children of the first element with each id in each indexed surface block
    /// (`None` when that element is not a `Group`).
    group_children: BTreeMap<(&'a str, &'a str), Option<&'a [String]>>,
}

impl<'a> SnapshotIndex<'a> {
    fn new(snap: &'a PageSnapshot) -> Self {
        let mut index = Self {
            blocks: BTreeMap::new(),
            surface_owner: BTreeMap::new(),
            group_children: BTreeMap::new(),
        };
        for (in_root, top) in snap
            .root
            .iter()
            .map(|root| (true, root))
            .chain(snap.detached.iter().map(|node| (false, node)))
        {
            for node in top.walk() {
                if in_root {
                    index.record_owner(node);
                }
                let Entry::Vacant(slot) = index.blocks.entry(node.id.as_str()) else {
                    continue;
                };
                slot.insert(node);
                let BlockContent::Surface { elements, .. } = &node.content else {
                    continue;
                };
                for el in elements {
                    let children = match &el.kind {
                        SurfaceElementKind::Group { children, .. } => Some(children.as_slice()),
                        _ => None,
                    };
                    index
                        .group_children
                        .entry((node.id.as_str(), el.id.as_str()))
                        .or_insert(children);
                }
            }
        }
        index
    }

    fn record_owner(&mut self, node: &'a BlockNode) {
        if let BlockContent::Surface { elements, .. } = &node.content {
            for el in elements {
                self.surface_owner
                    .entry(el.id.as_str())
                    .or_insert(node.id.as_str());
            }
        }
    }
}

struct LiveConnector<'a> {
    sid: &'a str,
    cid: &'a str,
}

fn sim_reach_without<'a>(
    graph: &'a super::ChildGraph,
    parent: &str,
    slot: usize,
    mut pending: Vec<&'a str>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if found.insert(id.to_owned())
            && let Some(children) = graph.get(id)
        {
            for (i, c) in children.iter().enumerate() {
                if id != parent || i != slot {
                    pending.push(c.as_ref());
                }
            }
        }
    }
    found
}

fn sim_removed_subtree(
    graph: &super::ChildGraph,
    parent: &str,
    slot: usize,
    root: &str,
) -> BTreeSet<String> {
    let candidates = sim_reach_without(graph, parent, slot, vec![root]);
    let mut external = Vec::new();
    for (id, children) in graph
        .iter()
        .filter(|(id, _)| !candidates.contains(id.as_ref()))
    {
        for (i, c) in children.iter().enumerate() {
            if (id.as_ref() != parent || i != slot) && candidates.contains(c.as_ref()) {
                external.push(c.as_ref());
            }
        }
    }
    if external.is_empty() {
        return candidates;
    }
    let retained = sim_reach_without(graph, parent, slot, external);
    candidates.difference(&retained).cloned().collect()
}

impl PageDocSession {
    /// Delete the given blocks and surface elements, recursively expanding any deleted
    /// `affine:frame`'s `prop:childElementIds` (`true` entries only), deduplicating ancestors,
    /// pruning deleted IDs from surviving frames, and cascading connected `Connector`s,
    /// all in one atomic undoable transaction.
    pub fn delete_blocks_and_elements_with_connectors(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_blocks_and_elements_preserving(block_ids, surface_elements, &[], now_ms)
    }

    /// Like [`Self::delete_blocks_and_elements_with_connectors`], except blocks listed in
    /// `protected_block_ids` (and their descendant subtrees) are preserved even when referenced
    /// by a deleted `Frame` or `Group`, executing the entire deletion and container pruning in a
    /// single atomic `structural_edit` (`1 PageCommit`, `1` undo step, `0` Yjs clock gap).
    pub fn delete_blocks_and_elements_preserving(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_blocks_and_elements_with_mindmap_updates(
            block_ids,
            surface_elements,
            protected_block_ids,
            &[],
            &[],
            now_ms,
        )
    }

    /// Ungroup one or more `affine:frame` blocks in a single atomic undoable transaction:
    /// clears each Frame's `prop:childElementIds` and deletes only the Frame block itself,
    /// leaving all referenced child blocks and surface elements intact.
    pub fn ungroup_frames(&mut self, frame_ids: &[&str], now_ms: u64) -> DocResult<PageCommit> {
        if frame_ids.is_empty() {
            return Ok(None);
        }
        let snap = self.read_page_snapshot_arc()?;
        let index = SnapshotIndex::new(&snap);
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut valid_frames: Vec<String> = Vec::new();
        let mut clear_frame_children: Vec<(String, Vec<String>)> = Vec::new();
        for &fid in frame_ids {
            if !seen.insert(fid) {
                continue;
            }
            let Some(node) = index.blocks.get(fid).copied() else {
                continue;
            };
            if !matches!(node.content, BlockContent::Frame { .. }) {
                continue;
            }
            valid_frames.push(fid.to_string());
            if let Some(children) = node
                .props
                .get("prop:childElementIds")
                .and_then(|v| v.as_object())
            {
                let keys: Vec<String> = children.keys().cloned().collect();
                if !keys.is_empty() {
                    clear_frame_children.push((fid.to_string(), keys));
                }
            }
        }
        if valid_frames.is_empty() {
            return Ok(None);
        }
        let frame_refs: Vec<&str> = valid_frames.iter().map(String::as_str).collect();
        self.delete_blocks_and_elements_inner(
            &frame_refs,
            &[],
            &[],
            &[],
            &[],
            false,
            &clear_frame_children,
            now_ms,
        )
    }

    /// Delete blocks and surface elements while also applying incremental MindMap `children`
    /// removals and surviving node `xywh` relayout updates in the exact same single
    /// `structural_edit` transaction (`1` undo step).
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn delete_blocks_and_elements_with_mindmap_updates(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        mindmap_removals: &[(String, String, Vec<String>)],
        relayout_xywh: &[(String, String, [f64; 4])],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_blocks_and_elements_inner(
            block_ids,
            surface_elements,
            protected_block_ids,
            mindmap_removals,
            relayout_xywh,
            true,
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn delete_blocks_and_elements_inner(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        mindmap_removals: &[(String, String, Vec<String>)],
        relayout_xywh: &[(String, String, [f64; 4])],
        expand_frame_children: bool,
        clear_frame_children: &[(String, Vec<String>)],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let snap = self.read_page_snapshot_arc()?;
        let index = SnapshotIndex::new(&snap);
        let mut all_block_ids: Vec<String> = block_ids.iter().map(|s| (*s).to_string()).collect();
        let mut all_surf: Vec<(String, String)> = surface_elements
            .iter()
            .map(|(s, e)| ((*s).to_string(), (*e).to_string()))
            .collect();
        let mut deleted_ids: BTreeSet<String> = all_block_ids
            .iter()
            .cloned()
            .chain(all_surf.iter().map(|(_, eid)| eid.clone()))
            .collect();

        // Recursively expand deleted Frames (`prop:childElementIds` true entries) and
        // deleted Groups (`SurfaceElementKind::Group.children`) to fixpoint.
        let mut b_cursor = 0;
        let mut s_cursor = 0;
        while b_cursor < all_block_ids.len() || s_cursor < all_surf.len() {
            while b_cursor < all_block_ids.len() {
                let node = index.blocks.get(all_block_ids[b_cursor].as_str()).copied();
                b_cursor += 1;
                let Some(node) = node else {
                    continue;
                };
                if !expand_frame_children || !matches!(node.content, BlockContent::Frame { .. }) {
                    continue;
                }
                let Some(children) = node
                    .props
                    .get("prop:childElementIds")
                    .and_then(|v| v.as_object())
                else {
                    continue;
                };
                for child_id in children
                    .iter()
                    .filter(|(_, v)| v.as_bool() == Some(true))
                    .map(|(k, _)| k)
                {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if index.blocks.contains_key(child_id.as_str()) {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(sid) = index.surface_owner.get(child_id.as_str()) {
                        all_surf.push(((*sid).to_string(), child_id.clone()));
                    }
                }
            }
            while s_cursor < all_surf.len() {
                let (sid, eid) = &all_surf[s_cursor];
                s_cursor += 1;
                let Some(Some(children)) = index
                    .group_children
                    .get(&(sid.as_str(), eid.as_str()))
                    .copied()
                else {
                    continue;
                };
                for child_id in children {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if index.blocks.contains_key(child_id.as_str()) {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(owner) = index.surface_owner.get(child_id.as_str()) {
                        all_surf.push(((*owner).to_string(), child_id.clone()));
                    }
                }
            }
        }

        if !protected_block_ids.is_empty() {
            let mut protected_set: BTreeSet<&str> = BTreeSet::new();
            for &pid in protected_block_ids {
                protected_set.insert(pid);
                if let Some(pnode) = index.blocks.get(pid) {
                    for sub in pnode.walk() {
                        protected_set.insert(sub.id.as_str());
                    }
                }
            }
            deleted_ids.retain(|id| !protected_set.contains(id.as_str()));
            all_block_ids.retain(|id| !protected_set.contains(id.as_str()));
        }

        if all_block_ids.is_empty() && all_surf.is_empty() {
            return Ok(None);
        }

        // Parents of each child sorted by id, so removals stay deterministic.
        let mut block_parent_removals: Vec<(String, String)> = Vec::new();
        let mut removed_blocks: BTreeSet<String> = BTreeSet::new();
        if !all_block_ids.is_empty() {
            let mut sim_graph = self.child_graph()?;
            {
                let mut parents_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for (parent, children) in &sim_graph {
                    for child in children {
                        parents_of
                            .entry(child.as_ref())
                            .or_default()
                            .push(parent.as_ref());
                    }
                }
                for parents in parents_of.values_mut() {
                    if parents.len() > 1 {
                        crate::wasm_sort::sort_unstable(parents);
                    }
                }
                let mut removal_seen: BTreeSet<(&str, &str)> = BTreeSet::new();
                let mut visited: BTreeSet<&str> = BTreeSet::new();
                let mut stack: Vec<&str> = Vec::new();
                for bid in &all_block_ids {
                    visited.clear();
                    stack.clear();
                    stack.push(bid.as_str());
                    let mut has_deleted_ancestor = false;
                    while let Some(cur) = stack.pop() {
                        if !visited.insert(cur) {
                            continue;
                        }
                        for &p in parents_of.get(cur).into_iter().flatten() {
                            if deleted_ids.contains(p) {
                                has_deleted_ancestor = true;
                                break;
                            }
                            stack.push(p);
                        }
                        if has_deleted_ancestor {
                            break;
                        }
                    }
                    if has_deleted_ancestor {
                        continue;
                    }
                    for &p in parents_of.get(bid.as_str()).into_iter().flatten() {
                        if !deleted_ids.contains(p) && removal_seen.insert((bid.as_str(), p)) {
                            block_parent_removals.push((bid.clone(), p.to_string()));
                        }
                    }
                }
            }

            // Evolve `sim_graph` step-by-step in exact removal order so multi-parent DAG blocks
            // removed across multiple parents mirror `delete_block_subtree` accurately.
            for (bid, parent_id) in &block_parent_removals {
                let Some(slot) = sim_graph
                    .get(parent_id.as_str())
                    .and_then(|children| children.iter().position(|c| c.as_ref() == bid.as_str()))
                else {
                    continue;
                };
                let step_removed = sim_removed_subtree(&sim_graph, parent_id, slot, bid);
                if let Some(children) = sim_graph.get_mut(parent_id.as_str()) {
                    children.remove(slot);
                }
                for r in step_removed {
                    sim_graph.remove(r.as_str());
                    removed_blocks.insert(r);
                }
            }
        }

        let deleted_surf_set: BTreeSet<(&str, &str)> = all_surf
            .iter()
            .map(|(sid, eid)| (sid.as_str(), eid.as_str()))
            .collect();
        let mut was_live_before: BTreeSet<&str> = BTreeSet::new();
        let mut live_counts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut connectors: Vec<LiveConnector<'_>> = Vec::new();
        let mut endpoint_to_conns: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut surviving_frames: Vec<&BlockNode> = Vec::new();

        for node in snap
            .root
            .iter()
            .flat_map(BlockNode::walk)
            .chain(snap.detached.iter().flat_map(BlockNode::walk))
        {
            let node_id = node.id.as_str();
            was_live_before.insert(node_id);
            let node_survives = !removed_blocks.contains(node_id);
            if node_survives {
                *live_counts.entry(node_id).or_insert(0) += 1;
                if matches!(node.content, BlockContent::Frame { .. }) {
                    surviving_frames.push(node);
                }
            }
            if let BlockContent::Surface { elements, .. } = &node.content {
                for el in elements {
                    let el_id = el.id.as_str();
                    was_live_before.insert(el_id);
                    if !node_survives || deleted_surf_set.contains(&(node_id, el_id)) {
                        continue;
                    }
                    *live_counts.entry(el_id).or_insert(0) += 1;
                    if let SurfaceElementKind::Connector(c) = &el.kind {
                        let idx = connectors.len();
                        connectors.push(LiveConnector {
                            sid: node_id,
                            cid: el_id,
                        });
                        let src = c.source.id.as_deref();
                        let tgt = c.target.id.as_deref();
                        if let Some(id) = src {
                            endpoint_to_conns.entry(id).or_default().push(idx);
                        }
                        if let Some(id) = tgt
                            && Some(id) != src
                        {
                            endpoint_to_conns.entry(id).or_default().push(idx);
                        }
                    }
                }
            }
        }

        let mut cascade_connectors: Vec<(String, String)> = Vec::new();
        if !endpoint_to_conns.is_empty() {
            let mut conn_alive = vec![true; connectors.len()];
            let mut newly_gone: Vec<&str> = endpoint_to_conns
                .keys()
                .copied()
                .filter(|&id| was_live_before.contains(id) && !live_counts.contains_key(id))
                .collect();
            let mut wave_hits: Vec<usize> = Vec::new();
            while !newly_gone.is_empty() {
                wave_hits.clear();
                for gone_id in &newly_gone {
                    if let Some(indices) = endpoint_to_conns.get(gone_id) {
                        for &idx in indices {
                            if conn_alive[idx] {
                                conn_alive[idx] = false;
                                wave_hits.push(idx);
                            }
                        }
                    }
                }
                if wave_hits.is_empty() {
                    break;
                }
                crate::wasm_sort::sort_unstable(&mut wave_hits);
                let mut next_newly_gone: Vec<&str> = Vec::new();
                for &idx in &wave_hits {
                    let conn = &connectors[idx];
                    cascade_connectors.push((conn.sid.to_string(), conn.cid.to_string()));
                    if let Some(cnt) = live_counts.get_mut(conn.cid)
                        && *cnt > 0
                    {
                        *cnt -= 1;
                        if *cnt == 0 {
                            next_newly_gone.push(conn.cid);
                        }
                    }
                }
                newly_gone = next_newly_gone;
            }
        }

        let mut frame_prunes: Vec<(String, Vec<String>)> = Vec::new();
        for node in surviving_frames {
            let Some(children) = node
                .props
                .get("prop:childElementIds")
                .and_then(|v| v.as_object())
            else {
                continue;
            };
            let removes: Vec<String> = children
                .iter()
                .filter(|(k, v)| {
                    v.as_bool() == Some(true)
                        && was_live_before.contains(k.as_str())
                        && live_counts.get(k.as_str()).copied().unwrap_or(0) == 0
                })
                .map(|(k, _)| k.clone())
                .collect();
            if !removes.is_empty() {
                frame_prunes.push((node.id.clone(), removes));
            }
        }

        let mindmap_removals = mindmap_removals.to_vec();
        let relayout_xywh = relayout_xywh.to_vec();
        let clear_frame_children = clear_frame_children.to_vec();
        self.structural_edit(now_ms, move |page| {
            for (fid, removes) in &clear_frame_children {
                page.apply_frame_child_element_ids_delta(fid, &[], removes)?;
            }
            for (sid, eid) in &all_surf {
                page.remove_surface_element(sid, eid, now_ms)?;
            }
            for (bid, parent_id) in &block_parent_removals {
                page.delete_block_subtree(parent_id, bid, now_ms)?;
            }
            for (sid, mm_id, removes) in &mindmap_removals {
                page.apply_mindmap_children_delta(sid, mm_id, &[], removes)?;
            }
            for (sid, nid, xywh) in &relayout_xywh {
                page.set_surface_element_field(
                    sid,
                    nid,
                    "xywh",
                    SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                    now_ms,
                )?;
            }
            for (sid, eid) in &cascade_connectors {
                page.remove_surface_element(sid, eid, now_ms)?;
            }
            for (fid, removes) in &frame_prunes {
                page.apply_frame_child_element_ids_delta(fid, &[], removes)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::PageDocSession;
    use crate::read::BlockContent;
    use crate::schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec};
    use y_octo::{Any, SessionValue};

    fn shape(seed: i32) -> SurfaceElementSpec {
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[0,0,10,10]".into(),
            seed,
            filled: false,
            text: None,
        }
    }

    fn group(seed: i32, children: &[&str]) -> SurfaceElementSpec {
        SurfaceElementSpec::Group {
            title: format!("G{seed}"),
            seed,
            children: children.iter().map(|id| (*id).to_string()).collect(),
        }
    }

    /// Nested groups that share a child and reference each other in a cycle, inside a frame,
    /// with a connector to a survivor and a note that both a group and the frame hold.
    fn nested_groups() -> PageDocSession {
        let mut page = PageDocSession::new("canvas", 7).unwrap();
        page.structural_edit(1, |page| {
            page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            page.add_block(
                "frame",
                BlockSpec::Frame {
                    title: "F".into(),
                    xywh: None,
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            for (i, (id, spec)) in [
                ("s1", shape(1)),
                ("s2", shape(2)),
                ("keep", shape(3)),
                ("inner", group(4, &["s2", "outer"])),
                ("twin", group(5, &["s2", "inner"])),
                ("outer", group(6, &["inner", "twin", "s1", "note"])),
                (
                    "wire",
                    SurfaceElementSpec::Connector {
                        mode: 0,
                        seed: 7,
                        source: ConnectorEndpointSpec::element("s1", None),
                        target: ConnectorEndpointSpec::element("keep", None),
                        text: None,
                        label_xywh: None,
                    },
                ),
            ]
            .into_iter()
            .enumerate()
            {
                page.add_surface_element("surf", id, &format!("a{i}"), spec, 1)?;
            }
            page.set_block_prop(
                "frame",
                "prop:childElementIds",
                SessionValue::Map(
                    ["outer", "keep", "note"]
                        .into_iter()
                        .map(|id| (id.to_string(), SessionValue::Any(Any::True)))
                        .collect(),
                ),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        page
    }

    fn surface_ids(page: &PageDocSession) -> Vec<String> {
        let snap = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Surface { elements, .. }) =
            snap.block("surf").map(|node| &node.content)
        else {
            return Vec::new();
        };
        let mut ids: Vec<String> = elements.iter().map(|el| el.id.clone()).collect();
        ids.sort();
        ids
    }

    #[test]
    fn group_cascade_follows_shared_and_cyclic_children_once_in_one_undo_step() {
        let all = ["inner", "keep", "outer", "s1", "s2", "twin", "wire"];
        let cases: [(&str, &[&str], &[&str], &[&str], &[&str], Option<&[&str]>); 5] = [
            (
                "outer group",
                &[],
                &["outer"],
                &[],
                &["keep"],
                Some(&["keep"]),
            ),
            (
                "cycle entry",
                &[],
                &["inner"],
                &[],
                &["keep"],
                Some(&["keep"]),
            ),
            (
                "protected note",
                &[],
                &["outer"],
                &["note"],
                &["keep"],
                Some(&["keep", "note"]),
            ),
            ("frame", &["frame"], &[], &[], &[], None),
            (
                "leaf",
                &[],
                &["s2"],
                &[],
                &["inner", "keep", "outer", "s1", "twin", "wire"],
                Some(&["keep", "note", "outer"]),
            ),
        ];
        for (case, blocks, elements, protected, surviving, frame_members) in cases {
            let mut page = nested_groups();
            let surface: Vec<(&str, &str)> = elements.iter().map(|id| ("surf", *id)).collect();
            let commit = page
                .delete_blocks_and_elements_preserving(blocks, &surface, protected, 10)
                .unwrap();
            assert!(commit.is_some(), "{case}");
            assert_eq!(surface_ids(&page), surviving, "{case}");
            let snap = page.read_page_snapshot().unwrap();
            let note_kept = frame_members.is_some_and(|ids| ids.contains(&"note"));
            assert_eq!(snap.block("note").is_some(), note_kept, "{case}");
            let members = snap.block("frame").map(|frame| {
                let mut ids: Vec<&str> = frame.props["prop:childElementIds"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(id, _)| id.as_str())
                    .collect();
                ids.sort();
                ids
            });
            assert_eq!(members.as_deref(), frame_members, "{case}");

            page.undo().unwrap().unwrap();
            assert_eq!(surface_ids(&page), all, "{case}");
            assert!(
                page.read_page_snapshot().unwrap().block("note").is_some(),
                "{case}"
            );
        }
    }

    fn connector(seed: i32, src: &str, tgt: &str) -> SurfaceElementSpec {
        SurfaceElementSpec::Connector {
            mode: 0,
            seed,
            source: ConnectorEndpointSpec::element(src, None),
            target: ConnectorEndpointSpec::element(tgt, None),
            text: None,
            label_xywh: None,
        }
    }

    fn reference_delete_baseline(
        page: &mut PageDocSession,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        now_ms: u64,
    ) -> crate::DocResult<super::PageCommit> {
        use super::SnapshotIndex;
        use crate::read::{BlockNode, PageSnapshot, SurfaceElementKind};
        use std::collections::{BTreeMap, BTreeSet};

        let snap = page.read_page_snapshot()?;
        let index = SnapshotIndex::new(&snap);
        let mut all_block_ids: Vec<String> = block_ids.iter().map(|s| (*s).to_string()).collect();
        let mut all_surf: Vec<(String, String)> = surface_elements
            .iter()
            .map(|(s, e)| ((*s).to_string(), (*e).to_string()))
            .collect();
        let mut deleted_ids: BTreeSet<String> = all_block_ids
            .iter()
            .cloned()
            .chain(all_surf.iter().map(|(_, eid)| eid.clone()))
            .collect();
        let mut b_cursor = 0;
        let mut s_cursor = 0;
        while b_cursor < all_block_ids.len() || s_cursor < all_surf.len() {
            while b_cursor < all_block_ids.len() {
                let node = index.blocks.get(all_block_ids[b_cursor].as_str()).copied();
                b_cursor += 1;
                let Some(node) = node else { continue };
                if !matches!(node.content, BlockContent::Frame { .. }) {
                    continue;
                }
                let Some(children) = node
                    .props
                    .get("prop:childElementIds")
                    .and_then(|v| v.as_object())
                else {
                    continue;
                };
                for child_id in children
                    .iter()
                    .filter(|(_, v)| v.as_bool() == Some(true))
                    .map(|(k, _)| k)
                {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if index.blocks.contains_key(child_id.as_str()) {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(sid) = index.surface_owner.get(child_id.as_str()) {
                        all_surf.push(((*sid).to_string(), child_id.clone()));
                    }
                }
            }
            while s_cursor < all_surf.len() {
                let (sid, eid) = &all_surf[s_cursor];
                s_cursor += 1;
                let Some(Some(children)) = index
                    .group_children
                    .get(&(sid.as_str(), eid.as_str()))
                    .copied()
                else {
                    continue;
                };
                for child_id in children {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if index.blocks.contains_key(child_id.as_str()) {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(owner) = index.surface_owner.get(child_id.as_str()) {
                        all_surf.push(((*owner).to_string(), child_id.clone()));
                    }
                }
            }
        }
        if !protected_block_ids.is_empty() {
            let mut protected_set: BTreeSet<&str> = BTreeSet::new();
            for &pid in protected_block_ids {
                protected_set.insert(pid);
                if let Some(pnode) = index.blocks.get(pid) {
                    for sub in pnode.walk() {
                        protected_set.insert(sub.id.as_str());
                    }
                }
            }
            deleted_ids.retain(|id| !protected_set.contains(id.as_str()));
            all_block_ids.retain(|id| !protected_set.contains(id.as_str()));
        }
        if all_block_ids.is_empty() && all_surf.is_empty() {
            return Ok(None);
        }
        let mut was_live_before = BTreeSet::new();
        for node in snap
            .root
            .iter()
            .flat_map(BlockNode::walk)
            .chain(snap.detached.iter().flat_map(BlockNode::walk))
        {
            was_live_before.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                for el in elements {
                    was_live_before.insert(el.id.clone());
                }
            }
        }
        let graph = page.child_graph()?;
        let mut parents_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (parent, children) in &graph {
            for child in children {
                parents_of
                    .entry(child.as_ref())
                    .or_default()
                    .push(parent.as_ref());
            }
        }
        let mut block_parent_removals: Vec<(String, String)> = Vec::new();
        let mut removal_seen: BTreeSet<(&str, &str)> = BTreeSet::new();
        for bid in &all_block_ids {
            let mut visited = BTreeSet::new();
            let mut stack: Vec<&str> = vec![bid.as_str()];
            let mut has_deleted_ancestor = false;
            while let Some(cur) = stack.pop() {
                if !visited.insert(cur) {
                    continue;
                }
                for &p in parents_of.get(cur).into_iter().flatten() {
                    if deleted_ids.contains(p) {
                        has_deleted_ancestor = true;
                        break;
                    }
                    stack.push(p);
                }
                if has_deleted_ancestor {
                    break;
                }
            }
            if has_deleted_ancestor {
                continue;
            }
            for &p in parents_of.get(bid.as_str()).into_iter().flatten() {
                if !deleted_ids.contains(p) && removal_seen.insert((bid.as_str(), p)) {
                    block_parent_removals.push((bid.clone(), p.to_string()));
                }
            }
        }
        page.structural_edit(now_ms, move |p| {
            for (sid, eid) in &all_surf {
                p.remove_surface_element(sid, eid, now_ms)?;
            }
            for (bid, parent_id) in &block_parent_removals {
                p.delete_block_subtree(parent_id, bid, now_ms)?;
            }
            let collect_live = |s: &PageSnapshot| {
                let mut live = BTreeSet::new();
                for n in s
                    .root
                    .iter()
                    .flat_map(BlockNode::walk)
                    .chain(s.detached.iter().flat_map(BlockNode::walk))
                {
                    live.insert(n.id.clone());
                    if let BlockContent::Surface { elements, .. } = &n.content {
                        for el in elements {
                            live.insert(el.id.clone());
                        }
                    }
                }
                live
            };
            loop {
                let after = p.read_page_snapshot()?;
                let live_now = collect_live(&after);
                let mut next_connectors: Vec<(String, String)> = Vec::new();
                for node in after
                    .root
                    .iter()
                    .flat_map(BlockNode::walk)
                    .chain(after.detached.iter().flat_map(BlockNode::walk))
                {
                    if let BlockContent::Surface { elements, .. } = &node.content {
                        for el in elements {
                            if let SurfaceElementKind::Connector(c) = &el.kind {
                                let src_gone = c.source.id.as_deref().is_some_and(|id| {
                                    was_live_before.contains(id) && !live_now.contains(id)
                                });
                                let tgt_gone = c.target.id.as_deref().is_some_and(|id| {
                                    was_live_before.contains(id) && !live_now.contains(id)
                                });
                                if src_gone || tgt_gone {
                                    next_connectors.push((node.id.clone(), el.id.clone()));
                                }
                            }
                        }
                    }
                }
                if next_connectors.is_empty() {
                    for node in after
                        .root
                        .iter()
                        .flat_map(BlockNode::walk)
                        .chain(after.detached.iter().flat_map(BlockNode::walk))
                    {
                        if !matches!(node.content, BlockContent::Frame { .. }) {
                            continue;
                        }
                        if let Some(children) = node
                            .props
                            .get("prop:childElementIds")
                            .and_then(|v| v.as_object())
                        {
                            let removes: Vec<String> = children
                                .iter()
                                .filter(|(k, v)| {
                                    v.as_bool() == Some(true)
                                        && was_live_before.contains(*k)
                                        && !live_now.contains(*k)
                                })
                                .map(|(k, _)| k.clone())
                                .collect();
                            if !removes.is_empty() {
                                p.apply_frame_child_element_ids_delta(&node.id, &[], &removes)?;
                            }
                        }
                    }
                    break;
                }
                for (sid, eid) in &next_connectors {
                    p.remove_surface_element(sid, eid, now_ms)?;
                }
            }
            Ok(())
        })
    }

    fn build_adversarial_page() -> PageDocSession {
        use y_octo::{TypePath, TypeTarget};

        let mut page = PageDocSession::new("adv", 1).unwrap();
        page.structural_edit(1, |p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "Adv".into(),
                },
                None,
                None,
                1,
            )?;
            p.add_block("surf1", BlockSpec::Surface, Some("root"), None, 1)?;
            p.add_block("surf2", BlockSpec::Surface, Some("root"), None, 1)?;
            p.add_block(
                "note_a",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            p.add_block(
                "note_b",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            p.add_block(
                "shared_p",
                BlockSpec::Paragraph {
                    paragraph_type: crate::schema::ParagraphType::Text,
                    text: "shared".into(),
                },
                Some("note_a"),
                None,
                1,
            )?;
            p.inner_mut().array_push(
                &TypeTarget::Path(TypePath::root("blocks").key("note_b").key("sys:children")),
                vec![SessionValue::Any(Any::String("shared_p".into()))],
            )?;
            p.add_block(
                "twin_id",
                BlockSpec::Note { xywh: None },
                Some("note_a"),
                None,
                1,
            )?;
            p.add_block(
                "frame",
                BlockSpec::Frame {
                    title: "F".into(),
                    xywh: None,
                    presentation_index: None,
                },
                Some("surf1"),
                None,
                1,
            )?;
            // Detached subtree: det_parent -> det_child
            p.add_block("det_parent", BlockSpec::Note { xywh: None }, None, None, 1)?;
            p.add_block(
                "det_child",
                BlockSpec::Paragraph {
                    paragraph_type: crate::schema::ParagraphType::Text,
                    text: "detached child".into(),
                },
                Some("det_parent"),
                None,
                1,
            )?;

            for (i, (id, spec)) in [
                ("s1", shape(1)),
                ("s2", shape(2)),
                ("keep", shape(3)),
                ("dup_el", shape(4)),
                ("twin_id", shape(5)),
                ("c1", connector(10, "s1", "keep")),
                ("c2", connector(11, "keep", "c1")),
                ("c3", connector(12, "c2", "keep")),
                ("c_both", connector(13, "s1", "s2")),
                ("c_self_alive", connector(14, "c_self_alive", "keep")),
                ("c_self_dead", connector(15, "c_self_dead", "s1")),
                ("c_shared", connector(16, "shared_p", "keep")),
                ("c_shared_2", connector(17, "c_shared", "keep")),
                ("c_dup", connector(18, "dup_el", "keep")),
                ("c_twin", connector(19, "twin_id", "keep")),
            ]
            .into_iter()
            .enumerate()
            {
                p.add_surface_element("surf1", id, &format!("a{i:02}"), spec, 1)?;
            }
            for (i, (id, spec)) in [
                ("dup_el", shape(20)),
                ("c_cross", connector(21, "s1", "keep")),
            ]
            .into_iter()
            .enumerate()
            {
                p.add_surface_element("surf2", id, &format!("b{i:02}"), spec, 1)?;
            }
            p.set_block_prop(
                "frame",
                "prop:childElementIds",
                SessionValue::Map(vec![
                    ("note_a".into(), SessionValue::Any(Any::True)),
                    ("note_b".into(), SessionValue::Any(Any::True)),
                    ("shared_p".into(), SessionValue::Any(Any::True)),
                    ("c_shared".into(), SessionValue::Any(Any::True)),
                    ("c_shared_2".into(), SessionValue::Any(Any::True)),
                    ("s1".into(), SessionValue::Any(Any::False)),
                    ("c_cross".into(), SessionValue::Any(Any::True)),
                    ("det_parent".into(), SessionValue::Any(Any::True)),
                    ("det_child".into(), SessionValue::Any(Any::True)),
                    ("ghost_never_live".into(), SessionValue::Any(Any::True)),
                ]),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        page
    }

    #[test]
    fn adversarial_cascades_match_reference_snapshot_update_and_undo_redo() {
        let cases: [(&str, &[&str], &[(&str, &str)], &[&str]); 9] = [
            ("multi_parent_one_survives", &["note_a"], &[], &[]),
            ("multi_parent_both_deleted", &["note_a", "note_b"], &[], &[]),
            (
                "cross_surface_dup_and_missing",
                &[],
                &[
                    ("surf1", "dup_el"),
                    ("surf1", "dup_el"),
                    ("surf1", "nonexistent"),
                ],
                &[],
            ),
            (
                "cross_surface_both_deleted",
                &[],
                &[("surf1", "dup_el"), ("surf2", "dup_el")],
                &[],
            ),
            ("block_element_same_id", &[], &[("surf1", "twin_id")], &[]),
            (
                "three_hop_dual_endpoint_self_loop",
                &[],
                &[("surf1", "s1"), ("surf1", "s2")],
                &[],
            ),
            ("delete_entire_surface", &["surf1"], &[], &[]),
            (
                "detached_child_deleted_parent_kept",
                &["det_parent", "det_child"],
                &[],
                &[],
            ),
            (
                "protected_frame_and_detached",
                &["frame", "det_parent", "det_child"],
                &[("surf1", "s1")],
                &["note_a", "shared_p"],
            ),
        ];
        let base = build_adversarial_page();
        let pre_json = base.export_doc_json().unwrap();
        let base_update = base.encode_update_v1().unwrap();
        for (name, blocks, elems, protected) in cases {
            let mut opt = PageDocSession::new("adv", 42).unwrap();
            opt.apply_remote_update_v1(&base_update).unwrap();
            let pre_snap = opt.read_page_snapshot().unwrap();
            let mut ref_page = PageDocSession::new("adv", 42).unwrap();
            ref_page.apply_remote_update_v1(&base_update).unwrap();

            let opt_commit = opt
                .delete_blocks_and_elements_preserving(blocks, elems, protected, 50)
                .unwrap();
            let ref_commit =
                reference_delete_baseline(&mut ref_page, blocks, elems, protected, 50).unwrap();

            assert_eq!(opt_commit.is_some(), ref_commit.is_some(), "{name}");
            let opt_snap = opt.read_page_snapshot().unwrap();
            let ref_snap = ref_page.read_page_snapshot().unwrap();
            assert_eq!(opt_snap, ref_snap, "{name} snapshot");
            assert_eq!(
                opt.export_doc_json().unwrap(),
                ref_page.export_doc_json().unwrap(),
                "{name} doc_json"
            );
            assert_eq!(
                opt.encode_state_vector_v1().unwrap(),
                ref_page.encode_state_vector_v1().unwrap(),
                "{name} state_vector"
            );

            if let (Some(oc), Some(rc)) = (opt_commit.as_ref(), ref_commit.as_ref()) {
                let mut rep_opt = PageDocSession::new("adv", 99).unwrap();
                rep_opt.apply_remote_update_v1(&base_update).unwrap();
                rep_opt.apply_remote_update_v1(&oc.update).unwrap();
                let mut rep_ref = PageDocSession::new("adv", 99).unwrap();
                rep_ref.apply_remote_update_v1(&base_update).unwrap();
                rep_ref.apply_remote_update_v1(&rc.update).unwrap();
                assert_eq!(
                    rep_opt.read_page_snapshot().unwrap(),
                    rep_ref.read_page_snapshot().unwrap(),
                    "{name} replica snapshot"
                );
                assert_eq!(
                    rep_opt.export_doc_json().unwrap(),
                    rep_ref.export_doc_json().unwrap(),
                    "{name} replica doc_json"
                );
            }

            if opt_commit.is_some() {
                opt.undo().unwrap().unwrap();
                ref_page.undo().unwrap().unwrap();
                assert_eq!(
                    opt.export_doc_json().unwrap(),
                    pre_json,
                    "{name} undo doc_json"
                );
                assert_eq!(
                    opt.read_page_snapshot().unwrap(),
                    ref_page.read_page_snapshot().unwrap(),
                    "{name} undo vs ref"
                );
                if !blocks.contains(&"surf1") {
                    assert_eq!(opt.read_page_snapshot().unwrap(), pre_snap, "{name} undo");
                }
                opt.redo().unwrap().unwrap();
                ref_page.redo().unwrap().unwrap();
                assert_eq!(
                    opt.read_page_snapshot().unwrap(),
                    ref_page.read_page_snapshot().unwrap(),
                    "{name} redo vs ref"
                );
                assert_eq!(opt.read_page_snapshot().unwrap(), opt_snap, "{name} redo");
            }
        }
    }

    #[test]
    fn ungroup_frames_preserves_all_children_and_roundtrips_undo_redo() {
        let mut page = PageDocSession::new("ungroup", 17).unwrap();
        page.structural_edit(1, |page| {
            page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)?;
            page.add_block(
                "note1",
                BlockSpec::Note {
                    xywh: Some("[10,10,200,120]".into()),
                },
                Some("root"),
                None,
                1,
            )?;
            page.add_block(
                "inner-frame",
                BlockSpec::Frame {
                    title: "Inner".into(),
                    xywh: Some("[0,0,300,200]".into()),
                    presentation_index: Some("a0".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            page.add_block(
                "outer-frame",
                BlockSpec::Frame {
                    title: "Outer".into(),
                    xywh: Some("[-40,-40,400,300]".into()),
                    presentation_index: Some("a1".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            page.add_surface_element("surf", "s1", "a0", shape(1), 1)?;
            page.add_surface_element("surf", "s2", "a1", shape(2), 1)?;
            page.add_surface_element(
                "surf",
                "c1",
                "a2",
                SurfaceElementSpec::Connector {
                    mode: 1,
                    source: ConnectorEndpointSpec {
                        id: Some("s1".into()),
                        position: None,
                    },
                    target: ConnectorEndpointSpec {
                        id: Some("s2".into()),
                        position: None,
                    },
                    seed: 3,
                    text: None,
                    label_xywh: None,
                },
                1,
            )?;
            page.add_surface_element(
                "surf",
                "b1",
                "a3",
                SurfaceElementSpec::Brush {
                    xywh: "[20,20,40,40]".into(),
                    points: vec![vec![0.0, 0.0], vec![40.0, 40.0]],
                    seed: 4,
                },
                1,
            )?;
            page.apply_frame_child_element_ids_delta(
                "inner-frame",
                &["note1".into(), "s1".into()],
                &[],
            )?;
            page.apply_frame_child_element_ids_delta(
                "outer-frame",
                &[
                    "inner-frame".into(),
                    "note1".into(),
                    "s1".into(),
                    "s2".into(),
                    "c1".into(),
                    "b1".into(),
                ],
                &[],
            )?;
            Ok(())
        })
        .unwrap();
        let _ = page.stop_capturing();
        let before_snap = page.read_page_snapshot().unwrap();

        // 1. Ungroup outer frame: outer-frame removed, inner-frame + note1 + s1/s2/c1/b1 intact.
        let commit = page.ungroup_frames(&["outer-frame"], 10).unwrap();
        assert!(commit.is_some());
        let after = page.read_page_snapshot().unwrap();
        assert!(after.block("outer-frame").is_none());
        assert!(after.block("inner-frame").is_some());
        assert!(after.block("note1").is_some());
        let surf_ids: Vec<&str> = match &after.block("surf").unwrap().content {
            BlockContent::Surface { elements, .. } => {
                elements.iter().map(|e| e.id.as_str()).collect()
            }
            _ => panic!("expected surface"),
        };
        for expected in ["s1", "s2", "c1", "b1"] {
            assert!(
                surf_ids.contains(&expected),
                "ungroup must preserve surface element {expected}"
            );
        }

        // 2. Single Undo restores outer-frame and its prop:childElementIds verbatim.
        assert!(page.undo().unwrap().is_some());
        let undone = page.read_page_snapshot().unwrap();
        assert_eq!(undone, before_snap);
        let restored_children = undone
            .block("outer-frame")
            .unwrap()
            .props
            .get("prop:childElementIds")
            .and_then(|v| v.as_object())
            .unwrap();
        assert_eq!(restored_children.len(), 6);

        // 3. Single Redo removes outer-frame again while preserving every child.
        assert!(page.redo().unwrap().is_some());
        let redone = page.read_page_snapshot().unwrap();
        assert!(redone.block("outer-frame").is_none());
        assert!(redone.block("inner-frame").is_some());
        assert!(redone.block("note1").is_some());

        // 4. Undo back to both frames, then multi-frame ungroup removes both frames and keeps all children.
        assert!(page.undo().unwrap().is_some());
        let _ = page.stop_capturing();
        assert!(
            page.ungroup_frames(&["outer-frame", "inner-frame"], 20)
                .unwrap()
                .is_some()
        );
        let after_multi = page.read_page_snapshot().unwrap();
        assert!(after_multi.block("outer-frame").is_none());
        assert!(after_multi.block("inner-frame").is_none());
        assert!(after_multi.block("note1").is_some());
        let surf_ids_multi: Vec<&str> = match &after_multi.block("surf").unwrap().content {
            BlockContent::Surface { elements, .. } => {
                elements.iter().map(|e| e.id.as_str()).collect()
            }
            _ => panic!("expected surface"),
        };
        for expected in ["s1", "s2", "c1", "b1"] {
            assert!(surf_ids_multi.contains(&expected));
        }

        // 5. Undo back and verify normal Delete still cascades Frame children as before.
        assert!(page.undo().unwrap().is_some());
        let _ = page.stop_capturing();
        assert!(
            page.delete_blocks_and_elements_with_connectors(&["outer-frame"], &[], 30)
                .unwrap()
                .is_some()
        );
        let after_delete = page.read_page_snapshot().unwrap();
        assert!(after_delete.block("outer-frame").is_none());
        assert!(after_delete.block("inner-frame").is_none());
        assert!(after_delete.block("note1").is_none());
    }
}

//! Atomic deletion of blocks and surface elements with Frame, Group, and Connector cascades.

use std::collections::{HashMap, HashSet, hash_map::Entry};

use y_octo::{Any, SessionValue};

use super::{PageCommit, PageDocSession};
use crate::DocResult;
use crate::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind};

/// Read-only lookups over one snapshot, built in one pre-order pass.
struct SnapshotIndex<'a> {
    /// First block with each id over the root tree, then the detached subtrees.
    blocks: HashMap<&'a str, &'a BlockNode>,
    /// First surface block under the root that holds each element id.
    surface_owner: HashMap<&'a str, &'a str>,
    /// Children of the first element with each id in each indexed surface block
    /// (`None` when that element is not a `Group`).
    group_children: HashMap<(&'a str, &'a str), Option<&'a [String]>>,
}

impl<'a> SnapshotIndex<'a> {
    fn new(snap: &'a PageSnapshot) -> Self {
        let mut index = Self {
            blocks: HashMap::new(),
            surface_owner: HashMap::new(),
            group_children: HashMap::new(),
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
        let snap = self.read_page_snapshot()?;
        let index = SnapshotIndex::new(&snap);
        let mut all_block_ids: Vec<String> = block_ids.iter().map(|s| (*s).to_string()).collect();
        let mut all_surf: Vec<(String, String)> = surface_elements
            .iter()
            .map(|(s, e)| ((*s).to_string(), (*e).to_string()))
            .collect();
        let mut deleted_ids: HashSet<String> = all_block_ids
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
            let mut protected_set: HashSet<&str> = HashSet::new();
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

        let mut was_live_before = HashSet::new();
        for node in snap
            .root
            .iter()
            .flat_map(|r| r.walk())
            .chain(snap.detached.iter().flat_map(|n| n.walk()))
        {
            was_live_before.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                for el in elements {
                    was_live_before.insert(el.id.clone());
                }
            }
        }

        // Parents of each child in `ChildGraph` (`BTreeMap`) order, so removals stay deterministic.
        let graph = self.child_graph()?;
        let mut parents_of: HashMap<&str, Vec<&str>> = HashMap::new();
        for (parent, children) in &graph {
            for child in children {
                parents_of
                    .entry(child.as_str())
                    .or_default()
                    .push(parent.as_str());
            }
        }
        let mut block_parent_removals: Vec<(String, String)> = Vec::new();
        let mut removal_seen: HashSet<(&str, &str)> = HashSet::new();
        for bid in &all_block_ids {
            let mut visited = HashSet::new();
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

        let mindmap_removals = mindmap_removals.to_vec();
        let relayout_xywh = relayout_xywh.to_vec();
        self.structural_edit(now_ms, move |page| {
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

            let collect_live = |s: &PageSnapshot| {
                let mut live = HashSet::new();
                for n in s
                    .root
                    .iter()
                    .flat_map(|r| r.walk())
                    .chain(s.detached.iter().flat_map(|d| d.walk()))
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
                let after = page.read_page_snapshot()?;
                let live_now = collect_live(&after);
                let mut next_connectors: Vec<(String, String)> = Vec::new();
                for node in after
                    .root
                    .iter()
                    .flat_map(|r| r.walk())
                    .chain(after.detached.iter().flat_map(|d| d.walk()))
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
                        .flat_map(|r| r.walk())
                        .chain(after.detached.iter().flat_map(|d| d.walk()))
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
                                page.apply_frame_child_element_ids_delta(&node.id, &[], &removes)?;
                            }
                        }
                    }
                    break;
                }
                for (sid, eid) in &next_connectors {
                    page.remove_surface_element(sid, eid, now_ms)?;
                }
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
}

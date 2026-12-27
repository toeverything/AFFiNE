//! Sequential rolling-cursor ungroup planning for Edgeless `Group` elements.
//!
//! Matches BlockSuite `ungroupCommand` semantics so ungrouping two or more adjacent (or nested)
//! groups in a single transaction produces strictly monotonic, collision-free fractional indices
//! that stay ordered before any following sibling.

use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::{
    DocResult,
    fractional_index::generate_n_keys_between,
    read::{BlockContent, NoteDisplayMode, PageSnapshot, SurfaceElementKind},
    session::PageDocSession,
};
use y_octo::{Any, SessionValue};

#[derive(Clone, Debug)]
pub(super) struct UngroupChildUpdate {
    pub id: String,
    pub is_block: bool,
    pub surface_id: Option<String>,
    pub new_index: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct UngroupPlan {
    pub group_surface_id: String,
    pub group_id: String,
    pub parent_group: Option<(String, String)>,
    pub ordered_children: Vec<UngroupChildUpdate>,
}

#[derive(Clone)]
struct SpatialIndexEntry {
    id: String,
    index: String,
    is_block: bool,
    surface_id: Option<String>,
    seq: usize,
}

fn build_ungroup_indexes(
    count: usize,
    before_index: Option<&str>,
    after_index: Option<&str>,
    fallback_anchor: &str,
) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    generate_n_keys_between(before_index, after_index, count)
        .or_else(|_| generate_n_keys_between(before_index, None, count))
        .or_else(|_| generate_n_keys_between(Some(fallback_anchor), None, count))
        .or_else(|_| generate_n_keys_between(None, None, count))
        .unwrap_or_default()
}

pub(super) fn collect_direct_parent_groups(
    snapshot: &PageSnapshot,
) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let Some(root) = snapshot.root.as_ref() else {
        return map;
    };
    for node in root.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for el in elements {
            if let SurfaceElementKind::Group { children, .. } = &el.kind {
                for cid in children {
                    map.insert(cid.clone(), (node.id.clone(), el.id.clone()));
                }
            }
        }
    }
    map
}

fn group_ancestor_depth(id: &str, parent_of: &HashMap<String, (String, String)>) -> usize {
    let mut depth = 0usize;
    let mut cur = parent_of.get(id).map(|(_, g)| g.as_str());
    while let Some(gid) = cur {
        depth += 1;
        if depth >= 16 {
            break;
        }
        cur = parent_of
            .get(gid)
            .map(|(_, next)| next.as_str())
            .filter(|next| *next != gid);
    }
    depth
}

/// Plan sequential ungroup operations for one or more `Group` elements in a single transaction,
/// advancing the rolling sibling cursor after each expansion so adjacent groups never collide
/// or overshoot subsequent siblings.
pub(super) fn plan_batch_ungroup_operations(
    snapshot: &PageSnapshot,
    group_ids: &[String],
    direct_parent_group: &HashMap<String, (String, String)>,
) -> Vec<UngroupPlan> {
    let Some(root) = snapshot.root.as_ref() else {
        return Vec::new();
    };
    if group_ids.is_empty() {
        return Vec::new();
    }

    let mut entries_by_id: HashMap<String, SpatialIndexEntry> = HashMap::new();
    let mut all_entries: Vec<SpatialIndexEntry> = Vec::new();
    let mut mindmap_members: HashSet<String> = HashSet::new();
    let mut group_children_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut group_surface_map: HashMap<String, String> = HashMap::new();
    let mut seq = 0usize;

    let mut push_block = |node: &blocksuite_playground_doc::read::BlockNode| {
        let idx = node
            .props
            .get("prop:index")
            .and_then(|v| v.as_str())
            .unwrap_or("a0")
            .to_string();
        let entry = SpatialIndexEntry {
            id: node.id.clone(),
            index: idx,
            is_block: true,
            surface_id: None,
            seq,
        };
        seq += 1;
        entries_by_id.insert(entry.id.clone(), entry.clone());
        all_entries.push(entry);
    };

    for child in &root.children {
        match &child.content {
            BlockContent::Note { display_mode, .. }
                if *display_mode != NoteDisplayMode::DocOnly =>
            {
                push_block(child);
            }
            BlockContent::Frame { .. } | BlockContent::EdgelessText { .. } => {
                push_block(child);
            }
            BlockContent::Surface { .. } => {
                for sc in &child.children {
                    match &sc.content {
                        BlockContent::Frame { .. }
                        | BlockContent::EdgelessText { .. }
                        | BlockContent::Image { .. }
                        | BlockContent::Attachment { .. }
                        | BlockContent::Bookmark { .. }
                        | BlockContent::EmbedLinkedDoc { .. }
                        | BlockContent::EmbedSyncedDoc { .. }
                        | BlockContent::ExternalEmbed { .. }
                        | BlockContent::SurfaceRef { .. }
                        | BlockContent::Latex { .. } => push_block(sc),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    for child in &root.children {
        if let BlockContent::Surface { elements, .. } = &child.content {
            for el in elements {
                if matches!(el.kind, SurfaceElementKind::Unknown { .. }) {
                    continue;
                }
                match &el.kind {
                    SurfaceElementKind::Mindmap(mm) => {
                        for nid in mm.nodes.keys() {
                            mindmap_members.insert(nid.clone());
                        }
                    }
                    SurfaceElementKind::Group { children, .. } => {
                        group_children_map.insert(el.id.clone(), children.clone());
                        group_surface_map.insert(el.id.clone(), child.id.clone());
                    }
                    _ => {}
                }
                let entry = SpatialIndexEntry {
                    id: el.id.clone(),
                    index: el.index.clone(),
                    is_block: false,
                    surface_id: Some(child.id.clone()),
                    seq,
                };
                seq += 1;
                entries_by_id.insert(entry.id.clone(), entry.clone());
                all_entries.push(entry);
            }
        }
    }

    let mut parent_of = direct_parent_group.clone();
    let mut siblings_by_parent: HashMap<Option<String>, Vec<SpatialIndexEntry>> = HashMap::new();
    let mut top_siblings: Vec<SpatialIndexEntry> = all_entries
        .into_iter()
        .filter(|e| !parent_of.contains_key(&e.id) && !mindmap_members.contains(&e.id))
        .collect();
    top_siblings.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.seq.cmp(&b.seq)));
    siblings_by_parent.insert(None, top_siblings);

    for (gid, children) in &group_children_map {
        let mut child_entries: Vec<SpatialIndexEntry> = children
            .iter()
            .filter_map(|cid| entries_by_id.get(cid).cloned())
            .collect();
        child_entries.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.seq.cmp(&b.seq)));
        siblings_by_parent.insert(Some(gid.clone()), child_entries);
    }

    let mut seen = HashSet::new();
    let mut ordered_targets: Vec<String> = group_ids
        .iter()
        .filter(|id| group_surface_map.contains_key(*id) && seen.insert((*id).clone()))
        .cloned()
        .collect();
    ordered_targets.sort_by(|a, b| {
        let da = group_ancestor_depth(a, &parent_of);
        let db = group_ancestor_depth(b, &parent_of);
        let ea = entries_by_id.get(a);
        let eb = entries_by_id.get(b);
        da.cmp(&db)
            .then_with(|| {
                ea.map(|e| e.index.as_str())
                    .cmp(&eb.map(|e| e.index.as_str()))
            })
            .then_with(|| ea.map(|e| e.seq).cmp(&eb.map(|e| e.seq)))
    });

    let mut plans = Vec::with_capacity(ordered_targets.len());
    for group_id in ordered_targets {
        let Some(group_sid) = group_surface_map.get(&group_id).cloned() else {
            continue;
        };
        let fallback_anchor = entries_by_id
            .get(&group_id)
            .map(|e| e.index.clone())
            .unwrap_or_else(|| "a0".to_string());
        let parent_group = parent_of.get(&group_id).cloned();
        let parent_key = parent_group.as_ref().map(|(_, pgid)| pgid.clone());
        let mut ordered_entries = siblings_by_parent
            .remove(&Some(group_id.clone()))
            .unwrap_or_default();
        ordered_entries.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.seq.cmp(&b.seq)));

        let next_indexes = {
            let siblings = siblings_by_parent.entry(parent_key.clone()).or_default();
            let group_pos = siblings.iter().position(|s| s.id == group_id);
            let before_index = group_pos
                .and_then(|p| p.checked_sub(1))
                .and_then(|i| siblings.get(i))
                .map(|s| s.index.as_str());
            let after_index = group_pos.and_then(|p| {
                siblings[p + 1..]
                    .iter()
                    .find(|s| before_index.is_none_or(|b| s.index.as_str() > b))
                    .map(|s| s.index.as_str())
            });
            build_ungroup_indexes(
                ordered_entries.len(),
                before_index,
                after_index,
                &fallback_anchor,
            )
        };

        let mut ordered_children = Vec::with_capacity(ordered_entries.len());
        for (idx, entry) in ordered_entries.iter_mut().enumerate() {
            let new_index = next_indexes
                .get(idx)
                .filter(|ni| ni.as_str() != entry.index.as_str())
                .cloned();
            if let Some(ni) = &new_index {
                entry.index = ni.clone();
                if let Some(stored) = entries_by_id.get_mut(&entry.id) {
                    stored.index = ni.clone();
                }
            }
            if let Some(pg) = &parent_group {
                parent_of.insert(entry.id.clone(), pg.clone());
            } else {
                parent_of.remove(&entry.id);
            }
            ordered_children.push(UngroupChildUpdate {
                id: entry.id.clone(),
                is_block: entry.is_block,
                surface_id: entry.surface_id.clone(),
                new_index,
            });
        }
        parent_of.remove(&group_id);

        if let Some(siblings) = siblings_by_parent.get_mut(&parent_key)
            && let Some(pos) = siblings.iter().position(|s| s.id == group_id)
        {
            siblings.splice(pos..=pos, ordered_entries);
        }

        plans.push(UngroupPlan {
            group_surface_id: group_sid,
            group_id,
            parent_group,
            ordered_children,
        });
    }
    plans
}

pub(super) fn apply_ungroup_plan(
    page: &mut PageDocSession,
    plan: &UngroupPlan,
    now_ms: u64,
) -> DocResult<()> {
    let child_ids: Vec<String> = plan.ordered_children.iter().map(|c| c.id.clone()).collect();
    if let Some((psid, pgid)) = &plan.parent_group {
        page.update_group_children_delta(
            psid,
            pgid,
            &child_ids,
            std::slice::from_ref(&plan.group_id),
            now_ms,
        )?;
    }
    for child in &plan.ordered_children {
        if let Some(new_idx) = &child.new_index {
            if child.is_block {
                page.set_block_prop(
                    &child.id,
                    "prop:index",
                    SessionValue::Any(Any::String(new_idx.clone())),
                    now_ms,
                )?;
            } else if let Some(csid) = &child.surface_id {
                page.set_surface_element_field(
                    csid,
                    &child.id,
                    "index",
                    SessionValue::Any(Any::String(new_idx.clone())),
                    now_ms,
                )?;
            }
        }
    }
    page.remove_surface_element(&plan.group_surface_id, &plan.group_id, now_ms)?;
    Ok(())
}

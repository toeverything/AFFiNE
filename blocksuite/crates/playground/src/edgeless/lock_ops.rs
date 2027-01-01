//! Lock / Unlock operations on Edgeless selections following BlockSuite `misc.ts:224-366`:
//! - Single-element Lock sets `lockedBySelf = true` directly on that element.
//! - Multi-element Lock moves elements to the top-most group level, creates a new `Group`,
//!   locks that `Group` (`lockedBySelf = true`), and selects it in one atomic undo step.
//! - Unlocking a locked `Group` ungroups it and restores its children to selection; unlocking
//!   a single element clears `lockedBySelf = false` in one atomic undo step.

use std::collections::{BTreeSet, HashMap, HashSet};

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    SpatialItemInfo, SpatialItemKind, WorldRect, next_index_after, next_spatial_index,
    ungroup_ops::{apply_ungroup_plan, plan_batch_ungroup_operations},
};

fn find_locked_ancestor_group(
    snapshot: &PageSnapshot,
    id: &str,
    direct_parent_group: &HashMap<String, (String, String)>,
) -> Option<String> {
    let mut cur = direct_parent_group.get(id).map(|(_, g)| g.as_str());
    let mut locked_gid: Option<String> = None;
    let mut depth = 0usize;
    while let Some(gid) = cur {
        if super::find_surface_element(snapshot, gid).is_some_and(|(_, el)| el.locked_by_self) {
            locked_gid = Some(gid.to_string());
        }
        if depth >= 16 {
            break;
        }
        cur = direct_parent_group
            .get(gid)
            .map(|(_, next)| next.as_str())
            .filter(|next| *next != gid);
        depth += 1;
    }
    locked_gid
}

fn union_rects(items: &[SpatialItemInfo], ids: &[String]) -> WorldRect {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for item in items {
        if ids.iter().any(|id| id == &item.id) {
            min_x = min_x.min(item.rect.x);
            min_y = min_y.min(item.rect.y);
            max_x = max_x.max(item.rect.right());
            max_y = max_y.max(item.rect.bottom());
        }
    }
    if min_x.is_finite() && min_y.is_finite() {
        WorldRect::new(
            min_x,
            min_y,
            (max_x - min_x).max(2.0),
            (max_y - min_y).max(2.0),
        )
    } else {
        WorldRect::new(0.0, 0.0, 100.0, 100.0)
    }
}

impl PlaygroundView {
    pub(crate) fn edgeless_toggle_lock_selection(&mut self, cx: &mut Context<Self>) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let selected: Vec<SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id))
            .cloned()
            .collect();
        if selected.is_empty() {
            return;
        }

        let mut direct_parent_group: HashMap<String, (String, String)> = HashMap::new();
        let mut mindmap_parent: HashMap<String, (String, String)> = HashMap::new();
        if let Some(root) = snapshot.root.as_ref() {
            for node in root.walk() {
                let BlockContent::Surface { elements, .. } = &node.content else {
                    continue;
                };
                for el in elements {
                    match &el.kind {
                        SurfaceElementKind::Group { children, .. } => {
                            for cid in children {
                                direct_parent_group
                                    .insert(cid.clone(), (node.id.clone(), el.id.clone()));
                            }
                        }
                        SurfaceElementKind::Mindmap(mm) => {
                            for nid in mm.nodes.keys() {
                                mindmap_parent
                                    .insert(nid.clone(), (node.id.clone(), el.id.clone()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut elements: Vec<(String, bool, Option<String>)> = Vec::new();
        let mut seen = BTreeSet::new();
        for item in &selected {
            if let Some((msid, mm_id)) = mindmap_parent.get(&item.id) {
                if seen.insert(mm_id.clone()) {
                    elements.push((mm_id.clone(), false, Some(msid.clone())));
                }
            } else if seen.insert(item.id.clone()) {
                elements.push((
                    item.id.clone(),
                    item.kind.is_block(),
                    item.surface_id.clone(),
                ));
            }
        }
        if elements.is_empty() {
            return;
        }

        let is_locked = selected.iter().any(|i| i.locked)
            || elements.iter().any(|(id, is_block, _)| {
                if *is_block {
                    snapshot
                        .block(id)
                        .is_some_and(|n| super::prop_bool(n, "prop:lockedBySelf", false))
                } else {
                    super::find_surface_element(&snapshot, id)
                        .is_some_and(|(_, el)| el.locked_by_self)
                }
            });

        let now_ms = self.now_ms(cx) as u64;
        if is_locked {
            self.edgeless_unlock_elements(&snapshot, &elements, &direct_parent_group, now_ms, cx);
            return;
        }
        if elements.len() == 1 {
            self.edgeless_lock_single(&elements[0], now_ms, cx);
            return;
        }
        self.edgeless_lock_multiple(&elements, &direct_parent_group, now_ms, cx);
    }

    fn edgeless_unlock_elements(
        &mut self,
        snapshot: &PageSnapshot,
        elements: &[(String, bool, Option<String>)],
        direct_parent_group: &HashMap<String, (String, String)>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let mut next_selection: BTreeSet<String> = self.edgeless.authoring.selection.clone();
        let mut ungroup_group_ids: Vec<String> = Vec::new();
        let mut ungrouped_ids: BTreeSet<String> = BTreeSet::new();
        let mut unlock_blocks: Vec<String> = Vec::new();
        let mut unlock_surface: Vec<(String, String)> = Vec::new();
        let mut unlocked_mindmap_nodes: HashSet<String> = HashSet::new();

        for (id, is_block, surface_id) in elements {
            if !is_block
                && let Some((_, el)) = super::find_surface_element(snapshot, id)
                && matches!(el.kind, SurfaceElementKind::Group { .. })
            {
                if ungrouped_ids.insert(id.clone()) {
                    next_selection.remove(id);
                    ungroup_group_ids.push(id.clone());
                }
            } else if let Some(locked_gid) =
                find_locked_ancestor_group(snapshot, id, direct_parent_group)
            {
                next_selection.remove(id);
                next_selection.remove(&locked_gid);
                if ungrouped_ids.insert(locked_gid.clone()) {
                    ungroup_group_ids.push(locked_gid);
                }
                if *is_block {
                    if snapshot
                        .block(id)
                        .is_some_and(|n| super::prop_bool(n, "prop:lockedBySelf", false))
                    {
                        unlock_blocks.push(id.clone());
                    }
                } else if let Some(sid) = surface_id
                    && super::find_surface_element(snapshot, id)
                        .is_some_and(|(_, el)| el.locked_by_self)
                {
                    unlock_surface.push((sid.clone(), id.clone()));
                }
            } else if *is_block {
                unlock_blocks.push(id.clone());
            } else if let Some(sid) = surface_id {
                if let Some((_, el)) = super::find_surface_element(snapshot, id)
                    && let SurfaceElementKind::Mindmap(mm) = &el.kind
                {
                    unlocked_mindmap_nodes.extend(mm.nodes.keys().cloned());
                }
                unlock_surface.push((sid.clone(), id.clone()));
            }
        }
        let ungroup_plans =
            plan_batch_ungroup_operations(snapshot, &ungroup_group_ids, direct_parent_group);
        for plan in &ungroup_plans {
            next_selection.remove(&plan.group_id);
            for child in &plan.ordered_children {
                next_selection.insert(child.id.clone());
            }
        }

        let plans_for_paint = ungroup_plans.clone();
        let unlock_surface_ids: HashSet<String> =
            unlock_surface.iter().map(|(_, eid)| eid.clone()).collect();
        let unlock_block_ids: HashSet<String> = unlock_blocks.iter().cloned().collect();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for plan in &ungroup_plans {
                    apply_ungroup_plan(page, plan, now_ms)?;
                }
                for bid in &unlock_blocks {
                    page.set_block_prop(
                        bid,
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::False),
                        now_ms,
                    )?;
                }
                for (sid, eid) in &unlock_surface {
                    page.set_surface_element_field(
                        sid,
                        eid,
                        "lockedBySelf",
                        SessionValue::Any(Any::False),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.edgeless.authoring.selection = next_selection;
            let mut next_painted: Vec<SpatialItemInfo> = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .filter(|item| !ungrouped_ids.contains(&item.id))
                .cloned()
                .collect();
            for plan in &plans_for_paint {
                let new_parent = plan.parent_group.as_ref().map(|(_, pgid)| pgid.clone());
                for child in &plan.ordered_children {
                    if let Some(item) = next_painted.iter_mut().find(|i| i.id == child.id) {
                        item.locked = false;
                        item.parent_group_id = new_parent.clone();
                        if let Some(ni) = &child.new_index {
                            item.index = ni.clone();
                        }
                    }
                }
            }
            for item in &mut next_painted {
                if self.edgeless.authoring.selection.contains(&item.id)
                    || unlock_surface_ids.contains(&item.id)
                    || unlock_block_ids.contains(&item.id)
                    || unlocked_mindmap_nodes.contains(&item.id)
                {
                    item.locked = false;
                }
            }
            self.edgeless.authoring.painted_items = next_painted.into();
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    fn edgeless_lock_single(
        &mut self,
        element: &(String, bool, Option<String>),
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let (id, is_block, surface_id) = element.clone();
        let id_for_sel = id.clone();
        let mindmap_nodes: HashSet<String> = self
            .snapshot
            .as_deref()
            .and_then(|s| super::find_surface_element(s, &id))
            .and_then(|(_, el)| match &el.kind {
                SurfaceElementKind::Mindmap(mm) => Some(mm.nodes.keys().cloned().collect()),
                _ => None,
            })
            .unwrap_or_default();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                if is_block {
                    page.set_block_prop(
                        &id,
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::True),
                        now_ms,
                    )?;
                } else if let Some(sid) = &surface_id {
                    page.set_surface_element_field(
                        sid,
                        &id,
                        "lockedBySelf",
                        SessionValue::Any(Any::True),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(id_for_sel.clone());
            let mut next_painted = self.edgeless.authoring.painted_items.to_vec();
            for item in &mut next_painted {
                if item.id == id_for_sel || mindmap_nodes.contains(&item.id) {
                    item.locked = true;
                }
            }
            self.edgeless.authoring.painted_items = next_painted.into();
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    fn edgeless_lock_multiple(
        &mut self,
        elements: &[(String, bool, Option<String>)],
        direct_parent_group: &HashMap<String, (String, String)>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let group_depth = |id: &str| -> usize {
            let mut depth = 0usize;
            let mut cur = id;
            while let Some((_, parent)) = direct_parent_group.get(cur) {
                if parent == cur || depth >= 16 {
                    break;
                }
                depth += 1;
                cur = parent.as_str();
            }
            depth
        };
        let top_idx = elements
            .iter()
            .enumerate()
            .min_by_key(|(_, (id, _, _))| group_depth(id))
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        let top_id = elements[top_idx].0.clone();
        let top_parent = direct_parent_group.get(&top_id).cloned();

        let mut ordered_members = Vec::with_capacity(elements.len());
        ordered_members.push(top_id);
        for (idx, (id, _, _)) in elements.iter().enumerate() {
            if idx != top_idx {
                ordered_members.push(id.clone());
            }
        }

        let mut detach_ops: Vec<(String, String, String)> = Vec::new();
        for id in ordered_members.iter().skip(1) {
            if let Some((osid, ogid)) = direct_parent_group.get(id)
                && top_parent.as_ref() != Some(&(osid.clone(), ogid.clone()))
            {
                detach_ops.push((osid.clone(), ogid.clone(), id.clone()));
            }
        }

        let Ok(next_idx) = self
            .snapshot
            .as_deref()
            .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
            .unwrap_or_else(|| next_index_after(None))
        else {
            return;
        };
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return;
        };
        let group_id = self.edgeless.authoring.next_id("group", cid);
        let seed = (self.edgeless.authoring.next_id_seq as i32 + 71) * 53;
        let title = super::group_ops::next_group_title(self.snapshot.as_deref());
        let group_rect = union_rects(&self.edgeless.authoring.painted_items, &ordered_members);
        let group_id_clone = group_id.clone();
        let members_clone = ordered_members.clone();
        let next_idx_clone = next_idx.clone();
        let top_parent_for_item = top_parent.as_ref().map(|(_, gid)| gid.clone());
        let surface_id_hint = elements.iter().find_map(|(_, _, sid)| sid.clone());

        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for (osid, ogid, child_id) in &detach_ops {
                    page.update_group_children_delta(
                        osid,
                        ogid,
                        &[],
                        std::slice::from_ref(child_id),
                        now_ms,
                    )?;
                }
                super::group_ops::add_surface_group(
                    page,
                    group_id_clone.clone(),
                    &next_idx_clone,
                    seed,
                    title.clone(),
                    members_clone.clone(),
                    true,
                    now_ms,
                )?;
                if let Some((psid, pgid)) = &top_parent {
                    page.update_group_children_delta(
                        psid,
                        pgid,
                        std::slice::from_ref(&group_id_clone),
                        &members_clone,
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(group_id.clone());
            // Keep `painted_items` immediately consistent so the Unlock toolbar renders on Frame 1.
            let mut next_painted = self.edgeless.authoring.painted_items.to_vec();
            for item in &mut next_painted {
                if ordered_members.iter().any(|m| m == &item.id) {
                    item.locked = true;
                }
            }
            next_painted.push(SpatialItemInfo {
                id: group_id,
                kind: SpatialItemKind::Group,
                shape_type: None,
                surface_id: surface_id_hint,
                rect: group_rect,
                rotate_deg: 0.0,
                index: next_idx,
                scale: 1.0,
                stroke_width: 1.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: ordered_members,
                parent_group_id: top_parent_for_item,
                title_pill_rect: None,
                locked: true,
                in_mindmap: false,
                is_mindmap_container: false,
            });
            self.edgeless.authoring.painted_items = next_painted.into();
            self.did_edgeless_doc_commit(commit, cx);
        }
    }
}

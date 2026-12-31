//! Mindmap node interactions and toolbar commands.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use blocksuite_playground_doc::{
    read::{
        BlockContent, MindmapLayoutType, MindmapNodeDetail, MindmapStyle, PageSnapshot,
        SurfaceElement, SurfaceElementKind, SurfaceMindmap,
    },
    schema::{MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::{MindmapDrag, PlaygroundView};

pub(super) use super::mindmap_layout::{eligible_mindmap_drag_nodes, page_group_parents};
use super::{
    mindmap_layout::{
        collect_mindmap_geometry, compute_relayout_xywh, initial_drag_layout,
        mindmap_collapse_visibility_targets, subtree_ids, surface_element_unlocked,
    },
    next_spatial_index,
};

const MINDMAP_DEFAULT_NODE_W: f64 = 140.0;
const MINDMAP_DEFAULT_NODE_H: f64 = 52.0;
struct FoundMindmap<'a> {
    surface_id: &'a str,
    elements: &'a [SurfaceElement],
    mindmap_id: &'a str,
    mindmap_locked: bool,
    mindmap: &'a SurfaceMindmap,
    node_rects: BTreeMap<String, [f64; 4]>,
    node_min_sizes: BTreeMap<String, (f64, f64)>,
    node_hidden: BTreeMap<String, bool>,
}

#[derive(Default)]
pub(super) struct MindmapDeletePlan {
    /// Additional `(surface_id, element_id)` surface elements to delete (descendant shapes, or the
    /// entire `mindmap` + all its shapes when the root node is deleted).
    pub extra_surface_elements: Vec<(String, String)>,
    /// Selected surface element ids whose MindMap subtree deletion was refused because a
    /// cascading descendant is locked.
    pub refused_surface_elements: BTreeSet<String>,
    /// Incremental `(surface_id, mindmap_id, removed_node_ids)` removals on surviving `children` `Y.Map`s.
    pub mindmap_removals: Vec<(String, String, Vec<String>)>,
    /// Post-delete `(surface_id, node_id, xywh)` relayout updates for surviving MindMap nodes.
    pub relayout_xywh: Vec<(String, String, [f64; 4])>,
}

fn detail_to_spec(d: &MindmapNodeDetail) -> MindmapNodeSpec {
    MindmapNodeSpec {
        index: d.index.clone(),
        parent: d.parent.clone(),
        collapsed: d.collapsed,
    }
}

fn find_mindmap_containing<'a>(
    snapshot: &'a PageSnapshot,
    node_id: &str,
) -> Option<FoundMindmap<'a>> {
    for node in snapshot.root.as_ref()?.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for el in elements {
            let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                continue;
            };
            if mm.nodes.contains_key(node_id) {
                let (node_rects, node_min_sizes) = collect_mindmap_geometry(elements, mm);
                let node_hidden = elements
                    .iter()
                    .filter(|other| mm.nodes.contains_key(&other.id))
                    .map(|other| (other.id.clone(), other.hidden))
                    .collect();
                return Some(FoundMindmap {
                    surface_id: node.id.as_str(),
                    elements,
                    mindmap_id: el.id.as_str(),
                    mindmap_locked: el.locked_by_self,
                    mindmap: mm,
                    node_rects,
                    node_min_sizes,
                    node_hidden,
                });
            }
        }
    }
    None
}

/// Plan subtree deletions and relayouts for unlocked items.
pub(super) fn plan_mindmap_deletes(
    snapshot: &PageSnapshot,
    deleting_surface_ids: &BTreeSet<String>,
) -> MindmapDeletePlan {
    let mut plan = MindmapDeletePlan::default();
    for node in snapshot.root.iter().flat_map(|root| root.walk()) {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        let locked_ids: BTreeSet<&str> = elements
            .iter()
            .filter(|e| e.locked_by_self)
            .map(|e| e.id.as_str())
            .collect();
        let existing_ids: BTreeSet<&str> = elements.iter().map(|e| e.id.as_str()).collect();
        for el in elements {
            let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                continue;
            };
            let hit_nodes: BTreeSet<String> = mm
                .nodes
                .keys()
                .filter(|nid| deleting_surface_ids.contains(*nid))
                .cloned()
                .collect();
            let deleting_mm_itself = deleting_surface_ids.contains(&el.id);
            if hit_nodes.is_empty() && !deleting_mm_itself {
                continue;
            }
            if el.locked_by_self {
                plan.refused_surface_elements.extend(hit_nodes);
                continue;
            }
            let root_id = mm
                .nodes
                .iter()
                .filter(|(_, d)| {
                    d.parent
                        .as_deref()
                        .is_none_or(|p| !mm.nodes.contains_key(p))
                })
                .min_by(|(id_a, d_a), (id_b, d_b)| {
                    d_a.index.cmp(&d_b.index).then_with(|| id_a.cmp(id_b))
                })
                .map(|(id, _)| id.clone());

            let delete_entire =
                deleting_mm_itself || root_id.as_ref().is_some_and(|r| hit_nodes.contains(r));
            if delete_entire {
                if mm.nodes.keys().any(|nid| locked_ids.contains(nid.as_str())) {
                    if deleting_mm_itself {
                        plan.refused_surface_elements.insert(el.id.clone());
                    }
                    plan.refused_surface_elements.extend(hit_nodes);
                    continue;
                }
                if !deleting_mm_itself {
                    plan.extra_surface_elements
                        .push((node.id.clone(), el.id.clone()));
                }
                for nid in mm.nodes.keys() {
                    if !deleting_surface_ids.contains(nid) && existing_ids.contains(nid.as_str()) {
                        plan.extra_surface_elements
                            .push((node.id.clone(), nid.clone()));
                    }
                }
                continue;
            }

            let cascade = subtree_ids(mm, hit_nodes.clone(), |_| true);
            if cascade.iter().any(|nid| locked_ids.contains(nid.as_str())) {
                plan.refused_surface_elements.extend(hit_nodes);
                continue;
            }
            for nid in &cascade {
                if !deleting_surface_ids.contains(nid) && existing_ids.contains(nid.as_str()) {
                    plan.extra_surface_elements
                        .push((node.id.clone(), nid.clone()));
                }
            }
            plan.mindmap_removals.push((
                node.id.clone(),
                el.id.clone(),
                cascade.iter().cloned().collect(),
            ));

            let mut updated_mm = mm.clone();
            updated_mm.nodes.retain(|nid, _| !cascade.contains(nid));
            if !updated_mm.nodes.is_empty() {
                let (rects, min_sizes) = collect_mindmap_geometry(elements, &updated_mm);
                for (nid, xywh) in compute_relayout_xywh(&updated_mm, &rects, &min_sizes) {
                    plan.relayout_xywh.push((node.id.clone(), nid, xywh));
                }
            }
        }
    }
    plan
}

impl PlaygroundView {
    fn selected_unlocked_mindmap(&self) -> Option<(&str, FoundMindmap<'_>)> {
        if self.is_edgeless_write_readonly() {
            return None;
        }
        let selected = self
            .edgeless
            .authoring
            .single_selected()
            .filter(|item| !item.locked)?;
        let snapshot = self.snapshot.as_deref()?;
        let found = find_mindmap_containing(snapshot, &selected.id)?;
        let groups = page_group_parents(snapshot);
        (surface_element_unlocked(found.elements, &groups, found.mindmap_id)
            && surface_element_unlocked(found.elements, &groups, &selected.id))
        .then_some((&selected.id, found))
    }

    pub(crate) fn edgeless_set_mindmap_layout(
        &mut self,
        layout_type: MindmapLayoutType,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, found)) = self.selected_unlocked_mindmap() else {
            return false;
        };
        let surface_id = found.surface_id.to_string();
        let mindmap_id = found.mindmap_id.to_string();
        let mut updated_mm = found.mindmap.clone();
        updated_mm.layout_type = layout_type;
        let relayout = compute_relayout_xywh(&updated_mm, &found.node_rects, &found.node_min_sizes);
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.set_surface_element_field(
                    &surface_id,
                    &mindmap_id,
                    "layoutType",
                    SessionValue::Any(Any::Float64((layout_type as i32 as f64).into())),
                    now_ms,
                )?;
                for (nid, xywh) in &relayout {
                    page.set_surface_element_field(
                        &surface_id,
                        nid,
                        "xywh",
                        SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .map_err(|err| eprintln!("mindmap structural_edit: {err}"))
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    pub(crate) fn edgeless_set_mindmap_style(
        &mut self,
        style: MindmapStyle,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, found)) = self.selected_unlocked_mindmap() else {
            return false;
        };
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let groups = page_group_parents(snapshot);
        let styled_nodes: Vec<(String, usize, usize)> =
            blocksuite_editor::surface::build_mindmap_tree(found.mindmap)
                .map(|tree| super::mindmap_node_style::collect_mindmap_node_paths(&tree.root))
                .unwrap_or_default()
                .into_iter()
                .filter(|(nid, _, _)| surface_element_unlocked(found.elements, &groups, nid))
                .collect();
        let surface_id = found.surface_id.to_string();
        let mindmap_id = found.mindmap_id.to_string();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.set_surface_element_field(
                    &surface_id,
                    &mindmap_id,
                    "style",
                    SessionValue::Any(Any::Float64((style as i32 as f64).into())),
                    now_ms,
                )?;
                for (nid, branch, depth) in &styled_nodes {
                    super::mindmap_node_style::apply_mindmap_node_style(
                        page,
                        &surface_id,
                        nid,
                        style,
                        *branch,
                        *depth,
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .map_err(|err| eprintln!("mindmap structural_edit: {err}"))
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    pub(super) fn collect_move_initials(&mut self) -> Vec<super::DragItemInitial> {
        self.edgeless.authoring.stationary_mindmap_nodes.clear();
        self.mindmap_drags.clear();
        let mut items = self.collect_drag_initials();
        let authoring = &mut self.edgeless.authoring;
        if !authoring
            .painted_items
            .iter()
            .any(|item| item.in_mindmap && authoring.selection.contains(&item.id))
        {
            return items;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return items;
        };
        let mut known: BTreeSet<_> = items.iter().map(|item| item.id.clone()).collect();
        let visible: HashMap<_, _> = authoring
            .painted_items
            .iter()
            .rev()
            .map(|i| (i.id.as_str(), i.rect))
            .collect();
        for node in snapshot.root.iter().flat_map(|root| root.walk()) {
            let BlockContent::Surface { elements, .. } = &node.content else {
                continue;
            };
            for el in elements {
                let SurfaceElementKind::Mindmap(mm) = &el.kind else {
                    continue;
                };
                let roots = mm
                    .nodes
                    .keys()
                    .filter(|id| known.contains(*id))
                    .cloned()
                    .collect::<BTreeSet<_>>();
                if roots.is_empty() {
                    continue;
                }
                let moving = subtree_ids(mm, roots.clone(), |_| true);
                if el.locked_by_self
                    || elements
                        .iter()
                        .any(|n| moving.contains(&n.id) && n.locked_by_self)
                {
                    items.retain(|n| !moving.contains(&n.id));
                    continue;
                }
                let layout = initial_drag_layout(elements, mm, &visible);
                for el in elements {
                    if !moving.contains(&el.id)
                        && let Some(rect) = layout.get(&el.id)
                    {
                        authoring.stationary_mindmap_nodes.push((
                            node.id.clone(),
                            el.id.clone(),
                            *rect,
                            el.props.get("xywh").cloned(),
                        ));
                    }
                }
                for child in elements.iter().filter(|n| moving.contains(&n.id)) {
                    let SurfaceElementKind::Shape(shape) = &child.kind else {
                        continue;
                    };
                    if !known.insert(child.id.clone()) {
                        continue;
                    }
                    let [x, y, w, h] = shape.xywh.map(|v| v as f32);
                    let rect = visible
                        .get(child.id.as_str())
                        .copied()
                        .or_else(|| layout.get(&child.id).copied())
                        .unwrap_or(super::WorldRect::new(x, y, w, h));
                    items.push(super::DragItemInitial {
                        id: child.id.clone(),
                        kind: super::SpatialItemKind::Shape,
                        surface_id: Some(node.id.clone()),
                        rect,
                        rotate_deg: child.rotate as f32,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    });
                }
                self.mindmap_drags.push(MindmapDrag {
                    surface_id: node.id.clone(),
                    mindmap_id: el.id.clone(),
                    roots,
                    members: mm
                        .nodes
                        .keys()
                        .map(|id| (id.clone(), moving.contains(id)))
                        .collect(),
                });
            }
        }
        items
    }

    pub(crate) fn edgeless_toggle_mindmap_collapse(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((selected, found)) = self.selected_unlocked_mindmap() else {
            return false;
        };
        let Some(existing) = found.mindmap.nodes.get(selected) else {
            return false;
        };
        let has_children = found
            .mindmap
            .nodes
            .values()
            .any(|detail| detail.parent.as_deref() == Some(selected));
        if !has_children {
            return false;
        }
        let next_collapsed = !existing.collapsed;
        let mut updated = existing.clone();
        updated.collapsed = next_collapsed;

        let hidden_targets =
            mindmap_collapse_visibility_targets(found.mindmap, selected, next_collapsed);
        let hidden_updates: Vec<String> = hidden_targets
            .iter()
            .filter(|id| found.node_hidden.get(id.as_str()) == Some(&(!next_collapsed)))
            .cloned()
            .collect();

        let mut updated_mm = found.mindmap.clone();
        if let Some(node) = updated_mm.nodes.get_mut(selected) {
            node.collapsed = next_collapsed;
        }
        let initial_bounds: BTreeMap<String, blocksuite_editor::surface::WorldBounds> = found
            .node_rects
            .iter()
            .map(|(id, &xywh)| {
                (
                    id.clone(),
                    blocksuite_editor::surface::WorldBounds { xywh, rotate: 0.0 },
                )
            })
            .collect();
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let groups = page_group_parents(snapshot);
        let relayout: Vec<(String, [f64; 4])> =
            blocksuite_editor::surface::compute_mindmap_layout(&updated_mm, &initial_bounds)
                .into_iter()
                .filter_map(|(id, bounds)| {
                    let prev = found.node_rects.get(&id)?;
                    let changed = (bounds.xywh[0] - prev[0]).abs() > 1e-3
                        || (bounds.xywh[1] - prev[1]).abs() > 1e-3
                        || (bounds.xywh[2] - prev[2]).abs() > 1e-3
                        || (bounds.xywh[3] - prev[3]).abs() > 1e-3;
                    if !changed || !surface_element_unlocked(found.elements, &groups, &id) {
                        return None;
                    }
                    Some((id, bounds.xywh))
                })
                .collect();

        let surface_id = found.surface_id.to_string();
        let mindmap_id = found.mindmap_id.to_string();
        let upserts = vec![(selected.to_owned(), detail_to_spec(&updated))];
        let hidden_value = if next_collapsed {
            Any::True
        } else {
            Any::False
        };
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.apply_mindmap_children_delta(&surface_id, &mindmap_id, &upserts, &[])?;
                for nid in &hidden_updates {
                    page.set_surface_element_field(
                        &surface_id,
                        nid,
                        "hidden",
                        SessionValue::Any(hidden_value.clone()),
                        now_ms,
                    )?;
                }
                for (nid, xywh) in &relayout {
                    page.set_surface_element_field(
                        &surface_id,
                        nid,
                        "xywh",
                        SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .map_err(|err| eprintln!("mindmap structural_edit: {err}"))
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            if next_collapsed {
                let hidden_set: BTreeSet<&str> =
                    hidden_targets.iter().map(String::as_str).collect();
                self.edgeless
                    .authoring
                    .selection
                    .retain(|id| !hidden_set.contains(id.as_str()));
            }
            return true;
        }
        false
    }

    /// Add a child or sibling and lay out the tree in one undo step.
    pub(crate) fn edgeless_add_mindmap_node(
        &mut self,
        add_child: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(selected) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if selected.locked || self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(found) =
            find_mindmap_containing(&snapshot, &selected.id).filter(|m| !m.mindmap_locked)
        else {
            return false;
        };
        let parent_id = if add_child {
            selected.id.clone()
        } else {
            match found
                .mindmap
                .nodes
                .get(&selected.id)
                .and_then(|d| d.parent.clone())
            {
                Some(p) if found.mindmap.nodes.contains_key(&p) => p,
                _ => return false, // Root has no sibling; Enter on root is a no-op.
            }
        };
        let mut siblings = found
            .mindmap
            .nodes
            .iter()
            .filter(|(_, d)| d.parent.as_deref() == Some(parent_id.as_str()))
            .collect::<Vec<_>>();
        siblings.sort_unstable_by(|(a, first), (b, second)| {
            first.index.cmp(&second.index).then_with(|| a.cmp(b))
        });
        let slot = if add_child {
            siblings.len()
        } else if let Some(index) = siblings.iter().position(|(id, _)| *id == &selected.id) {
            index + 1
        } else {
            return false;
        };
        let previous = slot
            .checked_sub(1)
            .and_then(|slot| siblings.get(slot))
            .map(|(_, d)| d.index.as_str());
        let next = siblings.get(slot).map(|(_, d)| d.index.as_str());
        let Ok(node_child_idx) =
            blocksuite_playground_doc::fractional_index::generate_key_between(previous, next)
        else {
            return false;
        };
        let Ok(spatial_idx) = next_spatial_index(&snapshot, &self.edgeless_runtime.surface_cards)
        else {
            return false;
        };
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let new_id = self.edgeless.authoring.next_id("mmnode", cid);
        let seed = ((cid as i32).wrapping_mul(31)
            ^ (self.edgeless.authoring.next_id_seq as i32 + 43).wrapping_mul(37))
            | 1;

        let mut updated_mm = found.mindmap.clone();
        let mut child_upserts: Vec<(String, MindmapNodeSpec)> = Vec::new();
        let mut unhide_ids: Vec<String> = Vec::new();
        if let Some(p) = updated_mm.nodes.get_mut(&parent_id)
            && p.collapsed
        {
            p.collapsed = false;
            child_upserts.push((parent_id.clone(), detail_to_spec(p)));
            unhide_ids = mindmap_collapse_visibility_targets(found.mindmap, &parent_id, false)
                .into_iter()
                .filter(|id| found.node_hidden.get(id.as_str()) == Some(&true))
                .collect();
        }
        let new_detail = MindmapNodeDetail {
            index: node_child_idx,
            parent: Some(parent_id),
            collapsed: false,
        };
        child_upserts.push((new_id.clone(), detail_to_spec(&new_detail)));
        updated_mm.nodes.insert(new_id.clone(), new_detail);

        let (new_branch, new_depth) = blocksuite_editor::surface::build_mindmap_tree(&updated_mm)
            .and_then(|tree| super::mindmap_node_style::mindmap_node_path(&tree.root, &new_id))
            .unwrap_or((0, 1));
        let new_style = updated_mm.style;
        let label = blocksuite_editor::i18n::Key::EditorEdgelessAutoCompleteNewNode
            .t(self.locale)
            .to_string();
        let mut rects = found.node_rects.clone();
        rects.insert(
            new_id.clone(),
            [0.0, 0.0, MINDMAP_DEFAULT_NODE_W, MINDMAP_DEFAULT_NODE_H],
        );
        let relayout = compute_relayout_xywh(&updated_mm, &rects, &found.node_min_sizes);
        let new_xywh = relayout
            .iter()
            .find(|(id, _)| id == &new_id)
            .map(|(_, xywh)| *xywh)
            .unwrap_or([
                selected.rect.right() as f64 + 110.0,
                selected.rect.y as f64,
                MINDMAP_DEFAULT_NODE_W,
                MINDMAP_DEFAULT_NODE_H,
            ]);

        let surface_id = found.surface_id.to_string();
        let mindmap_id = found.mindmap_id.to_string();
        let new_id_clone = new_id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_surface_element(
                    &surface_id,
                    new_id_clone.clone(),
                    &spatial_idx,
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: PageDocSession::format_xywh(new_xywh),
                        seed,
                        filled: true,
                        text: Some(label.clone()),
                    },
                    now_ms,
                )?;
                super::mindmap_node_style::apply_mindmap_node_style(
                    page,
                    &surface_id,
                    &new_id_clone,
                    new_style,
                    new_branch,
                    new_depth,
                    now_ms,
                )?;
                page.apply_mindmap_children_delta(&surface_id, &mindmap_id, &child_upserts, &[])?;
                for nid in &unhide_ids {
                    page.set_surface_element_field(
                        &surface_id,
                        nid,
                        "hidden",
                        SessionValue::Any(Any::False),
                        now_ms,
                    )?;
                }
                for (nid, xywh) in &relayout {
                    if nid != &new_id_clone {
                        page.set_surface_element_field(
                            &surface_id,
                            nid,
                            "xywh",
                            SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .map_err(|err| eprintln!("mindmap structural_edit: {err}"))
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection.clear();
            self.edgeless.authoring.selection.insert(new_id.clone());
            if let Some((sid, el)) = self
                .snapshot
                .as_deref()
                .and_then(|s| super::find_surface_element(s, &new_id))
                && let SurfaceElementKind::Shape(shape) = &el.kind
            {
                let [x, y, w, h] = new_xywh.map(|v| v as f32);
                let mut editor = super::EdgelessLabelEditor::new(
                    super::LabelTarget::Shape {
                        surface_id: sid.to_owned(),
                        id: new_id,
                    },
                    shape.text.plain.clone(),
                    super::WorldRect::new(x, y, w, h),
                    el.rotate as f32,
                    false,
                )
                .with_shape_style(super::inline_edit::shape_label_style(shape));
                editor.select_all();
                self.edgeless.authoring.inline_edit =
                    Some(super::EdgelessInlineEdit::Label(editor));
                self.edgeless_update_label_anchors();
            }
            self.dismiss_edgeless_element_popovers();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use blocksuite_editor::surface::{
        WorldBounds, mindmap_connectors, resolve_surface_element_bounds,
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, SurfaceElement, SurfaceElementKind, SurfaceMindmap},
        schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
    };
    use ui::{AppContext, HeadlessPlatform, MouseMoveEvent};
    use y_octo::{Any, SessionValue};

    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
        edgeless::{
            EdgelessElementAction,
            canvas_interaction_tests::{pointer, press, release},
            edgeless_canvas_media_tests::frame,
            find_surface_element,
        },
        room_client::DocState,
    };

    fn build_nested_mindmap_doc(
        collapsed_nodes: &[&str],
        hidden_nodes: &[&str],
        locked_nodes: &[&str],
        lock_mindmap: bool,
    ) -> DocState {
        let mut state = DocState::new("w-mm-collapse", 305).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Mindmap Collapse", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Mindmap Collapse".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();

        for (index, id, xywh, label) in [
            ("a0", "mm-root", "[120,260,140,48]", "Root"),
            ("a1", "mm-outer", "[460,180,140,48]", "Outer"),
            ("a2", "mm-other", "[460,340,140,48]", "Other"),
            ("a3", "mm-inner", "[710,140,140,48]", "Inner"),
            ("a4", "mm-sibling", "[710,235,140,48]", "Sibling"),
            ("a5", "mm-grand", "[960,140,140,48]", "Grandchild"),
        ] {
            page.add_surface_element(
                "surf",
                id,
                index,
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: xywh.into(),
                    seed: 19,
                    filled: true,
                    text: Some(label.into()),
                },
                3,
            )
            .unwrap();
            if hidden_nodes.contains(&id) {
                page.set_surface_element_field(
                    "surf",
                    id,
                    "hidden",
                    SessionValue::Any(Any::True),
                    4,
                )
                .unwrap();
            }
            if locked_nodes.contains(&id) {
                page.set_surface_element_field(
                    "surf",
                    id,
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    4,
                )
                .unwrap();
            }
        }

        let children = [
            ("mm-root", "a0", None),
            ("mm-outer", "a1", Some("mm-root")),
            ("mm-other", "a2", Some("mm-root")),
            ("mm-inner", "a3", Some("mm-outer")),
            ("mm-sibling", "a4", Some("mm-outer")),
            ("mm-grand", "a5", Some("mm-inner")),
        ]
        .into_iter()
        .map(|(id, index, parent)| {
            (
                id.to_owned(),
                MindmapNodeSpec {
                    index: index.to_owned(),
                    parent: parent.map(str::to_owned),
                    collapsed: collapsed_nodes.contains(&id),
                },
            )
        })
        .collect();

        page.add_surface_element(
            "surf",
            "mm-1",
            "a6",
            SurfaceElementSpec::Mindmap {
                seed: 29,
                layout_type: 0,
                style: 1,
                children,
            },
            5,
        )
        .unwrap();
        if lock_mindmap {
            page.set_surface_element_field(
                "surf",
                "mm-1",
                "lockedBySelf",
                SessionValue::Any(Any::True),
                6,
            )
            .unwrap();
        }
        page.stop_capturing().unwrap();
        state
    }

    fn start_mindmap_view(
        state: DocState,
        options: PlaygroundOptions,
    ) -> (
        std::rc::Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(options, cx);
                        view.set_document(state, cx);
                        view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                        view
                    })
                })
            })
            .unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        (platform, app, win, headless)
    }

    fn surface_elements(view: &PlaygroundView) -> &[SurfaceElement] {
        let snap = view.page_snapshot().unwrap();
        let BlockContent::Surface { elements, .. } = &snap.block("surf").unwrap().content else {
            panic!("expected surface block");
        };
        elements
    }

    fn mindmap_of(view: &PlaygroundView) -> &SurfaceMindmap {
        let (_, el) = find_surface_element(view.page_snapshot().unwrap(), "mm-1").unwrap();
        let SurfaceElementKind::Mindmap(mm) = &el.kind else {
            panic!("expected mindmap");
        };
        mm
    }

    fn is_hidden(view: &PlaygroundView, id: &str) -> bool {
        find_surface_element(view.page_snapshot().unwrap(), id)
            .unwrap()
            .1
            .hidden
    }

    fn is_painted(view: &PlaygroundView, id: &str) -> bool {
        view.edgeless
            .authoring
            .painted_items
            .iter()
            .any(|item| item.id == id)
    }

    fn visible_connectors(view: &PlaygroundView) -> Vec<(Option<String>, Option<String>)> {
        let elements = surface_elements(view);
        let (bounds, _) =
            resolve_surface_element_bounds(elements, &BTreeMap::<String, WorldBounds>::new());
        mindmap_connectors(mindmap_of(view), &bounds)
            .into_iter()
            .map(|c| (c.source.id, c.target.id))
            .collect()
    }

    #[test]
    fn mindmap_collapse_and_expand_syncs_descendant_hidden_connectors_and_undo() {
        struct Case {
            name: &'static str,
            init_collapsed: &'static [&'static str],
            init_hidden: &'static [&'static str],
            steps: &'static [(
                &'static str,
                bool,
                &'static [&'static str],
                &'static [&'static str],
            )],
        }

        let cases = [
            Case {
                name: "single_level_collapse_then_expand",
                init_collapsed: &[],
                init_hidden: &[],
                steps: &[
                    (
                        "mm-outer",
                        true,
                        &["mm-inner", "mm-sibling", "mm-grand"],
                        &["mm-root", "mm-outer", "mm-other"],
                    ),
                    (
                        "mm-outer",
                        false,
                        &[],
                        &[
                            "mm-root",
                            "mm-outer",
                            "mm-other",
                            "mm-inner",
                            "mm-sibling",
                            "mm-grand",
                        ],
                    ),
                ],
            },
            Case {
                name: "nested_inner_collapsed_stays_hidden_until_inner_expands",
                init_collapsed: &["mm-inner"],
                init_hidden: &["mm-grand"],
                steps: &[
                    (
                        "mm-outer",
                        true,
                        &["mm-inner", "mm-sibling", "mm-grand"],
                        &["mm-root", "mm-outer", "mm-other"],
                    ),
                    (
                        "mm-outer",
                        false,
                        &["mm-grand"],
                        &["mm-root", "mm-outer", "mm-other", "mm-inner", "mm-sibling"],
                    ),
                    (
                        "mm-inner",
                        false,
                        &[],
                        &[
                            "mm-root",
                            "mm-outer",
                            "mm-other",
                            "mm-inner",
                            "mm-sibling",
                            "mm-grand",
                        ],
                    ),
                ],
            },
            Case {
                name: "js_0275_imported_hidden_descendants_unhide_on_native_expand",
                init_collapsed: &["mm-outer", "mm-inner"],
                init_hidden: &["mm-inner", "mm-sibling", "mm-grand"],
                steps: &[
                    (
                        "mm-outer",
                        false,
                        &["mm-grand"],
                        &["mm-root", "mm-outer", "mm-other", "mm-inner", "mm-sibling"],
                    ),
                    (
                        "mm-inner",
                        false,
                        &[],
                        &[
                            "mm-root",
                            "mm-outer",
                            "mm-other",
                            "mm-inner",
                            "mm-sibling",
                            "mm-grand",
                        ],
                    ),
                ],
            },
        ];

        for case in cases {
            let state = build_nested_mindmap_doc(case.init_collapsed, case.init_hidden, &[], false);
            let (_, app, win, headless) = start_mindmap_view(
                state,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );

            for &(target, expect_collapsed, expect_hidden, expect_visible) in case.steps {
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        view.edgeless_set_selection([target.into()], cx);
                        assert!(
                            view.edgeless_toggle_mindmap_collapse(cx),
                            "{}: toggle on {target} must succeed",
                            case.name
                        );
                    })
                })
                .unwrap();
                let _ = frame(&app, win, &headless);

                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        let mm = mindmap_of(view);
                        assert_eq!(
                            mm.nodes[target].collapsed, expect_collapsed,
                            "{}: {target}.collapsed",
                            case.name
                        );
                        for &id in expect_hidden {
                            assert!(
                                is_hidden(view, id),
                                "{}: {id} must be hidden in CRDT",
                                case.name
                            );
                            assert!(
                                !is_painted(view, id),
                                "{}: {id} must not be painted",
                                case.name
                            );
                        }
                        for &id in expect_visible {
                            assert!(
                                !is_hidden(view, id),
                                "{}: {id} must not be hidden in CRDT",
                                case.name
                            );
                            assert!(is_painted(view, id), "{}: {id} must be painted", case.name);
                        }
                        assert_eq!(
                            view.edgeless_selection(),
                            &BTreeSet::from([target.to_owned()])
                        );
                        let conns = visible_connectors(view);
                        if expect_collapsed {
                            assert!(
                                conns
                                    .iter()
                                    .any(|(s, t)| s.as_deref() == Some(target) && t.is_none()),
                                "{}: collapsed {target} must emit a stub connector",
                                case.name
                            );
                        } else {
                            assert!(
                                !conns
                                    .iter()
                                    .any(|(s, t)| s.as_deref() == Some(target) && t.is_none()),
                                "{}: expanded {target} must not emit a stub connector",
                                case.name
                            );
                        }
                    })
                })
                .unwrap();
            }

            // Undo every step back to initial state, then Redo back to final state.
            for _ in 0..case.steps.len() {
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.history(false, window, cx).unwrap()
                    })
                })
                .unwrap();
                let _ = frame(&app, win, &headless);
            }
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let mm = mindmap_of(view);
                    for id in [
                        "mm-root",
                        "mm-outer",
                        "mm-other",
                        "mm-inner",
                        "mm-sibling",
                        "mm-grand",
                    ] {
                        assert_eq!(
                            mm.nodes[id].collapsed,
                            case.init_collapsed.contains(&id),
                            "{}: undo must restore {id}.collapsed",
                            case.name
                        );
                        assert_eq!(
                            is_hidden(view, id),
                            case.init_hidden.contains(&id),
                            "{}: undo must restore {id}.hidden",
                            case.name
                        );
                    }
                })
            })
            .unwrap();

            for _ in 0..case.steps.len() {
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.history(true, window, cx).unwrap()
                    })
                })
                .unwrap();
                let _ = frame(&app, win, &headless);
            }
            let &(_, _, final_hidden, final_visible) = case.steps.last().unwrap();
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    for &id in final_hidden {
                        assert!(
                            is_hidden(view, id),
                            "{}: redo must keep {id} hidden",
                            case.name
                        );
                    }
                    for &id in final_visible {
                        assert!(
                            !is_hidden(view, id) && is_painted(view, id),
                            "{}: redo must restore visible {id}",
                            case.name
                        );
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn mindmap_add_child_and_branch_drop_expand_collapsed_parent_with_hidden_children() {
        {
            let state = build_nested_mindmap_doc(
                &["mm-outer", "mm-inner"],
                &["mm-inner", "mm-sibling", "mm-grand"],
                &[],
                false,
            );
            let (_, app, win, headless) = start_mindmap_view(
                state,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.edgeless_set_selection(["mm-outer".into()], cx);
                    assert!(view.edgeless_add_mindmap_node(true, cx));
                })
            })
            .unwrap();
            let _ = frame(&app, win, &headless);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let mm = mindmap_of(view);
                    assert!(!mm.nodes["mm-outer"].collapsed);
                    assert!(mm.nodes["mm-inner"].collapsed);
                    assert!(!is_hidden(view, "mm-inner") && is_painted(view, "mm-inner"));
                    assert!(!is_hidden(view, "mm-sibling") && is_painted(view, "mm-sibling"));
                    assert!(is_hidden(view, "mm-grand") && !is_painted(view, "mm-grand"));
                })
            })
            .unwrap();
        }

        {
            let state = build_nested_mindmap_doc(
                &["mm-outer", "mm-inner"],
                &["mm-inner", "mm-sibling", "mm-grand"],
                &[],
                false,
            );
            let (_, app, win, headless) = start_mindmap_view(
                state,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let start_pos = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "mm-other")
                        .unwrap()
                        .rect
                        .center();
                    let outer_rect = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "mm-outer")
                        .unwrap()
                        .rect;
                    let drop_world = (outer_rect.right() - 10.0, outer_rect.center().1);
                    let start = pointer(view, window, start_pos);
                    let end = pointer(view, window, drop_world);
                    view.on_edgeless_left_down(&press(start, 1), window, cx);
                    view.on_edgeless_pointer_move(
                        &MouseMoveEvent {
                            position: end,
                            pressed_button: Some(ui::MouseButton::Left),
                            modifiers: Default::default(),
                        },
                        window,
                        cx,
                    );
                    view.on_edgeless_left_up(&release(end), window, cx);
                })
            })
            .unwrap();
            let _ = frame(&app, win, &headless);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let mm = mindmap_of(view);
                    assert_eq!(mm.nodes["mm-other"].parent.as_deref(), Some("mm-outer"));
                    assert!(!mm.nodes["mm-outer"].collapsed);
                    assert!(mm.nodes["mm-inner"].collapsed);
                    assert!(!is_hidden(view, "mm-inner") && is_painted(view, "mm-inner"));
                    assert!(!is_hidden(view, "mm-sibling") && is_painted(view, "mm-sibling"));
                    assert!(is_hidden(view, "mm-grand") && !is_painted(view, "mm-grand"));
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn mindmap_collapse_guards_readonly_locked_and_leaf_nodes() {
        struct GuardCase {
            name: &'static str,
            target: &'static str,
            edgeless_readonly: bool,
            locked_nodes: &'static [&'static str],
            lock_mindmap: bool,
        }

        let cases = [
            GuardCase {
                name: "edgeless_readonly",
                target: "mm-outer",
                edgeless_readonly: true,
                locked_nodes: &[],
                lock_mindmap: false,
            },
            GuardCase {
                name: "locked_node",
                target: "mm-outer",
                edgeless_readonly: false,
                locked_nodes: &["mm-outer"],
                lock_mindmap: false,
            },
            GuardCase {
                name: "locked_mindmap",
                target: "mm-outer",
                edgeless_readonly: false,
                locked_nodes: &[],
                lock_mindmap: true,
            },
            GuardCase {
                name: "leaf_node_noop",
                target: "mm-other",
                edgeless_readonly: false,
                locked_nodes: &[],
                lock_mindmap: false,
            },
        ];

        for case in cases {
            let state = build_nested_mindmap_doc(
                &["mm-outer"],
                &["mm-inner", "mm-sibling", "mm-grand"],
                case.locked_nodes,
                case.lock_mindmap,
            );
            let (_, app, win, _headless) = start_mindmap_view(
                state,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    mode: PlaygroundMode::Edgeless,
                    edgeless_readonly: case.edgeless_readonly,
                    ..Default::default()
                },
            );
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commits_before = view.local_commits();
                    view.edgeless_set_selection([case.target.into()], cx);
                    assert!(
                        !view.edgeless_toggle_mindmap_collapse(cx),
                        "{}: direct toggle must be refused",
                        case.name
                    );
                    view.apply_edgeless_element_action(
                        EdgelessElementAction::ToggleMindmapCollapse,
                        cx,
                    );
                    assert_eq!(
                        view.local_commits(),
                        commits_before,
                        "{}: refused toggle must make 0 CRDT writes",
                        case.name
                    );
                    assert!(mindmap_of(view).nodes["mm-outer"].collapsed);
                    assert!(is_hidden(view, "mm-inner"));
                    assert!(is_hidden(view, "mm-sibling"));
                    assert!(is_hidden(view, "mm-grand"));
                })
            })
            .unwrap();
        }
    }

    fn shape_xywh(view: &PlaygroundView, id: &str) -> [f64; 4] {
        let (_, el) = find_surface_element(view.page_snapshot().unwrap(), id).unwrap();
        let SurfaceElementKind::Shape(shape) = &el.kind else {
            panic!("expected shape {id}");
        };
        shape.xywh
    }

    #[test]
    fn mindmap_collapse_expand_undo_redo_preserves_locked_and_group_locked_sibling_xywh() {
        for (name, self_lock_other, group_lock_other) in [
            ("self_locked_sibling", true, false),
            ("ancestor_group_locked_sibling", false, true),
        ] {
            let mut state = build_nested_mindmap_doc(
                &[],
                &[],
                if self_lock_other { &["mm-other"] } else { &[] },
                false,
            );
            if group_lock_other {
                let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.add_surface_element(
                    "surf",
                    "grp-inner",
                    "a7",
                    SurfaceElementSpec::Group {
                        seed: 31,
                        title: "Inner Group".into(),
                        children: vec!["mm-other".into()],
                    },
                    7,
                )
                .unwrap();
                page.add_surface_element(
                    "surf",
                    "grp-outer",
                    "a8",
                    SurfaceElementSpec::Group {
                        seed: 32,
                        title: "Outer Group".into(),
                        children: vec!["grp-inner".into()],
                    },
                    8,
                )
                .unwrap();
                page.set_surface_element_field(
                    "surf",
                    "grp-outer",
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    9,
                )
                .unwrap();
                page.stop_capturing().unwrap();
            }

            let (_, app, win, headless) = start_mindmap_view(
                state,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
            );
            let initial_xywh = app
                .update(|cx| win.update(cx, |view, _, _| shape_xywh(view, "mm-other")))
                .unwrap();

            // Collapse mm-outer: descendants hide, locked/group-locked sibling keeps xywh.
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.edgeless_set_selection(["mm-outer".into()], cx);
                    assert!(
                        view.edgeless_toggle_mindmap_collapse(cx),
                        "{name}: collapse must succeed"
                    );
                })
            })
            .unwrap();
            let _ = frame(&app, win, &headless);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(mindmap_of(view).nodes["mm-outer"].collapsed);
                    assert!(is_hidden(view, "mm-inner"));
                    assert!(is_hidden(view, "mm-sibling"));
                    assert!(is_hidden(view, "mm-grand"));
                    assert_eq!(
                        shape_xywh(view, "mm-other"),
                        initial_xywh,
                        "{name}: collapse must not overwrite locked sibling xywh"
                    );
                })
            })
            .unwrap();

            // Expand mm-outer: descendants unhide, locked/group-locked sibling keeps xywh.
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.edgeless_set_selection(["mm-outer".into()], cx);
                    assert!(
                        view.edgeless_toggle_mindmap_collapse(cx),
                        "{name}: expand must succeed"
                    );
                })
            })
            .unwrap();
            let _ = frame(&app, win, &headless);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(!mindmap_of(view).nodes["mm-outer"].collapsed);
                    assert!(!is_hidden(view, "mm-inner"));
                    assert!(!is_hidden(view, "mm-sibling"));
                    assert!(!is_hidden(view, "mm-grand"));
                    assert_eq!(
                        shape_xywh(view, "mm-other"),
                        initial_xywh,
                        "{name}: expand must not overwrite locked sibling xywh"
                    );
                })
            })
            .unwrap();

            // Undo expand -> collapsed, then undo collapse -> initial; xywh stays unchanged.
            for (step, expect_collapsed) in [("undo_expand", true), ("undo_collapse", false)] {
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.history(false, window, cx).unwrap()
                    })
                })
                .unwrap();
                let _ = frame(&app, win, &headless);
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        assert_eq!(
                            mindmap_of(view).nodes["mm-outer"].collapsed,
                            expect_collapsed,
                            "{name}: {step}"
                        );
                        assert_eq!(
                            shape_xywh(view, "mm-other"),
                            initial_xywh,
                            "{name}: {step} must preserve locked sibling xywh"
                        );
                    })
                })
                .unwrap();
            }

            // Redo collapse, then redo expand; xywh stays unchanged.
            for (step, expect_collapsed) in [("redo_collapse", true), ("redo_expand", false)] {
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.history(true, window, cx).unwrap()
                    })
                })
                .unwrap();
                let _ = frame(&app, win, &headless);
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        assert_eq!(
                            mindmap_of(view).nodes["mm-outer"].collapsed,
                            expect_collapsed,
                            "{name}: {step}"
                        );
                        assert_eq!(
                            shape_xywh(view, "mm-other"),
                            initial_xywh,
                            "{name}: {step} must preserve locked sibling xywh"
                        );
                    })
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn default_mindmap_shapes_apply_style_one_through_four() {
        use blocksuite_playground_doc::read::{ColorValue, MindmapStyle};
        use blocksuite_playground_doc::session::PageDocSession;

        let shape_of = |page: &PageDocSession, id: &str| {
            let snap = page.read_page_snapshot().unwrap();
            let (_, el) =
                find_surface_element(&snap, id).unwrap_or_else(|| panic!("missing shape {id}"));
            let el = el.clone();
            let SurfaceElementKind::Shape(shape) = el.kind.clone() else {
                panic!("{id} is not a shape");
            };
            (el, shape)
        };

        for style in [
            MindmapStyle::One,
            MindmapStyle::Two,
            MindmapStyle::Three,
            MindmapStyle::Four,
        ] {
            let mut page = PageDocSession::new("w-mm-default-style", 1).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Default Style".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
            let mut seq = 0u32;
            let mut next_index = || {
                seq += 1;
                Ok(format!("a{seq}"))
            };
            super::super::mindmap_layout::add_default_mindmap_shapes(
                &mut page,
                "surf",
                ["mm-r", "mm-c1", "mm-c2", "mm-c3"],
                (100.0, 200.0),
                120.0,
                style,
                &mut next_index,
                10,
            )
            .unwrap();

            let (root_el, root_s) = shape_of(&page, "mm-r");
            let (c1_el, c1_s) = shape_of(&page, "mm-c1");
            let (_, c2_s) = shape_of(&page, "mm-c2");
            let (_, c3_s) = shape_of(&page, "mm-c3");

            match style {
                MindmapStyle::One => {
                    assert_eq!(root_s.fill_color, ColorValue::Single("#ffffff".into()));
                    assert_eq!(root_s.stroke_color, ColorValue::Single("#53b2ef".into()));
                    assert_eq!(root_s.stroke_width, 4.0);
                    assert_eq!(root_s.radius, 8.0);
                    assert_eq!(root_s.font_size, 20.0);
                    assert_eq!(root_s.font_weight, "600");
                    assert_eq!(root_s.padding, [11.0, 22.0]);
                    assert!(root_el.props["shadow"].is_object());

                    assert_eq!(c1_s.fill_color, ColorValue::Single("#ffffff".into()));
                    assert_eq!(c1_s.stroke_width, 3.0);
                    assert_ne!(c1_s.stroke_color, c2_s.stroke_color);
                    assert_ne!(c2_s.stroke_color, c3_s.stroke_color);
                    assert!(c1_el.props["shadow"].is_object());
                }
                MindmapStyle::Two => {
                    assert_eq!(root_s.fill_color, ColorValue::Single("#fcd34d".into()));
                    assert_eq!(
                        root_s.stroke_color,
                        ColorValue::Themed {
                            light: "#000000".into(),
                            dark: "#ffffff".into()
                        }
                    );
                    assert_eq!(root_s.radius, 3.0);
                    assert_eq!(root_el.props["shadow"]["offsetX"], 3);
                    assert_eq!(root_el.props["shadow"]["blur"], 0);
                    assert_eq!(c1_s.fill_color, ColorValue::Single("#84cfff".into()));
                    assert_eq!(c2_s.fill_color, ColorValue::Single("#84cfff".into()));
                }
                MindmapStyle::Three => {
                    assert_eq!(root_s.fill_color, ColorValue::Single("#fcd34d".into()));
                    assert_eq!(root_s.stroke_width, 0.0);
                    assert_eq!(root_s.radius, 10.0);
                    assert_eq!(c1_s.fill_color, ColorValue::Single("#ffffff".into()));
                    assert_eq!(c1_s.stroke_width, 2.0);
                    assert_eq!(c1_s.radius, 10.0);
                }
                MindmapStyle::Four => {
                    assert_eq!(root_s.fill_color, ColorValue::Single("transparent".into()));
                    assert_eq!(root_s.stroke_width, 0.0);
                    assert_eq!(root_s.font_family, "blocksuite:surface:Kalam");
                    assert_eq!(root_s.font_size, 22.0);
                    assert_eq!(root_s.font_weight, "700");
                    assert!(root_el.props["shadow"].is_null());
                    assert_eq!(c1_s.font_size, 18.0);
                    assert_eq!(c1_s.padding, [1.5, 10.0]);
                    assert!(c1_el.props["shadow"].is_null());
                }
            }
        }
    }

    #[test]
    fn set_mindmap_style_updates_entire_tree_respects_locked_and_undoes_in_one_step() {
        use blocksuite_playground_doc::read::{ColorValue, MindmapStyle};

        let doc = build_nested_mindmap_doc(&[], &[], &["mm-other"], false);
        let (_, app, win, headless) = start_mindmap_view(
            doc,
            PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        );
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["mm-root".into()], cx);
            })
        })
        .unwrap();
        let _ = frame(&app, win, &headless);

        let shape_of = |view: &PlaygroundView, id: &str| {
            let (_, el) = find_surface_element(view.page_snapshot().unwrap(), id).unwrap();
            let el = el.clone();
            let SurfaceElementKind::Shape(shape) = el.kind.clone() else {
                panic!("{id} is not a shape");
            };
            (el, shape)
        };
        let locked_before = app
            .update(|cx| win.update(cx, |view, _, _| shape_of(view, "mm-other")))
            .unwrap();

        for style in [
            MindmapStyle::One,
            MindmapStyle::Two,
            MindmapStyle::Three,
            MindmapStyle::Four,
        ] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert!(view.edgeless_set_mindmap_style(style, cx));
                })
            })
            .unwrap();
            let _ = frame(&app, win, &headless);

            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert_eq!(mindmap_of(view).style, style);
                    let (root_el, root_s) = shape_of(view, "mm-root");
                    let (_, outer_s) = shape_of(view, "mm-outer");
                    let (_, inner_s) = shape_of(view, "mm-inner");
                    let (grand_el, grand_s) = shape_of(view, "mm-grand");
                    let locked_now = shape_of(view, "mm-other");
                    assert_eq!(
                        locked_now, locked_before,
                        "locked sibling must never be mutated by style {style:?}"
                    );
                    match style {
                        MindmapStyle::One => {
                            assert_eq!(root_s.fill_color, ColorValue::Single("#ffffff".into()));
                            assert_eq!(root_s.stroke_color, ColorValue::Single("#53b2ef".into()));
                            assert_eq!(root_s.stroke_width, 4.0);
                            assert_eq!(outer_s.stroke_width, 3.0);
                            assert_eq!(outer_s.stroke_color, grand_s.stroke_color);
                            assert!(root_el.props["shadow"].is_object());
                        }
                        MindmapStyle::Two => {
                            assert_eq!(root_s.fill_color, ColorValue::Single("#fcd34d".into()));
                            assert_eq!(outer_s.fill_color, ColorValue::Single("#84cfff".into()));
                            assert_eq!(inner_s.fill_color, ColorValue::Single("#7ae2d5".into()));
                            assert_eq!(grand_s.fill_color, ColorValue::Single("#fcd34d".into()));
                            assert_eq!(root_s.radius, 3.0);
                            assert_eq!(grand_el.props["shadow"]["offsetX"], 3);
                        }
                        MindmapStyle::Three => {
                            assert_eq!(root_s.fill_color, ColorValue::Single("#fcd34d".into()));
                            assert_eq!(root_s.stroke_width, 0.0);
                            assert_eq!(outer_s.fill_color, ColorValue::Single("#ffffff".into()));
                            assert_eq!(outer_s.stroke_width, 2.0);
                            assert_ne!(outer_s.stroke_color, inner_s.stroke_color);
                            assert_ne!(inner_s.stroke_color, grand_s.stroke_color);
                            assert!(grand_el.props["shadow"].is_object());
                        }
                        MindmapStyle::Four => {
                            assert_eq!(root_s.fill_color, ColorValue::Single("transparent".into()));
                            assert_eq!(root_s.font_family, "blocksuite:surface:Kalam");
                            assert_eq!(root_s.font_size, 22.0);
                            assert!(root_el.props["shadow"].is_null());
                            assert_eq!(grand_s.font_size, 18.0);
                            assert!(grand_el.props["shadow"].is_null());
                        }
                    }
                })
            })
            .unwrap();
        }

        // Single-step Undo from Style 4 restores Style 3 on mindmap AND all unlocked nodes.
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.history(false, window, cx).unwrap();
            })
        })
        .unwrap();
        let _ = frame(&app, win, &headless);
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(mindmap_of(view).style, MindmapStyle::Three);
                let (root_el, root_s) = shape_of(view, "mm-root");
                let (grand_el, grand_s) = shape_of(view, "mm-grand");
                assert_eq!(root_s.fill_color, ColorValue::Single("#fcd34d".into()));
                assert_eq!(root_s.radius, 10.0);
                assert_eq!(root_s.font_family, "blocksuite:surface:Poppins");
                assert!(root_el.props["shadow"].is_object());
                assert_eq!(grand_s.fill_color, ColorValue::Single("#ffffff".into()));
                assert_eq!(grand_s.stroke_width, 2.0);
                assert!(grand_el.props["shadow"].is_object());
            })
        })
        .unwrap();

        // Adding a child node under Style 4 inherits Style 4 (transparent fill, Kalam, null shadow).
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["mm-grand".into()], cx);
                assert!(view.edgeless_set_mindmap_style(MindmapStyle::Four, cx));
                assert!(view.edgeless_add_mindmap_node(true, cx));
            })
        })
        .unwrap();
        let _ = frame(&app, win, &headless);
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let mm = mindmap_of(view);
                let new_child_id = mm
                    .nodes
                    .iter()
                    .find(|(_, d)| d.parent.as_deref() == Some("mm-grand"))
                    .map(|(id, _)| id.clone())
                    .expect("new child under mm-grand");
                let (child_el, child_s) = shape_of(view, &new_child_id);
                assert_eq!(child_s.fill_color, ColorValue::Single("transparent".into()));
                assert_eq!(child_s.stroke_width, 0.0);
                assert_eq!(child_s.font_family, "blocksuite:surface:Kalam");
                assert_eq!(child_s.font_size, 18.0);
                assert!(child_el.props["shadow"].is_null());
            })
        })
        .unwrap();
    }
}

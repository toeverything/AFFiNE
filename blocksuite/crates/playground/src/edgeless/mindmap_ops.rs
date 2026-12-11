//! Mindmap node interactions and toolbar commands.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use blocksuite_playground_doc::{
    read::{
        BlockContent, MindmapLayoutType, MindmapNodeDetail, MindmapStyle, PageSnapshot,
        SurfaceElementKind, SurfaceMindmap,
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
        collect_mindmap_geometry, compute_relayout_xywh, initial_drag_layout, subtree_ids,
    },
    next_spatial_index,
};

const MINDMAP_DEFAULT_NODE_W: f64 = 140.0;
const MINDMAP_DEFAULT_NODE_H: f64 = 52.0;
struct FoundMindmap<'a> {
    surface_id: &'a str,
    mindmap_id: &'a str,
    mindmap_locked: bool,
    mindmap: &'a SurfaceMindmap,
    node_rects: BTreeMap<String, [f64; 4]>,
    node_min_sizes: BTreeMap<String, (f64, f64)>,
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
                return Some(FoundMindmap {
                    surface_id: node.id.as_str(),
                    mindmap_id: el.id.as_str(),
                    mindmap_locked: el.locked_by_self,
                    mindmap: mm,
                    node_rects,
                    node_min_sizes,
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
        let found = find_mindmap_containing(self.snapshot.as_deref()?, &selected.id)?;
        (!found.mindmap_locked).then_some((&selected.id, found))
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
        let mut updated = existing.clone();
        updated.collapsed = !updated.collapsed;
        let surface_id = found.surface_id.to_string();
        let mindmap_id = found.mindmap_id.to_string();
        let upserts = vec![(selected.to_owned(), detail_to_spec(&updated))];
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.apply_mindmap_children_delta(&surface_id, &mindmap_id, &upserts, &[])?;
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
        let Ok(spatial_idx) = next_spatial_index(&snapshot) else {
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
        if let Some(p) = updated_mm.nodes.get_mut(&parent_id)
            && p.collapsed
        {
            p.collapsed = false;
            child_upserts.push((parent_id.clone(), detail_to_spec(p)));
        }
        let new_detail = MindmapNodeDetail {
            index: node_child_idx,
            parent: Some(parent_id),
            collapsed: false,
        };
        child_upserts.push((new_id.clone(), detail_to_spec(&new_detail)));
        updated_mm.nodes.insert(new_id.clone(), new_detail);

        let style = blocksuite_editor::surface::build_mindmap_tree(&updated_mm)
            .and_then(|tree| super::mindmap_node_style::mindmap_node_path(&tree.root, &new_id))
            .map_or_else(
                || super::mindmap_node_style::mindmap_node_style(updated_mm.style, 0, 1),
                |(branch, depth)| {
                    super::mindmap_node_style::mindmap_node_style(updated_mm.style, branch, depth)
                },
            );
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
                for (field, value) in &style {
                    page.set_surface_element_field(
                        &surface_id,
                        &new_id_clone,
                        field,
                        super::mindmap_node_style::style_field(value),
                        now_ms,
                    )?;
                }
                page.apply_mindmap_children_delta(&surface_id, &mindmap_id, &child_upserts, &[])?;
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

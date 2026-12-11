//! Commit mindmap drop operations through the live document tree.

use std::collections::{BTreeSet, HashMap};

use blocksuite_playground_doc::{
    DocResult,
    fractional_index::generate_key_between,
    read::{BlockContent, MindmapNodeDetail, SurfaceElement, SurfaceElementKind, SurfaceMindmap},
    schema::{MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    MindmapBranchDrag, MindmapBranchDrop,
    mindmap_layout::{
        collect_mindmap_geometry, compute_relayout_xywh, page_group_parents, subtree_ids,
        surface_element_unlocked,
    },
    next_spatial_index,
};

fn detail(node: &MindmapNodeDetail) -> MindmapNodeSpec {
    MindmapNodeSpec {
        index: node.index.clone(),
        parent: node.parent.clone(),
        collapsed: node.collapsed,
    }
}

fn inserted_node(
    map: &SurfaceMindmap,
    old: &MindmapNodeDetail,
    id: &str,
    parent: &str,
    sibling: Option<&(String, bool)>,
) -> Option<MindmapNodeDetail> {
    let mut siblings = map
        .nodes
        .iter()
        .filter(|(node, d)| node.as_str() != id && d.parent.as_deref() == Some(parent))
        .collect::<Vec<_>>();
    siblings.sort_unstable_by(|(a, x), (b, y)| x.index.cmp(&y.index).then_with(|| a.cmp(b)));
    let at = if let Some((anchor, after)) = sibling {
        siblings.iter().position(|(node, _)| *node == anchor)? + usize::from(*after)
    } else {
        siblings.len()
    };
    let previous = at
        .checked_sub(1)
        .and_then(|i| siblings.get(i))
        .map(|(_, d)| d.index.as_str());
    let next = siblings.get(at).map(|(_, d)| d.index.as_str());
    let same_slot = old.parent.as_deref() == Some(parent)
        && previous.is_none_or(|index| index < old.index.as_str())
        && next.is_none_or(|index| old.index.as_str() < index);
    let index = if same_slot || (previous.is_none() && next.is_none()) {
        old.index.clone()
    } else {
        generate_key_between(previous, next).ok()?
    };
    Some(MindmapNodeDetail {
        index,
        parent: Some(parent.into()),
        collapsed: old.collapsed,
    })
}

fn node_positions(
    elements: &[SurfaceElement],
    map: &SurfaceMindmap,
    root_pos: Option<(&str, (f32, f32))>,
    groups: &HashMap<&str, &SurfaceElement>,
    drag: &MindmapBranchDrag,
) -> Vec<(String, [f64; 4])> {
    let (mut rects, min) = collect_mindmap_geometry(elements, map);
    if let Some((root, (x, y))) = root_pos
        && let Some(rect) = rects.get_mut(root)
    {
        rect[0] = x.into();
        rect[1] = y.into();
    }
    compute_relayout_xywh(map, &rects, &min)
        .into_iter()
        .filter(|(id, r)| {
            surface_element_unlocked(elements, groups, id)
                && elements
                    .iter()
                    .find(|element| element.id == *id)
                    .is_some_and(|element| {
                        matches!(&element.kind, SurfaceElementKind::Shape(shape)
                if shape.xywh != *r && !drag.stationary_node_moved(id, shape.xywh))
                    })
        })
        .collect()
}

fn node_style_changes(
    elements: &[SurfaceElement],
    map: &SurfaceMindmap,
    groups: &HashMap<&str, &SurfaceElement>,
) -> Vec<(String, String, serde_json::Value)> {
    let Some(tree) = blocksuite_editor::surface::build_mindmap_tree(map) else {
        return Vec::new();
    };
    let by_id: HashMap<_, _> = elements
        .iter()
        .map(|element| (element.id.as_str(), element))
        .collect();
    let mut changes = Vec::new();
    let mut pending = vec![(&tree.root, 0, 0)];
    while let Some((node, branch, depth)) = pending.pop() {
        pending.extend(
            node.children
                .iter()
                .enumerate()
                .map(|(index, child)| (child, if depth == 0 { index } else { branch }, depth + 1)),
        );
        if let Some(element) = by_id.get(node.id.as_str())
            && matches!(element.kind, SurfaceElementKind::Shape(_))
            && surface_element_unlocked(elements, groups, &node.id)
        {
            let style = super::mindmap_node_style::mindmap_node_style(map.style, branch, depth);
            changes.extend(style.into_iter().filter_map(|(field, value)| {
                (element.props.get(&field) != Some(&value)).then(|| (node.id.clone(), field, value))
            }));
        }
    }
    changes
}

impl PlaygroundView {
    pub(in crate::edgeless) fn begin_mindmap_branch_drag(
        &mut self,
        id: &str,
        point: (f32, f32),
    ) -> bool {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let Some(drag) =
            MindmapBranchDrag::begin(snapshot, &self.edgeless.authoring.painted_items, id, point)
        else {
            return false;
        };
        self.edgeless.authoring.gesture =
            Some(super::EdgelessGesture::DragMindmapBranch(Box::new(drag)));
        true
    }

    pub(in crate::edgeless) fn finish_mindmap_branch_drag(
        &mut self,
        drag: MindmapBranchDrag,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        cx.notify();
        if !drag.active
            || drag.target == MindmapBranchDrop::Stay
            || self.is_edgeless_write_readonly()
        {
            return None;
        }
        let snapshot = self.snapshot.clone()?;
        let surface = snapshot.block(&drag.surface_id)?;
        let BlockContent::Surface { elements, .. } = &surface.content else {
            return None;
        };
        let maps = |id: &str| {
            elements
                .iter()
                .find(|el| el.id == id)
                .and_then(|el| match &el.kind {
                    SurfaceElementKind::Mindmap(map) => Some(map),
                    _ => None,
                })
        };
        let groups = page_group_parents(&snapshot);
        let is_unlocked = |id| surface_element_unlocked(elements, &groups, id);
        let original = maps(&drag.source_map_id)?;
        if groups
            .get(drag.source_map_id.as_str())
            .map(|group| group.id.as_str())
            != drag.source_group.as_deref()
        {
            return None;
        }
        let old = original.nodes.get(&drag.source_id)?;
        old.parent.as_ref()?;
        let moving = subtree_ids(original, BTreeSet::from([drag.source_id.clone()]), |_| true);
        if moving != *drag.moving
            || !is_unlocked(&drag.source_map_id)
            || moving.iter().any(|id| !is_unlocked(id))
        {
            return None;
        }

        let mut source = original.clone();
        let mut target_delta = Vec::new();
        let mut destination = None;
        let mut detach = None;
        let mut remove = Vec::new();
        match &drag.target {
            MindmapBranchDrop::Stay => return None,
            MindmapBranchDrop::Detach => {
                let mut detached = original.clone();
                detached.nodes.retain(|id, _| moving.contains(id));
                detached.nodes.get_mut(&drag.source_id)?.parent = None;
                let painted = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == drag.source_id)?
                    .rect;
                let (dx, dy) = drag.delta();
                let origin = (painted.x + dx, painted.y + dy);
                let index = next_spatial_index(&snapshot).ok()?;
                let client = self.page()?.client_id();
                let id = self.edgeless.authoring.next_id("mindmap", client);
                let seed = (self.edgeless.authoring.next_id_seq as i32)
                    .wrapping_mul(89)
                    .wrapping_add(1);
                let children = detached
                    .nodes
                    .iter()
                    .map(|(id, node)| (id.clone(), detail(node)))
                    .collect();
                let spec = SurfaceElementSpec::Mindmap {
                    seed,
                    layout_type: detached.layout_type as i32,
                    style: detached.style as i32,
                    children,
                };
                detach = Some((id, index, spec, detached, origin));
                remove.extend(moving.iter().cloned());
            }
            MindmapBranchDrop::Attach {
                map_id,
                parent_id,
                sibling,
            } => {
                if !is_unlocked(map_id) || !is_unlocked(parent_id) || moving.contains(parent_id) {
                    return None;
                }
                let target = maps(map_id)?;
                let parent = target.nodes.get(parent_id)?;
                let new_node =
                    inserted_node(target, old, &drag.source_id, parent_id, sibling.as_ref())?;
                let same = map_id == &drag.source_map_id;
                if same && new_node == *old && !parent.collapsed {
                    return None;
                }
                if same {
                    source
                        .nodes
                        .insert(drag.source_id.clone(), new_node.clone());
                    if let Some(parent) = source.nodes.get_mut(parent_id) {
                        parent.collapsed = false;
                    }
                } else {
                    let mut target = target.clone();
                    for id in &moving {
                        if target.nodes.contains_key(id) {
                            return None;
                        }
                        let incoming = if id == &drag.source_id {
                            &new_node
                        } else {
                            original.nodes.get(id)?
                        };
                        target.nodes.insert(id.clone(), incoming.clone());
                        target_delta.push((id.clone(), detail(incoming)));
                    }
                    target.nodes.get_mut(parent_id)?.collapsed = false;
                    destination = Some((map_id.clone(), target));
                    remove.extend(moving.iter().cloned());
                }
                if same {
                    target_delta.push((drag.source_id.clone(), detail(&new_node)));
                }
                if parent.collapsed {
                    let mut expanded = detail(parent);
                    expanded.collapsed = false;
                    target_delta.push((parent_id.clone(), expanded));
                }
            }
        }
        for id in &remove {
            source.nodes.remove(id);
        }
        let mut positions = node_positions(elements, &source, None, &groups, &drag);
        let mut styles = node_style_changes(elements, &source, &groups);
        if let Some((_, map)) = &destination {
            positions.extend(node_positions(elements, map, None, &groups, &drag));
            styles.extend(node_style_changes(elements, map, &groups));
        }
        if let Some((_, _, _, map, origin)) = &detach {
            styles.extend(node_style_changes(elements, map, &groups));
            let detached_positions = node_positions(
                elements,
                map,
                Some((&drag.source_id, *origin)),
                &groups,
                &drag,
            );
            let placed: BTreeSet<_> = detached_positions
                .iter()
                .map(|(id, _)| id.as_str())
                .collect();
            let (dx, dy) = drag.delta();
            positions.extend(
                elements
                    .iter()
                    .filter(|element| {
                        moving.contains(&element.id) && !placed.contains(element.id.as_str())
                    })
                    .filter_map(|element| match &element.kind {
                        SurfaceElementKind::Shape(shape) => {
                            let [x, y, w, h] = shape.xywh;
                            Some((
                                element.id.clone(),
                                [x + f64::from(dx), y + f64::from(dy), w, h],
                            ))
                        }
                        _ => None,
                    }),
            );
            positions.extend(detached_positions);
        }
        let now_ms = self.now_ms(cx) as u64;
        let sid = &drag.surface_id;
        let commit = self
            .page_mut()
            .ok()?
            .structural_edit(now_ms, |page| -> DocResult {
                let own_delta = if destination.is_none() {
                    target_delta.as_slice()
                } else {
                    &[]
                };
                page.apply_mindmap_children_delta(sid, &drag.source_map_id, own_delta, &remove)?;
                if let Some((target, _)) = &destination {
                    page.apply_mindmap_children_delta(sid, target, &target_delta, &[])?;
                }
                if let Some((id, index, spec, _, _)) = &detach {
                    page.add_surface_element(sid, id.clone(), index, spec.clone(), now_ms)?;
                }
                for (id, field, value) in &styles {
                    page.set_surface_element_field(
                        sid,
                        id,
                        field,
                        super::mindmap_node_style::style_field(value),
                        now_ms,
                    )?;
                }
                for (id, xywh) in &positions {
                    page.set_surface_element_field(
                        sid,
                        id,
                        "xywh",
                        SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .ok()
            .flatten()?;
        self.did_edgeless_doc_commit(commit, cx);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use ui::MouseMoveEvent;

    use super::*;
    use crate::edgeless::{
        EdgelessGesture,
        canvas_interaction_tests::{pointer, press, release},
        edgeless_canvas_media_tests::{click, frame},
        edgeless_toolbar_tests::start_edgeless_toolbar_view,
        find_surface_element,
    };

    fn mindmap(view: &PlaygroundView) -> &SurfaceMindmap {
        let (_, element) = find_surface_element(view.page_snapshot().unwrap(), "mm-1").unwrap();
        let SurfaceElementKind::Mindmap(map) = &element.kind else {
            panic!("expected map");
        };
        map
    }

    #[test]
    fn mindmap_add_sibling_keeps_fractional_order_and_starts_text_editing() {
        let (platform, app, win, headless) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["mm-c1".into()], cx)
            })
        })
        .unwrap();
        click(
            &app,
            win,
            &headless,
            &platform,
            "edgeless.mindmap.add_sibling",
        );
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let id = view.edgeless_selection().first().unwrap();
                let map = mindmap(view);
                assert_eq!(map.nodes[id].parent.as_deref(), Some("mm-root"));
                assert!(map.nodes["mm-c1"].index < map.nodes[id].index);
                assert!(map.nodes[id].index < map.nodes["mm-c2"].index);
                let editor = view
                    .edgeless
                    .authoring
                    .label_editor()
                    .expect("new node editor");
                assert_eq!(editor.target.item_id(), id);
                assert_eq!(editor.input.text, "New node");
            })
        })
        .unwrap();
    }

    #[test]
    fn mindmap_branch_drop_uses_the_indicator_for_reparent_and_reorder() {
        for (end, parent) in [((740.0, 575.0), "mm-c2"), ((700.0, 617.0), "mm-root")] {
            let (_, app, win, headless) = start_edgeless_toolbar_view();
            app.update(|cx| win.update(cx, |view, window, cx| {
                let start_pos = view.edgeless.authoring.painted_items.iter().find(|item| item.id == "mm-c1").unwrap().rect.center();
                let start = pointer(view, window, start_pos);
                let destination = pointer(view, window, end);
                view.on_edgeless_left_down(&press(start, 1), window, cx);
                view.on_edgeless_pointer_move(&MouseMoveEvent { position: destination, pressed_button: Some(ui::MouseButton::Left), modifiers: Default::default() }, window, cx);
                let Some(EdgelessGesture::DragMindmapBranch(drag)) = &view.edgeless.authoring.gesture else { panic!("expected branch drag"); };
                assert!(matches!(&drag.target, MindmapBranchDrop::Attach { parent_id, .. } if parent_id == parent));
                assert_eq!(mindmap(view).nodes["mm-c1"].parent.as_deref(), Some("mm-root"));
            })).unwrap();
            let shot = frame(&app, win, &headless);
            let marker = shot.elements["edgeless.mindmap.drop_indicator"].bounds;
            assert_eq!((marker.width, marker.height), (48.0, 22.0));
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let destination = pointer(view, window, end);
                    view.on_edgeless_left_up(&release(destination), window, cx);
                    let map = mindmap(view);
                    assert_eq!(map.nodes["mm-c1"].parent.as_deref(), Some(parent));
                    if parent == "mm-root" {
                        assert!(map.nodes["mm-c1"].index > map.nodes["mm-c2"].index);
                    }
                })
            })
            .unwrap();
        }
    }
}

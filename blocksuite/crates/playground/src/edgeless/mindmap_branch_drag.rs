//! Commit mindmap drop operations through the live document tree.

use std::collections::{BTreeSet, HashMap, HashSet};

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

struct BranchCleanup<'a> {
    map_id: &'a str,
    removals: Vec<String>,
    upserts: Vec<(String, MindmapNodeSpec)>,
}

fn plan_branch_cleanup<'a>(
    elements: &'a [SurfaceElement],
    source: &str,
    destination: Option<&str>,
    moving: &BTreeSet<String>,
    is_unlocked: impl Fn(&str) -> bool,
) -> Option<Vec<BranchCleanup<'a>>> {
    let mut plan = Vec::new();
    for element in elements {
        if element.id == source
            || Some(element.id.as_str()) == destination
            || !matches!(element.kind, SurfaceElementKind::Mindmap(_))
        {
            continue;
        }
        // The typed tree hides duplicate memberships and their parent links.
        let Some(children) = element
            .props
            .get("children")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        let removals: Vec<_> = moving
            .iter()
            .filter(|id| children.contains_key(*id))
            .cloned()
            .collect();
        if removals.is_empty() {
            continue;
        }
        if !is_unlocked(&element.id) {
            return None;
        }

        let parent_of = |id: &str| {
            children
                .get(id)?
                .get("parent")?
                .as_str()
                .filter(|id| !id.is_empty())
        };
        let mut upserts = Vec::new();
        for (id, node) in children {
            if moving.contains(id) {
                continue;
            }
            let Some(parent) = parent_of(id).filter(|parent| moving.contains(*parent)) else {
                continue;
            };
            if !is_unlocked(id) {
                return None;
            }
            let mut ancestor = Some(parent);
            for _ in &removals {
                let Some(removed) = ancestor.filter(|ancestor| moving.contains(*ancestor)) else {
                    break;
                };
                ancestor = parent_of(removed);
            }
            let parent = ancestor
                .filter(|ancestor| {
                    *ancestor != id
                        && !moving.contains(*ancestor)
                        && children.contains_key(*ancestor)
                })
                .map(str::to_owned);
            upserts.push((
                id.clone(),
                MindmapNodeSpec {
                    index: node
                        .get("index")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("a0")
                        .into(),
                    parent,
                    collapsed: node
                        .get("collapsed")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                },
            ));
        }

        // If the old root moved, let one surviving branch root keep the others attached.
        let surviving_root = children
            .keys()
            .find(|id| !moving.contains(*id) && parent_of(id).is_none())
            .or_else(|| {
                upserts
                    .iter()
                    .find(|(_, node)| node.parent.is_none())
                    .map(|(id, _)| id)
            })
            .cloned();
        if let Some(root) = surviving_root {
            for (id, node) in &mut upserts {
                if *id != root && node.parent.is_none() {
                    node.parent = Some(root.clone());
                }
            }
        }
        plan.push(BranchCleanup {
            map_id: &element.id,
            removals,
            upserts,
        });
    }
    Some(plan)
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
        let is_unlocked = |id: &str| surface_element_unlocked(elements, &groups, id);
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

        let target_map = match &drag.target {
            MindmapBranchDrop::Attach { map_id, .. } => Some(map_id.as_str()),
            _ => None,
        };
        let crosses_maps = target_map != Some(drag.source_map_id.as_str());
        let (remove, cleanup) = if crosses_maps {
            (
                moving.iter().cloned().collect::<Vec<_>>(),
                plan_branch_cleanup(
                    elements,
                    &drag.source_map_id,
                    target_map,
                    &moving,
                    is_unlocked,
                )?,
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let mut source = original.clone();
        let mut target_delta = Vec::new();
        let mut unhide_ids = Vec::new();
        let mut destination = None;
        let mut detach = None;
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
                let index =
                    next_spatial_index(&snapshot, &self.edgeless_runtime.surface_cards).ok()?;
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
                }
                if same {
                    target_delta.push((drag.source_id.clone(), detail(&new_node)));
                }
                if parent.collapsed {
                    let mut expanded = detail(parent);
                    expanded.collapsed = false;
                    target_delta.push((parent_id.clone(), expanded));
                    let hidden_elements: HashSet<&str> = elements
                        .iter()
                        .filter(|el| el.hidden)
                        .map(|el| el.id.as_str())
                        .collect();
                    unhide_ids = super::mindmap_layout::mindmap_collapse_visibility_targets(
                        target, parent_id, false,
                    )
                    .into_iter()
                    .filter(|id| hidden_elements.contains(id.as_str()))
                    .collect();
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
                for cleanup in &cleanup {
                    page.apply_mindmap_children_delta(
                        sid,
                        cleanup.map_id,
                        &cleanup.upserts,
                        &cleanup.removals,
                    )?;
                }
                if let Some((target, _)) = &destination {
                    page.apply_mindmap_children_delta(sid, target, &target_delta, &[])?;
                }
                for id in &unhide_ids {
                    page.set_surface_element_field(
                        sid,
                        id,
                        "hidden",
                        SessionValue::Any(Any::False),
                        now_ms,
                    )?;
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

    #[test]
    fn mindmap_conflict_redrag_preserves_forks_and_respects_map_and_group_locks() {
        for lock in [None, Some("mm-c"), Some("outer-c")] {
            let (_, app, win, headless) = start_edgeless_toolbar_view();
            let nodes = |parent: &str| {
                [
                    (
                        "mm-c1".into(),
                        MindmapNodeSpec {
                            index: "a1".into(),
                            parent: Some(parent.into()),
                            collapsed: false,
                        },
                    ),
                    (
                        "mm-c2".into(),
                        MindmapNodeSpec {
                            index: "a2".into(),
                            parent: Some("mm-c1".into()),
                            collapsed: false,
                        },
                    ),
                ]
            };
            let assert_owners = |page: &PageDocSession, wire: &[&str], projected: &str| {
                let snapshot = page.read_page_snapshot().unwrap();
                let BlockContent::Surface { elements, .. } =
                    &snapshot.block("surf").unwrap().content
                else {
                    panic!("expected surface");
                };
                for node in ["mm-c1", "mm-c2"] {
                    let raw: Vec<_> = elements
                        .iter()
                        .filter(|element| {
                            element
                                .props
                                .get("children")
                                .is_some_and(|children| children.get(node).is_some())
                        })
                        .map(|element| element.id.as_str())
                        .collect();
                    assert_eq!(raw, wire);
                    let visible: Vec<_> = elements.iter()
                    .filter(|element| matches!(&element.kind, SurfaceElementKind::Mindmap(map) if map.nodes.contains_key(node)))
                    .map(|element| element.id.as_str())
                    .collect();
                    assert_eq!(visible, [projected]);
                }
            };

            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let page = view.page_mut().unwrap();
                    page.structural_edit(200, |page| {
                        page.apply_mindmap_children_delta("surf", "mm-1", &nodes("mm-root"), &[])?;
                        for (map, root, xywh, shape_index, map_index) in [
                            ("mm-b", "root-b", "[120,440,140,52]", "aA", "aB"),
                            ("mm-c", "root-c", "[120,650,140,52]", "aC", "aD"),
                            ("mm-d", "root-d", "[950,470,140,52]", "aE", "aF"),
                        ] {
                            page.add_surface_element(
                                "surf",
                                root,
                                shape_index,
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: xywh.into(),
                                    seed: 31,
                                    filled: true,
                                    text: None,
                                },
                                200,
                            )?;
                            page.add_surface_element(
                                "surf",
                                map,
                                map_index,
                                SurfaceElementSpec::Mindmap {
                                    seed: 32,
                                    style: 1,
                                    layout_type: 0,
                                    children: vec![(
                                        root.into(),
                                        MindmapNodeSpec {
                                            index: "a0".into(),
                                            parent: None,
                                            collapsed: false,
                                        },
                                    )],
                                },
                                200,
                            )?;
                        }
                        for (id, index, child) in
                            [("inner-c", "aG", "mm-c"), ("outer-c", "aH", "inner-c")]
                        {
                            page.add_surface_element(
                                "surf",
                                id,
                                index,
                                SurfaceElementSpec::Group {
                                    title: String::new(),
                                    seed: 33,
                                    children: vec![child.into()],
                                },
                                200,
                            )?;
                        }
                        if let Some(id) = lock {
                            page.set_surface_element_field(
                                "surf",
                                id,
                                "lockedBySelf",
                                SessionValue::Any(Any::True),
                                200,
                            )?;
                        }
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                    let seed = page.encode_update_v1().unwrap();
                    for (client, map, root) in [(3101, "mm-b", "root-b"), (3102, "mm-c", "root-c")]
                    {
                        let mut peer = PageDocSession::new(page.guid(), client).unwrap();
                        peer.apply_remote_update_v1(&seed).unwrap();
                        let commit = peer
                            .structural_edit(300, |peer| {
                                peer.apply_mindmap_children_delta(
                                    "surf",
                                    "mm-1",
                                    &[],
                                    &["mm-c1".into(), "mm-c2".into()],
                                )?;
                                peer.apply_mindmap_children_delta("surf", map, &nodes(root), &[])?;
                                if map == "mm-c" {
                                    let mut extra = Vec::new();
                                    for (id, index, xywh, parent) in [
                                        ("fork", "aI", "[400,650,140,52]", "mm-c2"),
                                        ("fork-leaf", "aJ", "[550,650,140,52]", "fork"),
                                    ] {
                                        peer.add_surface_element(
                                            "surf",
                                            id,
                                            index,
                                            SurfaceElementSpec::Shape {
                                                shape_type: "rect".into(),
                                                xywh: xywh.into(),
                                                seed: 34,
                                                filled: true,
                                                text: None,
                                            },
                                            300,
                                        )?;
                                        extra.push((
                                            id.into(),
                                            MindmapNodeSpec {
                                                index: index.into(),
                                                parent: Some(parent.into()),
                                                collapsed: false,
                                            },
                                        ));
                                    }
                                    peer.apply_mindmap_children_delta("surf", map, &extra, &[])?;
                                }
                                Ok(())
                            })
                            .unwrap()
                            .unwrap();
                        page.apply_remote_update_v1(&commit.update).unwrap();
                    }
                    assert_owners(page, &["mm-b", "mm-c"], "mm-b");
                    if lock.is_some() {
                        page.stop_capturing().unwrap();
                        page.set_surface_element_field(
                            "surf",
                            "root-d",
                            "rotate",
                            SessionValue::Any(Any::Integer(10)),
                            400,
                        )
                        .unwrap();
                        page.stop_capturing().unwrap();
                    }
                    view.refresh_document();
                    cx.notify();
                })
            })
            .unwrap();

            frame(&app, win, &headless);
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let center = |id: &str| {
                        view.edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|item| item.id == id)
                            .unwrap()
                            .rect
                            .center()
                    };
                    let start = pointer(view, window, center("mm-c1"));
                    let end = pointer(view, window, center("root-d"));
                    let revision = view.doc_rev();
                    let page = view.page().unwrap();
                    let before = page.encode_update_v1().unwrap();
                    let history = (page.can_undo(), page.can_redo());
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
                    assert!(matches!(&view.edgeless.authoring.gesture,
                    Some(EdgelessGesture::DragMindmapBranch(drag))
                        if drag.source_map_id == "mm-b" && matches!(&drag.target,
                            MindmapBranchDrop::Attach { map_id, parent_id, .. }
                                if map_id == "mm-d" && parent_id == "root-d")));
                    view.on_edgeless_left_up(&release(end), window, cx);
                    if let Some(lock) = lock {
                        let page = view.page().unwrap();
                        assert_eq!(view.doc_rev(), revision, "{lock}");
                        assert_eq!(page.encode_update_v1().unwrap(), before, "{lock}");
                        assert_eq!((page.can_undo(), page.can_redo()), history, "{lock}");
                        assert_owners(page, &["mm-b", "mm-c"], "mm-b");
                        view.history(false, window, cx).unwrap();
                        let (_, marker) =
                            find_surface_element(view.page_snapshot().unwrap(), "root-d").unwrap();
                        assert_eq!(marker.rotate, 0.0, "{lock}");
                        assert_owners(view.page().unwrap(), &["mm-b", "mm-c"], "mm-b");
                        return;
                    }
                    assert_eq!(view.doc_rev(), revision + 1);
                    assert_owners(view.page().unwrap(), &["mm-d"], "mm-d");
                    let (_, destination) =
                        find_surface_element(view.page_snapshot().unwrap(), "mm-d").unwrap();
                    assert_eq!(destination.props["children"]["mm-c1"]["parent"], "root-d");
                    let assert_fork = |view: &PlaygroundView, parent: &str| {
                        let (_, former_owner) =
                            find_surface_element(view.page_snapshot().unwrap(), "mm-c").unwrap();
                        let children = &former_owner.props["children"];
                        assert_eq!(children["fork"]["parent"], parent);
                        assert_eq!(children["fork-leaf"]["parent"], "fork");
                    };
                    assert_fork(view, "root-c");
                    view.history(false, window, cx).unwrap();
                    assert_owners(view.page().unwrap(), &["mm-b", "mm-c"], "mm-b");
                    assert_fork(view, "mm-c2");
                    view.history(true, window, cx).unwrap();
                    assert_owners(view.page().unwrap(), &["mm-d"], "mm-d");
                    assert_fork(view, "root-c");
                })
            })
            .unwrap();
        }
    }
}

use std::collections::HashSet;

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};

use super::is_registered_surface_card;

use super::{
    EdgelessAuthoringState, SpatialItemInfo, SpatialItemKind, WorldRect, note_scale, parse_xywh,
    prop_bool, prop_f32,
};

fn resolve_endpoint_world_point(
    ep: &blocksuite_playground_doc::read::ConnectorEndpoint,
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
    snapshot: &PageSnapshot,
) -> Option<(f32, f32)> {
    if let Some(target_id) = ep.id.as_deref() {
        let [rx, ry] = ep.position.unwrap_or([0.5, 0.5]);
        if let Some(el) = elements.iter().find(|e| e.id == target_id) {
            let xywh = match &el.kind {
                SurfaceElementKind::Shape(s) => Some(s.xywh),
                SurfaceElementKind::Brush(b) => Some(b.xywh),
                SurfaceElementKind::Highlighter(h) => Some(h.xywh),
                SurfaceElementKind::Text(t) => Some(t.xywh),
                _ => None,
            };
            if let Some([x, y, w, h]) = xywh {
                return Some(((x + rx * w) as f32, (y + ry * h) as f32));
            }
        }
        if let Some(node) = snapshot.block(target_id) {
            let xywh_str = match &node.content {
                BlockContent::Note { xywh, .. }
                | BlockContent::Frame { xywh, .. }
                | BlockContent::EdgelessText { xywh, .. } => Some(xywh.as_str()),
                _ => node.props.get("prop:xywh").and_then(|v| v.as_str()),
            };
            if let Some(r) = xywh_str.and_then(parse_xywh) {
                return Some((r.x + (rx as f32) * r.w, r.y + (ry as f32) * r.h));
            }
        }
    }
    ep.position.map(|[x, y]| (x as f32, y as f32))
}

fn connector_world_bounds(
    conn: &blocksuite_playground_doc::read::SurfaceConnector,
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
    snapshot: &PageSnapshot,
) -> [f64; 4] {
    let p0 = resolve_endpoint_world_point(&conn.source, elements, snapshot).unwrap_or((0.0, 0.0));
    let p1 = resolve_endpoint_world_point(&conn.target, elements, snapshot)
        .unwrap_or((p0.0 + 120.0, p0.1 + 60.0));
    let min_x = p0.0.min(p1.0) as f64;
    let min_y = p0.1.min(p1.1) as f64;
    let max_x = p0.0.max(p1.0) as f64;
    let max_y = p0.1.max(p1.1) as f64;
    [
        min_x,
        min_y,
        (max_x - min_x).max(16.0),
        (max_y - min_y).max(16.0),
    ]
}

/// Synchronize any newly selected element IDs from `snapshot` into `authoring.painted_items`
/// so `build_edgeless_element_toolbar` and `single_selected` see programmatically created items
/// (quick-connect clones, sliced notes, mindmap branches) on Frame 1 before `EdgelessCanvas::paint`.
pub fn sync_selection_from_snapshot(
    authoring: &mut EdgelessAuthoringState,
    snapshot: &PageSnapshot,
) {
    if authoring.selection.is_empty() {
        return;
    }
    let painted_ids: Option<HashSet<&str>> =
        (authoring.selection.len() > 4 && authoring.painted_items.len() > 4).then(|| {
            authoring
                .painted_items
                .iter()
                .map(|p| p.id.as_str())
                .collect()
        });
    let missing: Vec<String> = authoring
        .selection
        .iter()
        .filter(|id| match &painted_ids {
            Some(set) => !set.contains(id.as_str()),
            None => !authoring.painted_items.iter().any(|p| p.id == **id),
        })
        .cloned()
        .collect();
    if missing.is_empty() {
        return;
    }
    let Some(root) = snapshot.root.as_ref() else {
        return;
    };
    let mut mindmap_members = std::collections::BTreeSet::new();
    let mut locked_roots: Vec<&str> = Vec::new();
    for node in root.walk() {
        if let BlockContent::Surface { elements, .. } = &node.content {
            for el in elements {
                match &el.kind {
                    SurfaceElementKind::Mindmap(mm) => {
                        mindmap_members.extend(mm.nodes.keys().cloned());
                    }
                    SurfaceElementKind::Group { .. } if el.locked_by_self => {
                        locked_roots.push(el.id.as_str());
                    }
                    _ => {}
                }
            }
        }
    }
    let locked_group_members: HashSet<&str> = if locked_roots.is_empty() {
        HashSet::new()
    } else {
        let mut group_children: std::collections::HashMap<&str, &[String]> =
            std::collections::HashMap::new();
        for node in root.walk() {
            if let BlockContent::Surface { elements, .. } = &node.content {
                for el in elements {
                    if let SurfaceElementKind::Group { children, .. } = &el.kind {
                        group_children.insert(el.id.as_str(), children.as_slice());
                    }
                }
            }
        }
        let mut protected = HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        for gid in locked_roots {
            if protected.insert(gid) {
                queue.push_back(gid);
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(children) = group_children.get(cur) {
                for cid in *children {
                    if protected.insert(cid.as_str()) {
                        queue.push_back(cid.as_str());
                    }
                }
            }
        }
        protected
    };
    let mut items = authoring.painted_items.to_vec();
    for id in &missing {
        if let Some(node) = snapshot.block(id) {
            let is_surface_direct_child = root.children.iter().any(|c| {
                matches!(c.content, BlockContent::Surface { .. })
                    && c.children.iter().any(|ch| ch.id == *id)
            });
            let (kind, xywh_str) = match &node.content {
                BlockContent::Note { xywh, .. } => (SpatialItemKind::Note, Some(xywh.as_str())),
                BlockContent::Frame { xywh, .. } => (SpatialItemKind::Frame, Some(xywh.as_str())),
                BlockContent::EdgelessText { xywh, .. } => {
                    (SpatialItemKind::EdgelessText, Some(xywh.as_str()))
                }
                _ if is_surface_direct_child
                    && is_registered_surface_card(node, &authoring.surface_cards) =>
                {
                    (
                        SpatialItemKind::SurfaceCard,
                        node.props.get("prop:xywh").and_then(|v| v.as_str()),
                    )
                }
                _ => (
                    SpatialItemKind::SurfaceBlock,
                    node.props.get("prop:xywh").and_then(|v| v.as_str()),
                ),
            };
            let card_rotatable = kind == SpatialItemKind::SurfaceCard
                && authoring
                    .surface_cards
                    .get(&node.flavour)
                    .is_some_and(|r| r.rotatable());
            if card_rotatable {
                authoring.rotatable_card_ids.insert(id.clone());
            }
            let rect = xywh_str
                .and_then(parse_xywh)
                .unwrap_or_else(|| WorldRect::new(0.0, 0.0, 200.0, 120.0));
            let rotate_deg = if kind == SpatialItemKind::SurfaceCard && !card_rotatable {
                0.0
            } else {
                prop_f32(node, "prop:rotate", 0.0)
            };
            items.push(SpatialItemInfo {
                id: id.clone(),
                kind,
                shape_type: None,
                surface_id: None,
                rect,
                rotate_deg,
                index: node
                    .props
                    .get("prop:index")
                    .and_then(|v| v.as_str())
                    .unwrap_or("a0")
                    .to_string(),
                scale: if kind == SpatialItemKind::Note {
                    note_scale(node)
                } else if kind == SpatialItemKind::SurfaceCard {
                    prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0)
                } else {
                    1.0
                },
                stroke_width: 0.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: prop_bool(node, "prop:lockedBySelf", false)
                    || locked_group_members.contains(node.id.as_str()),
                in_mindmap: false,
                is_mindmap_container: false,
            });
            continue;
        }
        'surface_search: for node in root.walk() {
            let BlockContent::Surface { elements, .. } = &node.content else {
                continue;
            };
            for el in elements {
                if el.id != *id {
                    continue;
                }
                let (kind, shape_type, xywh) = match &el.kind {
                    SurfaceElementKind::Shape(s) => {
                        (SpatialItemKind::Shape, Some(s.shape_type), Some(s.xywh))
                    }
                    SurfaceElementKind::Connector(conn) => (
                        SpatialItemKind::Connector,
                        None,
                        Some(connector_world_bounds(conn, elements, snapshot)),
                    ),
                    SurfaceElementKind::Brush(b) => (SpatialItemKind::Brush, None, Some(b.xywh)),
                    SurfaceElementKind::Highlighter(h) => {
                        (SpatialItemKind::Highlighter, None, Some(h.xywh))
                    }
                    SurfaceElementKind::Text(t) => {
                        (SpatialItemKind::SurfaceText, None, Some(t.xywh))
                    }
                    SurfaceElementKind::Group { .. } => (SpatialItemKind::Group, None, None),
                    _ => break 'surface_search,
                };
                let rect = xywh
                    .map(|[x, y, w, h]| WorldRect::new(x as f32, y as f32, w as f32, h as f32))
                    .unwrap_or_else(|| WorldRect::new(0.0, 0.0, 120.0, 60.0));
                items.push(SpatialItemInfo {
                    id: el.id.clone(),
                    kind,
                    shape_type,
                    surface_id: Some(node.id.clone()),
                    rect,
                    rotate_deg: el.rotate as f32,
                    index: el.index.clone(),
                    scale: 1.0,
                    stroke_width: 2.0,
                    polyline: Vec::new(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: None,
                    locked: el.locked_by_self || locked_group_members.contains(el.id.as_str()),
                    in_mindmap: mindmap_members.contains(&el.id),
                    is_mindmap_container: false,
                });
                break 'surface_search;
            }
        }
    }
    authoring.painted_items = items.into();
}

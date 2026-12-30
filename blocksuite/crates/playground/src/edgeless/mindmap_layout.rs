//! Read-only Mindmap subtree and layout queries.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use blocksuite_editor::{
    default_font_fallbacks,
    surface::{WorldBounds, compute_mindmap_layout, mindmap::needs_auto_layout},
};
use blocksuite_playground_doc::{
    DocResult,
    read::{
        BlockContent, PageSnapshot, SurfaceElement, SurfaceElementKind, SurfaceMindmap,
        SurfaceShape,
    },
    schema::SurfaceElementSpec,
    session::PageDocSession,
};
use ui::{FontWeight, TextRun, WindowTextSystem, px};
use y_octo::{Any, SessionValue};

use crate::{MindmapDrag, theme::FONT_SANS};

use super::{WorldRect, find_block};

const MINDMAP_MIN_NODE_W: f64 = 120.0;
const MINDMAP_MIN_NODE_H: f64 = 48.0;
const MINDMAP_AUTO_MAX_W: f64 = 320.0;

pub(super) fn subtree_ids(
    mm: &SurfaceMindmap,
    mut nodes: BTreeSet<String>,
    can_visit: impl Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut by_parent = BTreeMap::<&str, Vec<&str>>::new();
    for (id, detail) in &mm.nodes {
        if let Some(parent) = detail.parent.as_deref().filter(|_| can_visit(id)) {
            by_parent.entry(parent).or_default().push(id);
        }
    }
    let mut pending: Vec<_> = nodes.iter().cloned().collect();
    while let Some(id) = pending.pop() {
        for &child in by_parent.get(id.as_str()).into_iter().flatten() {
            if nodes.insert(child.to_owned()) {
                pending.push(child.to_owned());
            }
        }
    }
    nodes
}

/// Collect descendant node IDs whose surface element `hidden` field must be updated when `node_id`
/// transitions to `collapsed`, matching BlockSuite `0.27.5` `MindmapElementModel.toggleCollapse`
/// (`blocksuite/affine/model/src/elements/mindmap/mindmap.ts:872-881`):
/// - Collapsing (`collapsed == true`): visits all descendants.
/// - Expanding (`collapsed == false`): visits direct children and stops recursing below any
///   descendant that is itself collapsed.
pub(super) fn mindmap_collapse_visibility_targets(
    mm: &SurfaceMindmap,
    node_id: &str,
    collapsed: bool,
) -> Vec<String> {
    let mut by_parent = BTreeMap::<&str, Vec<&str>>::new();
    for (id, detail) in &mm.nodes {
        if let Some(parent) = detail.parent.as_deref() {
            by_parent.entry(parent).or_default().push(id.as_str());
        }
    }
    let mut visited = BTreeSet::from([node_id]);
    let mut stack: Vec<&str> = by_parent
        .get(node_id)
        .into_iter()
        .flatten()
        .copied()
        .rev()
        .collect();
    let mut targets = Vec::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        targets.push(id.to_owned());
        if !collapsed && mm.nodes.get(id).is_some_and(|detail| detail.collapsed) {
            continue;
        }
        if let Some(children) = by_parent.get(id) {
            for &child in children.iter().rev() {
                stack.push(child);
            }
        }
    }
    targets
}

pub(super) fn surface_element_unlocked(
    elements: &[SurfaceElement],
    groups: &HashMap<&str, &SurfaceElement>,
    id: &str,
) -> bool {
    if !elements
        .iter()
        .any(|element| element.id == id && !element.locked_by_self)
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    let mut node = id;
    while let Some(group) = groups.get(node) {
        if group.locked_by_self || !seen.insert(group.id.as_str()) {
            return false;
        }
        node = &group.id;
    }
    true
}

pub(super) fn page_group_parents(snapshot: &PageSnapshot) -> HashMap<&str, &SurfaceElement> {
    let mut group_parents = HashMap::new();
    for node in snapshot.root.iter().flat_map(|root| &root.children) {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for group in elements {
            if let SurfaceElementKind::Group { children, .. } = &group.kind {
                group_parents.extend(children.iter().map(|id| (id.as_str(), group)));
            }
        }
    }
    group_parents
}

pub(super) fn eligible_mindmap_drag_nodes<'a>(
    snapshot: &'a PageSnapshot,
    group_parents: &HashMap<&str, &SurfaceElement>,
    drag: &MindmapDrag,
) -> Option<BTreeSet<&'a str>> {
    let surface = find_block(snapshot, &drag.surface_id)?;
    let BlockContent::Surface { elements, .. } = &surface.content else {
        return None;
    };
    let has_locked_ancestor_group = |id: &str| {
        let mut visited = BTreeSet::new();
        let mut parent = group_parents.get(id);
        while let Some(group) = parent.filter(|g| visited.insert(g.id.as_str())) {
            if group.locked_by_self {
                return true;
            }
            parent = group_parents.get(group.id.as_str());
        }
        false
    };
    let map = elements.iter().find(|el| el.id == drag.mindmap_id)?;
    if map.locked_by_self || has_locked_ancestor_group(&map.id) {
        return None;
    }
    let SurfaceElementKind::Mindmap(mindmap) = &map.kind else {
        return None;
    };
    let mut unlocked: BTreeSet<_> = elements
        .iter()
        .filter(|el| {
            matches!(el.kind, SurfaceElementKind::Shape(_))
                && mindmap.nodes.contains_key(&el.id)
                && !el.locked_by_self
                && !has_locked_ancestor_group(&el.id)
        })
        .map(|el| el.id.as_str())
        .collect();
    let roots = drag
        .roots
        .iter()
        .filter(|id| unlocked.contains(id.as_str()))
        .cloned()
        .collect();
    let moving = subtree_ids(mindmap, roots, |id| unlocked.contains(id));
    unlocked.retain(|id| {
        !moving.is_empty()
            && drag
                .members
                .get(*id)
                .is_some_and(|was_moving| !was_moving || moving.contains(*id))
    });
    Some(unlocked)
}

/// Compute minimum `(width, height)` for a MindMap node so single-line or wrapped labels
/// retain full vertical and horizontal padding without bottom clipping.
fn mindmap_node_min_size(shape: &SurfaceShape) -> (f64, f64) {
    let [py, px] = shape.padding;
    let font_size = shape.font_size.max(12.0);
    let line_h = (font_size * 1.4).ceil();
    let plain = shape.text.plain.trim();
    if plain.is_empty() {
        return (
            MINDMAP_MIN_NODE_W,
            (line_h + 2.0 * py + 4.0).max(MINDMAP_MIN_NODE_H),
        );
    }
    let measure_line = |line: &str| -> f64 {
        line.chars()
            .map(|c| {
                if c.is_ascii() {
                    font_size * 0.65
                } else {
                    font_size * 1.05
                }
            })
            .sum()
    };
    let max_line_w = plain.lines().map(measure_line).fold(0.0_f64, f64::max);
    let target_w = (max_line_w + 2.0 * px + 12.0)
        .clamp(MINDMAP_MIN_NODE_W, MINDMAP_AUTO_MAX_W)
        .max(shape.xywh[2]);
    let inner_w = (target_w - 2.0 * px).max(font_size);
    let wrapped_lines: usize = plain
        .lines()
        .map(|line| {
            let lw = measure_line(line);
            (lw / inner_w).ceil().max(1.0) as usize
        })
        .sum::<usize>()
        .max(1);
    let target_h = (wrapped_lines as f64 * line_h + 2.0 * py + 4.0).max(MINDMAP_MIN_NODE_H);
    (target_w, target_h)
}

pub(super) fn collect_mindmap_geometry(
    elements: &[SurfaceElement],
    mm: &SurfaceMindmap,
) -> (BTreeMap<String, [f64; 4]>, BTreeMap<String, (f64, f64)>) {
    let mut node_rects = BTreeMap::new();
    let mut node_min_sizes = BTreeMap::new();
    for other in elements {
        if mm.nodes.contains_key(&other.id)
            && let SurfaceElementKind::Shape(s) = &other.kind
        {
            node_rects.insert(other.id.clone(), s.xywh);
            node_min_sizes.insert(other.id.clone(), mindmap_node_min_size(s));
        }
    }
    (node_rects, node_min_sizes)
}

/// Preserve the visible layout when node origins still coincide on the wire.
pub(super) fn initial_drag_layout(
    elements: &[SurfaceElement],
    mm: &SurfaceMindmap,
    visible: &HashMap<&str, WorldRect>,
) -> BTreeMap<String, WorldRect> {
    let raw: BTreeMap<_, _> = elements
        .iter()
        .filter(|el| mm.nodes.contains_key(&el.id))
        .filter_map(|el| {
            let SurfaceElementKind::Shape(shape) = &el.kind else {
                return None;
            };
            let bounds = WorldBounds {
                xywh: shape.xywh,
                rotate: el.rotate,
            };
            Some((el.id.clone(), bounds))
        })
        .collect();
    if !needs_auto_layout(mm, &raw) {
        return BTreeMap::new();
    }
    let mut expanded = mm.clone();
    for node in expanded.nodes.values_mut() {
        node.collapsed = false;
    }
    let layout = compute_mindmap_layout(&expanded, &raw);
    let mut rects = BTreeMap::new();
    for (id, b) in &layout {
        let [mut x, mut y, w, h] = b.xywh.map(|v| v as f32);
        let mut ancestor = Some(id.as_str());
        for _ in 0..mm.nodes.len() {
            let Some(parent) = ancestor else { break };
            if let (Some(rect), Some(base)) = (visible.get(parent), layout.get(parent)) {
                x += rect.x - base.xywh[0] as f32;
                y += rect.y - base.xywh[1] as f32;
                break;
            }
            ancestor = mm.nodes.get(parent).and_then(|n| n.parent.as_deref());
        }
        rects.insert(id.clone(), WorldRect::new(x, y, w, h));
    }
    rects
}

pub(super) fn compute_relayout_xywh(
    mm: &SurfaceMindmap,
    rects: &BTreeMap<String, [f64; 4]>,
    min_sizes: &BTreeMap<String, (f64, f64)>,
) -> Vec<(String, [f64; 4])> {
    let mut live_mm = mm.clone();
    live_mm.nodes.retain(|id, _| rects.contains_key(id));
    let initial_bounds: BTreeMap<String, WorldBounds> = live_mm
        .nodes
        .keys()
        .filter_map(|id| {
            let [x, y, w, h] = rects.get(id).copied()?;
            let (min_w, min_h) = min_sizes
                .get(id)
                .copied()
                .unwrap_or((MINDMAP_MIN_NODE_W, MINDMAP_MIN_NODE_H));
            Some((
                id.clone(),
                WorldBounds {
                    xywh: [x, y, w.max(min_w), h.max(min_h)],
                    rotate: 0.0,
                },
            ))
        })
        .collect();
    compute_mindmap_layout(&live_mm, &initial_bounds)
        .into_iter()
        .filter(|(id, _)| rects.contains_key(id))
        .map(|(id, b)| (id, b.xywh))
        .collect()
}

const DEFAULT_MINDMAP_CHILD_FONT_SIZE: i32 = 16;
const DEFAULT_MINDMAP_CHILD_FONT_WEIGHT: &str = "500";
const DEFAULT_MINDMAP_CHILD_PADDING: [i32; 2] = [6, 22];

/// Compute a level-1 Mind Map child width (matching JS `0.27.5` `mindmap/style.ts` `fontSize: 16`,
/// `padding: [6, 22]`) wide enough for `label` to stay on a single unclipped line.
pub(crate) fn measure_mindmap_child_width(label: &str, ts: &WindowTextSystem) -> f64 {
    let mut font = ui::font(FONT_SANS);
    font.weight = FontWeight::MEDIUM;
    font.fallbacks = Some(default_font_fallbacks());
    let text_w = f64::from(f32::from(
        ts.layout_line(
            label,
            px(DEFAULT_MINDMAP_CHILD_FONT_SIZE as f32),
            &[TextRun {
                len: label.len(),
                font,
                color: ui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        )
        .width,
    ));
    let horizontal_pad = 2.0 * DEFAULT_MINDMAP_CHILD_PADDING[1] as f64;
    (text_w + horizontal_pad + 12.0).ceil().max(96.0)
}

/// Add the default Mind Map root (`"Mind Map"`) and three level-1 `"Text"` child shapes
/// with JS `0.27.5` `fontSize: 16`, `fontWeight: "500"`, `padding: [6, 22]` and non-truncating width,
/// laid out to the right of the root. Returns the four node frames in `node_ids` order.
pub(crate) fn add_default_mindmap_shapes(
    page: &mut PageDocSession,
    surface_id: &str,
    node_ids: [&str; 4],
    (x, center_y): (f64, f64),
    child_w: f64,
    next_index: &mut impl FnMut() -> DocResult<String>,
    now: u64,
) -> DocResult<[[f64; 4]; 4]> {
    let [root_id, c1_id, c2_id, c3_id] = node_ids;
    let child_x = x + 145.0 + 300.0;
    let child_y = |i: f64| center_y - 35.0 / 2.0 + (i - 1.0) * 50.0;
    let nodes = [
        (
            root_id,
            [x, center_y - 25.0, 145.0, 50.0],
            "Mind Map",
            11,
            false,
        ),
        (
            c1_id,
            [child_x, child_y(0.0), child_w, 35.0],
            "Text",
            13,
            true,
        ),
        (
            c2_id,
            [child_x, child_y(1.0), child_w, 35.0],
            "Text",
            17,
            true,
        ),
        (
            c3_id,
            [child_x, child_y(2.0), child_w, 35.0],
            "Text",
            19,
            true,
        ),
    ];
    for (id, xywh, label, seed, is_child) in nodes {
        let index = next_index()?;
        page.add_surface_element(
            surface_id,
            id,
            &index,
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: PageDocSession::format_xywh(xywh),
                seed,
                filled: true,
                text: Some(label.into()),
            },
            now,
        )?;
        if is_child {
            page.set_surface_element_field(
                surface_id,
                id,
                "fontSize",
                SessionValue::Any(Any::Integer(DEFAULT_MINDMAP_CHILD_FONT_SIZE)),
                now,
            )?;
            page.set_surface_element_field(
                surface_id,
                id,
                "fontWeight",
                SessionValue::Any(Any::String(DEFAULT_MINDMAP_CHILD_FONT_WEIGHT.into())),
                now,
            )?;
            page.set_surface_element_field(
                surface_id,
                id,
                "padding",
                SessionValue::Any(Any::Array(vec![
                    Any::Integer(DEFAULT_MINDMAP_CHILD_PADDING[0]),
                    Any::Integer(DEFAULT_MINDMAP_CHILD_PADDING[1]),
                ])),
                now,
            )?;
        }
    }
    Ok(nodes.map(|(_, xywh, ..)| xywh))
}

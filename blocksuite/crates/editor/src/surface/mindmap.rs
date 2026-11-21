//! BlockSuite `0.27.5` `mindmap` surface element tree builder, deterministic auto-layout
//! (`gfx/mindmap/src/view/layout.ts`), and style-resolved connector synthesis
//! (`model/src/elements/mindmap/{mindmap,style}.ts`).
//!
//! Strictly zero CRDT writeback on read: existing node `xywh` coordinates authored by JS or peers
//! are honored verbatim; unpositioned trees (`[0, 0, w, h]` across multiple nodes) fall back to
//! `compute_mindmap_layout` in memory.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{
    ColorValue, ConnectorEndpoint, ConnectorLabelConstraints, ConnectorLabelOffset,
    ConnectorLabelStyle, ConnectorMode, EndpointStyle, MindmapLayoutType, MindmapStyle, RichText,
    StrokeStyle, SurfaceConnector, SurfaceElement, SurfaceElementKind, SurfaceMindmap, TextAlign,
};

use crate::edgeless::LiveGeomOverride;

use super::{P, WorldBounds, incremental::world_override};

pub const NODE_VERTICAL_SPACING: f64 = 45.0;
pub const NODE_HORIZONTAL_SPACING: f64 = 110.0;
pub const NODE_FIRST_LEVEL_HORIZONTAL_SPACING: f64 = 200.0;

#[derive(Debug, Clone)]
pub struct MindmapTreeNode {
    pub id: String,
    pub index: String,
    pub collapsed: bool,
    pub children: Vec<MindmapTreeNode>,
}

#[derive(Debug, Clone)]
pub struct MindmapTree {
    pub root: MindmapTreeNode,
    /// Child IDs assigned to the left subtree at level 1 (`Balance` or `Left` mode).
    pub left_ids: BTreeSet<String>,
    /// Child IDs assigned to the right subtree at level 1 (`Balance` or `Right` mode).
    pub right_ids: BTreeSet<String>,
}

/// Builds a cycle-free `MindmapTree` from `mindmap.nodes`, sorting siblings by fractional `index`
/// and splitting root children for `MindmapLayoutType::Balance` (`ceil(n / 2)` right, remainder
/// reversed on left, matching `MindmapElementModel._cfgBalanceLayoutDir`).
pub fn build_mindmap_tree(mindmap: &SurfaceMindmap) -> Option<MindmapTree> {
    if mindmap.nodes.is_empty() {
        return None;
    }
    // Pick root: first node with `parent: None` (or whose parent is absent from `nodes`), ordered by `(index, id)`.
    let root_id = mindmap
        .nodes
        .iter()
        .filter(|(_, d)| {
            d.parent
                .as_deref()
                .is_none_or(|p| !mindmap.nodes.contains_key(p))
        })
        .min_by(|(id_a, d_a), (id_b, d_b)| d_a.index.cmp(&d_b.index).then_with(|| id_a.cmp(id_b)))
        .map(|(id, _)| id.clone())?;

    let mut children_by_parent: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, detail) in &mindmap.nodes {
        if id == &root_id {
            continue;
        }
        if let Some(parent) = detail.parent.as_deref()
            && mindmap.nodes.contains_key(parent)
        {
            children_by_parent
                .entry(parent)
                .or_default()
                .push(id.as_str());
        }
    }
    for list in children_by_parent.values_mut() {
        list.sort_by(|a, b| {
            let ia = &mindmap.nodes[*a].index;
            let ib = &mindmap.nodes[*b].index;
            ia.cmp(ib).then_with(|| a.cmp(b))
        });
    }

    let mut visited = BTreeSet::new();
    fn build_rec(
        id: &str,
        mindmap: &SurfaceMindmap,
        children_by_parent: &BTreeMap<&str, Vec<&str>>,
        visited: &mut BTreeSet<String>,
    ) -> Option<MindmapTreeNode> {
        if !visited.insert(id.to_string()) {
            return None;
        }
        let detail = mindmap.nodes.get(id)?;
        let children = children_by_parent
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|cid| build_rec(cid, mindmap, children_by_parent, visited))
            .collect();
        Some(MindmapTreeNode {
            id: id.to_string(),
            index: detail.index.clone(),
            collapsed: detail.collapsed,
            children,
        })
    }

    let root = build_rec(&root_id, mindmap, &children_by_parent, &mut visited)?;
    let mut left_ids = BTreeSet::new();
    let mut right_ids = BTreeSet::new();
    match mindmap.layout_type {
        MindmapLayoutType::Right => {
            for c in &root.children {
                right_ids.insert(c.id.clone());
            }
        }
        MindmapLayoutType::Left => {
            for c in &root.children {
                left_ids.insert(c.id.clone());
            }
        }
        MindmapLayoutType::Balance => {
            let split = root.children.len().div_ceil(2);
            for c in &root.children[..split] {
                right_ids.insert(c.id.clone());
            }
            for c in &root.children[split..] {
                left_ids.insert(c.id.clone());
            }
        }
    }
    Some(MindmapTree {
        root,
        left_ids,
        right_ids,
    })
}

/// Collects all descendant node IDs hidden underneath a `collapsed: true` ancestor.
pub fn collapsed_descendant_ids(mindmap: &SurfaceMindmap) -> BTreeSet<String> {
    build_mindmap_tree(mindmap).map_or_else(BTreeSet::new, |tree| hidden_nodes(&tree))
}

fn hidden_nodes(tree: &MindmapTree) -> BTreeSet<String> {
    let mut hidden = BTreeSet::new();
    fn walk(node: &MindmapTreeNode, ancestor_collapsed: bool, out: &mut BTreeSet<String>) {
        if ancestor_collapsed {
            out.insert(node.id.clone());
        }
        let next_collapsed = ancestor_collapsed || node.collapsed;
        for child in &node.children {
            walk(child, next_collapsed, out);
        }
    }
    walk(&tree.root, false, &mut hidden);
    hidden
}

struct SubtreeSize<'a> {
    node: &'a MindmapTreeNode,
    rect: [f64; 4],
    subtree_w: f64,
    subtree_h: f64,
    children: Vec<SubtreeSize<'a>>,
}

fn calc_subtree_size<'a>(
    node: &'a MindmapTreeNode,
    bounds: &BTreeMap<String, WorldBounds>,
    first_level: bool,
    children: impl Iterator<Item = &'a MindmapTreeNode>,
) -> SubtreeSize<'a> {
    let rect = bounds
        .get(&node.id)
        .map(|b| b.xywh)
        .unwrap_or([0.0, 0.0, 100.0, 40.0]);
    let mut subtree_w = rect[2];
    let mut subtree_h = rect[3];
    let mut children_out = Vec::new();
    if !node.collapsed {
        let mut cw = 0.0_f64;
        let mut ch = 0.0_f64;
        for child in children {
            let cs = calc_subtree_size(child, bounds, false, child.children.iter());
            cw = cw.max(cs.subtree_w);
            ch += if ch > 0.0 {
                NODE_VERTICAL_SPACING + cs.subtree_h
            } else {
                cs.subtree_h
            };
            children_out.push(cs);
        }
        if !children_out.is_empty() {
            subtree_w += cw
                + if first_level {
                    NODE_FIRST_LEVEL_HORIZONTAL_SPACING
                } else {
                    NODE_HORIZONTAL_SPACING
                };
            subtree_h = subtree_h.max(ch);
        }
    }
    SubtreeSize {
        node,
        rect,
        subtree_w,
        subtree_h,
        children: children_out,
    }
}

fn place_subtree(
    tree: &SubtreeSize<'_>,
    dir: MindmapLayoutType,
    first_level: bool,
    out: &mut BTreeMap<String, WorldBounds>,
) {
    if tree.node.collapsed || tree.children.is_empty() {
        return;
    }
    let root_xywh = out.get(&tree.node.id).map(|b| b.xywh).unwrap_or(tree.rect);
    let [rx, ry, rw, rh] = root_xywh;
    let spacing = if first_level {
        NODE_FIRST_LEVEL_HORIZONTAL_SPACING
    } else {
        NODE_HORIZONTAL_SPACING
    };
    let current_x = match dir {
        MindmapLayoutType::Left => rx - spacing,
        _ => rx + rw + spacing,
    };
    let mut current_y = ry + (rh - tree.subtree_h) * 0.5;
    if rh >= tree.subtree_h && !tree.children.is_empty() {
        current_y += (rh - tree.children[0].rect[3]) * 0.5;
    }
    for sub in &tree.children {
        let [_, _, sw, sh] = sub.rect;
        let cx = match dir {
            MindmapLayoutType::Left => current_x - sw,
            _ => current_x,
        };
        let cy = current_y + (sub.subtree_h - sh) * 0.5;
        out.insert(
            sub.node.id.clone(),
            WorldBounds {
                xywh: [cx, cy, sw, sh],
                rotate: 0.0,
            },
        );
        place_subtree(sub, dir, false, out);
        current_y += sub.subtree_h + NODE_VERTICAL_SPACING;
    }
}

/// Computes deterministic mindmap node world bounds matching BlockSuite `0.27.5`
/// `gfx/mindmap/src/view/layout.ts` (`Right`, `Left`, and `Balance`).
pub fn compute_mindmap_layout(
    mindmap: &SurfaceMindmap,
    initial_bounds: &BTreeMap<String, WorldBounds>,
) -> BTreeMap<String, WorldBounds> {
    let mut out = initial_bounds.clone();
    if let Some(tree) = build_mindmap_tree(mindmap) {
        place_nodes(&tree, mindmap.layout_type, &mut out);
    }
    out
}

fn place_nodes(
    tree: &MindmapTree,
    layout_type: MindmapLayoutType,
    out: &mut BTreeMap<String, WorldBounds>,
) {
    let root_rect = out.get(&tree.root.id).copied().unwrap_or(WorldBounds {
        xywh: [0.0, 0.0, 113.0, 41.0],
        rotate: 0.0,
    });
    out.insert(tree.root.id.clone(), root_rect);

    let children = &tree.root.children;
    match layout_type {
        MindmapLayoutType::Right | MindmapLayoutType::Left => {
            let sized = calc_subtree_size(&tree.root, out, true, children.iter());
            place_subtree(&sized, layout_type, true, out);
        }
        MindmapLayoutType::Balance => {
            let (right, left) = children.split_at(children.len().div_ceil(2));
            let left = calc_subtree_size(&tree.root, out, true, left.iter().rev());
            place_subtree(&left, MindmapLayoutType::Left, true, out);
            let right = calc_subtree_size(&tree.root, out, true, right.iter());
            place_subtree(&right, MindmapLayoutType::Right, true, out);
        }
    }
}

pub(super) trait WorldBoundsLookup {
    fn get_bounds(&self, id: &str) -> Option<WorldBounds>;

    fn contains_bounds(&self, id: &str) -> bool {
        self.get_bounds(id).is_some()
    }
}

impl WorldBoundsLookup for BTreeMap<String, WorldBounds> {
    #[inline]
    fn get_bounds(&self, id: &str) -> Option<WorldBounds> {
        self.get(id).copied()
    }

    #[inline]
    fn contains_bounds(&self, id: &str) -> bool {
        self.contains_key(id)
    }
}

/// Layered read-only view over routed connectors, live overrides, base surface bounds, and external bounds.
pub(super) struct LayeredBounds<'a> {
    delta_routed: Option<&'a HashMap<&'a str, Option<WorldBounds>>>,
    base_routed: Option<&'a HashMap<Rc<str>, WorldBounds>>,
    overrides: &'a BTreeMap<String, LiveGeomOverride>,
    base: &'a HashMap<Rc<str>, WorldBounds>,
    external: &'a BTreeMap<String, WorldBounds>,
}

impl<'a> LayeredBounds<'a> {
    pub(super) fn new(
        base: &'a HashMap<Rc<str>, WorldBounds>,
        external: &'a BTreeMap<String, WorldBounds>,
        overrides: &'a BTreeMap<String, LiveGeomOverride>,
    ) -> Self {
        Self {
            delta_routed: None,
            base_routed: None,
            overrides,
            base,
            external,
        }
    }

    pub(super) fn with_routed(
        self,
        base_routed: &'a HashMap<Rc<str>, WorldBounds>,
        delta_routed: &'a HashMap<&'a str, Option<WorldBounds>>,
    ) -> Self {
        Self {
            delta_routed: Some(delta_routed),
            base_routed: Some(base_routed),
            ..self
        }
    }
}

impl WorldBoundsLookup for LayeredBounds<'_> {
    #[inline]
    fn get_bounds(&self, id: &str) -> Option<WorldBounds> {
        if let Some(delta_routed) = self.delta_routed
            && let Some(&entry) = delta_routed.get(id)
        {
            return entry;
        }
        if let Some(base_routed) = self.base_routed
            && let Some(&b) = base_routed.get(id)
        {
            return Some(b);
        }
        if let Some(&b) = self.base.get(id) {
            return Some(
                self.overrides
                    .get(id)
                    .map_or(b, |geom| world_override(b, geom)),
            );
        }
        self.external.get(id).copied()
    }
}

pub(super) fn external_bounds_fingerprint(external: &BTreeMap<String, WorldBounds>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ (external.len() as u64);
    for (id, b) in external {
        hash = (hash ^ (id.len() as u64)).wrapping_mul(0x0100_0000_01b3);
        for &byte in id.as_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        for v in b.xywh {
            hash = (hash ^ v.to_bits()).wrapping_mul(0x0100_0000_01b3);
        }
        hash = (hash ^ b.rotate.to_bits()).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Returns `true` when 2 or more mindmap nodes sit at the exact same `(x, y)` origin,
/// indicating an unlaid-out tree whose node positions should be resolved via `compute_mindmap_layout`.
pub fn needs_auto_layout(mindmap: &SurfaceMindmap, bounds: &BTreeMap<String, WorldBounds>) -> bool {
    needs_auto_layout_in(mindmap, bounds)
}

pub(super) fn needs_auto_layout_in(
    mindmap: &SurfaceMindmap,
    bounds: &impl WorldBoundsLookup,
) -> bool {
    let mut iter = mindmap
        .nodes
        .keys()
        .filter_map(|id| bounds.get_bounds(id).map(|b| (b.xywh[0], b.xywh[1])));
    let Some(first) = iter.next() else {
        return false;
    };
    let mut count = 1usize;
    let mut all_same = true;
    for pos in iter {
        count += 1;
        if (pos.0 - first.0).abs() > 1e-3 || (pos.1 - first.1).abs() > 1e-3 {
            all_same = false;
            break;
        }
    }
    count >= 2 && all_same
}

/// Resolves world-space bounds for all visible surface elements, excluding hidden descendants of
/// collapsed mindmap branches and applying deterministic `compute_mindmap_layout` overrides for
/// unpositioned mindmaps. Shared by `layout_surface`, `SurfaceRef`, and Edgeless camera fitting.
pub fn resolve_surface_element_bounds(
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
) -> (BTreeMap<String, WorldBounds>, BTreeSet<String>) {
    let maps = mindmap_topologies(elements, None);
    let (bounds, collapsed_hidden, _) =
        resolve_bounds_with_flag(elements, external_bounds, &maps, &BTreeMap::new());
    (bounds, collapsed_hidden)
}

pub(super) fn resolve_bounds_with_flag(
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    maps: &HashMap<String, Rc<MindmapTopology>>,
    overrides: &BTreeMap<String, LiveGeomOverride>,
) -> (BTreeMap<String, WorldBounds>, BTreeSet<String>, bool) {
    let collapsed_hidden = maps
        .values()
        .flat_map(|map| map.hidden.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut ordered: Vec<&SurfaceElement> = elements
        .iter()
        .filter(|e| !e.hidden && !collapsed_hidden.contains(&e.id))
        .collect();
    ordered.sort_by(|a, b| a.index.cmp(&b.index));

    let mut bounds = external_bounds.clone();
    for e in &ordered {
        let xywh = match &e.kind {
            SurfaceElementKind::Shape(s) => Some(s.xywh),
            SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => Some(s.xywh),
            SurfaceElementKind::Text(s) => Some(s.xywh),
            _ => None,
        };
        if let Some(xywh) = xywh {
            let region = WorldBounds {
                xywh,
                rotate: e.rotate,
            };
            let region = overrides
                .get(&e.id)
                .map_or(region, |geom| world_override(region, geom));
            bounds.insert(e.id.clone(), region);
        }
    }
    let mut has_auto_layout = false;
    for e in &ordered {
        if let Some(map) = maps.get(&e.id)
            && let Some(tree) = &map.tree
            && needs_auto_layout(&map.map, &bounds)
        {
            has_auto_layout = true;
            place_nodes(tree, map.map.layout_type, &mut bounds);
        }
    }
    (bounds, collapsed_hidden, has_auto_layout)
}

fn connector_style_for_path(
    style: MindmapStyle,
    path: &[usize],
) -> (ColorValue, f64, ConnectorMode) {
    mindmap_branch_style(
        style,
        path.get(1).copied().unwrap_or(0),
        path.len().saturating_sub(2),
    )
}

pub fn mindmap_branch_style(
    style: MindmapStyle,
    branch: usize,
    depth: usize,
) -> (ColorValue, f64, ConnectorMode) {
    // `DefaultTheme.StrokeColorShortMap` v2 medium palette tokens from `@blocksuite/affine-model` (`0.27.5`)
    const PURPLE: &str = "--affine-v2-edgeless-palette-medium-purpleMedium";
    const MAGENTA: &str = "--affine-v2-edgeless-palette-medium-magentaMedium";
    const ORANGE: &str = "--affine-v2-edgeless-palette-medium-orangeMedium";
    const YELLOW: &str = "--affine-v2-edgeless-palette-medium-yellowMedium";
    const GREEN: &str = "--affine-v2-edgeless-palette-medium-greenMedium";
    const BLUE: &str = "--affine-v2-edgeless-palette-medium-blueMedium";

    match style {
        MindmapStyle::One => {
            let palette = [PURPLE, MAGENTA, ORANGE, YELLOW, GREEN, "#7ae2d5"];
            let c = palette[branch % palette.len()];
            (ColorValue::Single(c.into()), 3.0, ConnectorMode::Curve)
        }
        MindmapStyle::Two => (
            ColorValue::Themed {
                light: "#000000".into(),
                dark: "#ffffff".into(),
            },
            3.0,
            ConnectorMode::Orthogonal,
        ),
        MindmapStyle::Three => {
            let palette = [YELLOW, GREEN, "#5cc7ba"];
            let c = palette[depth % palette.len()];
            (ColorValue::Single(c.into()), 2.0, ConnectorMode::Curve)
        }
        MindmapStyle::Four => {
            let palette = [PURPLE, MAGENTA, ORANGE, YELLOW, GREEN, BLUE];
            let c = palette[branch % palette.len()];
            (ColorValue::Single(c.into()), 3.0, ConnectorMode::Curve)
        }
    }
}

fn make_connector(
    source: ConnectorEndpoint,
    target: ConnectorEndpoint,
    stroke: ColorValue,
    stroke_width: f64,
    mode: ConnectorMode,
) -> SurfaceConnector {
    SurfaceConnector {
        rough: false,
        mode,
        source,
        target,
        stroke,
        stroke_width,
        stroke_style: StrokeStyle::Solid,
        roughness: 1.4,
        front_endpoint_style: EndpointStyle::None,
        rear_endpoint_style: EndpointStyle::None,
        text: RichText::default(),
        label_display: false,
        label_xywh: None,
        label_offset: ConnectorLabelOffset {
            distance: 0.5,
            anchor: "center".into(),
        },
        label_constraints: ConnectorLabelConstraints {
            has_max_width: true,
            max_width: 280.0,
        },
        label_style: ConnectorLabelStyle {
            color: ColorValue::Single("--affine-text-primary-color".into()),
            font_family: "blocksuite:surface:Inter".into(),
            font_size: 16.0,
            font_weight: "400".into(),
            font_style: "normal".into(),
            text_align: TextAlign::Center,
        },
    }
}

pub(super) struct MindmapTopology {
    map: SurfaceMindmap,
    tree: Option<MindmapTree>,
    hidden: BTreeSet<String>,
    order: OnceCell<BranchOrder>,
}

struct BranchNode {
    id: String,
    parent: Option<usize>,
}

pub(super) struct Branch {
    source: usize,
    target: Option<usize>,
    left: bool,
    pub stroke: ColorValue,
    pub width: f64,
    pub mode: ConnectorMode,
}

impl Branch {
    pub fn source_position(&self) -> P {
        P(if self.left { 0. } else { 1. }, 0.5)
    }

    pub fn target_position(&self, source: WorldBounds) -> P {
        if self.target.is_some() {
            P(if self.left { 1. } else { 0. }, 0.5)
        } else {
            let [x, y, w, h] = source.xywh;
            P(if self.left { x - 6. } else { x + w + 6. }, y + h * 0.5)
        }
    }
}

impl MindmapTopology {
    fn new(map: &SurfaceMindmap) -> Self {
        let tree = build_mindmap_tree(map);
        let hidden = tree.as_ref().map_or_else(BTreeSet::new, hidden_nodes);
        Self {
            map: map.clone(),
            tree,
            hidden,
            order: OnceCell::new(),
        }
    }

    fn order(&self) -> &BranchOrder {
        self.order.get_or_init(|| {
            let mut order = BranchOrder::default();
            if let Some(tree) = &self.tree {
                order.nodes.push(BranchNode {
                    id: tree.root.id.clone(),
                    parent: None,
                });
                order.visit(&tree.root, 0, &mut vec![0], None, tree, &self.map);
            }
            order
        })
    }

    pub fn needs_auto_layout(&self, bounds: &impl WorldBoundsLookup) -> bool {
        self.tree.is_some() && needs_auto_layout_in(&self.map, bounds)
    }

    pub fn branches<'a>(
        &'a self,
        bounds: &'a impl WorldBoundsLookup,
    ) -> impl Iterator<Item = (usize, &'a Branch, &'a str, Option<&'a str>)> + 'a {
        let order = self.order();
        let mut reachable = Vec::with_capacity(order.nodes.len());
        for node in &order.nodes {
            reachable.push(
                node.parent.is_none_or(|parent| reachable[parent])
                    && bounds.contains_bounds(&node.id),
            );
        }
        order
            .edges
            .iter()
            .enumerate()
            .filter_map(move |(index, edge)| {
                if !reachable[edge.source] || edge.target.is_some_and(|target| !reachable[target]) {
                    return None;
                }
                Some((
                    index,
                    edge,
                    order.nodes[edge.source].id.as_str(),
                    edge.target.map(|target| order.nodes[target].id.as_str()),
                ))
            })
    }

    pub fn edge_node_id(&self, index: usize) -> &str {
        let order = self.order();
        let edge = &order.edges[index];
        &order.nodes[edge.target.unwrap_or(edge.source)].id
    }

    pub fn edge_count(&self) -> usize {
        self.order().edges.len()
    }
}

#[derive(Default)]
struct BranchOrder {
    nodes: Vec<BranchNode>,
    edges: Vec<Branch>,
}

impl BranchOrder {
    fn visit(
        &mut self,
        node: &MindmapTreeNode,
        source: usize,
        path: &mut Vec<usize>,
        left: Option<bool>,
        tree: &MindmapTree,
        map: &SurfaceMindmap,
    ) {
        if node.collapsed && !node.children.is_empty() {
            path.push(0);
            let (stroke, width, _) = connector_style_for_path(map.style, path);
            path.pop();
            self.edges.push(Branch {
                source,
                target: None,
                left: left.unwrap_or(map.layout_type == MindmapLayoutType::Left),
                stroke,
                width,
                mode: ConnectorMode::Straight,
            });
            return;
        }
        let first_child = self.nodes.len();
        for child in &node.children {
            self.nodes.push(BranchNode {
                id: child.id.clone(),
                parent: Some(source),
            });
        }
        for (index, child) in node.children.iter().enumerate().rev() {
            let left = left.unwrap_or_else(|| tree.left_ids.contains(&child.id));
            path.push(index);
            let (stroke, width, mode) = connector_style_for_path(map.style, path);
            path.pop();
            self.edges.push(Branch {
                source,
                target: Some(first_child + index),
                left,
                stroke,
                width,
                mode,
            });
        }
        for (index, child) in node.children.iter().enumerate() {
            let left = left.unwrap_or_else(|| tree.left_ids.contains(&child.id));
            path.push(index);
            self.visit(child, first_child + index, path, Some(left), tree, map);
            path.pop();
        }
    }
}

pub(super) fn mindmap_topologies(
    elements: &[SurfaceElement],
    previous: Option<&HashMap<String, Rc<MindmapTopology>>>,
) -> HashMap<String, Rc<MindmapTopology>> {
    elements
        .iter()
        .filter_map(|element| {
            let SurfaceElementKind::Mindmap(map) = &element.kind else {
                return None;
            };
            if element.hidden {
                return None;
            }
            let topology = previous
                .and_then(|maps| maps.get(&element.id))
                .filter(|old| old.map == *map)
                .cloned()
                .unwrap_or_else(|| Rc::new(MindmapTopology::new(map)));
            Some((element.id.clone(), topology))
        })
        .collect()
}

/// Synthesizes visible branches in the order used by the BlockSuite mindmap renderer.
pub fn mindmap_connectors(
    mindmap: &SurfaceMindmap,
    bounds: &BTreeMap<String, WorldBounds>,
) -> Vec<SurfaceConnector> {
    MindmapTopology::new(mindmap)
        .branches(bounds)
        .filter_map(|(_, edge, source, target)| {
            let a = edge.source_position();
            let b = edge.target_position(*bounds.get(source)?);
            Some(make_connector(
                ConnectorEndpoint {
                    id: Some(source.into()),
                    position: Some([a.0, a.1]),
                },
                ConnectorEndpoint {
                    id: target.map(str::to_owned),
                    position: Some([b.0, b.1]),
                },
                edge.stroke.clone(),
                edge.width,
                edge.mode,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::MindmapNodeDetail;

    #[test]
    fn balance_layout_and_collapsed_branches_match_0275_rules() {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "root".into(),
            MindmapNodeDetail {
                index: "a0".into(),
                parent: None,
                collapsed: false,
            },
        );
        for (id, idx, collapsed) in [("c0", "a0", false), ("c1", "a1", true), ("c2", "a2", false)] {
            nodes.insert(
                id.into(),
                MindmapNodeDetail {
                    index: idx.into(),
                    parent: Some("root".into()),
                    collapsed,
                },
            );
        }
        nodes.insert(
            "c1-sub".into(),
            MindmapNodeDetail {
                index: "a0".into(),
                parent: Some("c1".into()),
                collapsed: false,
            },
        );
        let mm = SurfaceMindmap {
            layout_type: MindmapLayoutType::Balance,
            style: MindmapStyle::One,
            nodes,
        };
        let mut initial = BTreeMap::new();
        for id in ["root", "c0", "c1", "c2", "c1-sub"] {
            initial.insert(
                id.into(),
                WorldBounds {
                    xywh: [0.0, 0.0, 100.0, 40.0],
                    rotate: 0.0,
                },
            );
        }
        assert!(needs_auto_layout(&mm, &initial));
        let laid = compute_mindmap_layout(&mm, &initial);
        // ceil(3/2) == 2 -> c0, c1 on right (x = 0 + 100 + 200 = 300), c2 on left (x = 0 - 200 - 100 = -300).
        assert_eq!(laid["c0"].xywh[0], 300.0);
        assert_eq!(laid["c1"].xywh[0], 300.0);
        assert_eq!(laid["c2"].xywh[0], -300.0);

        let hidden = collapsed_descendant_ids(&mm);
        assert!(hidden.contains("c1-sub"));
        assert!(!hidden.contains("c1"));

        let conns = mindmap_connectors(&mm, &laid);
        // 3 root->child branches + 1 collapsed 6px stub on c1 (c1->c1-sub suppressed).
        assert_eq!(conns.len(), 4);
        assert!(conns.iter().any(|c| c.mode == ConnectorMode::Straight
            && c.source.id.as_deref() == Some("c1")
            && c.target.id.is_none()));
    }
}

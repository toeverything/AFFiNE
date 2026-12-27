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

use super::{
    MindmapTree, MindmapTreeNode, P, WorldBounds, WorldBoundsLookup, build_mindmap_tree,
    hidden_nodes, needs_auto_layout_in,
};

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

pub struct MindmapTopology {
    pub(super) map: SurfaceMindmap,
    pub(super) tree: Option<MindmapTree>,
    pub(super) hidden: BTreeSet<String>,
    order: OnceCell<BranchOrder>,
}

struct BranchNode {
    id: String,
    parent: Option<usize>,
}

pub struct Branch {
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

pub fn mindmap_topologies(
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

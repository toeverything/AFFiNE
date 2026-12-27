//! Drop targets and indicator geometry for a dragged mindmap branch.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{
    BlockContent, ConnectorMode, MindmapLayoutType, MindmapStyle, PageSnapshot, SurfaceElementKind,
};
use ui::{AnyElement, canvas, div, point, prelude::*, px};

use crate::surface::{
    MindmapTree, MindmapTreeNode, WorldBounds, build_mindmap_tree, drag_indicator_path,
    mindmap::{NODE_HORIZONTAL_SPACING, NODE_VERTICAL_SPACING},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessCamera, SpatialItemInfo, WorldRect, point_in_rotated_rect,
};

const HORIZONTAL: f32 = NODE_HORIZONTAL_SPACING as f32;
const VERTICAL: f32 = NODE_VERTICAL_SPACING as f32;
const INDICATOR_W: f32 = 48.0;
const INDICATOR_H: f32 = 22.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MindmapBranchDrop {
    Stay,
    Detach,
    Attach {
        map_id: String,
        parent_id: String,
        sibling: Option<(String, bool)>,
    },
}

#[derive(Clone, Debug)]
struct DropNode {
    id: String,
    parent: Option<usize>,
    children: Vec<usize>,
    rect: WorldRect,
    area: WorldRect,
    direction: MindmapLayoutType,
    collapsed: bool,
    locked: bool,
}

#[derive(Clone, Debug)]
struct DropMap {
    id: String,
    surface_id: String,
    style: MindmapStyle,
    layout: MindmapLayoutType,
    bounds: WorldRect,
    locked: bool,
    nodes: Vec<DropNode>,
}

fn contains(rect: WorldRect, point: (f32, f32)) -> bool {
    point_in_rotated_rect(point.0, point.1, rect, 0.0)
}

impl DropMap {
    fn fill_response_areas(
        &mut self,
        tree: &MindmapTree,
        items: &HashMap<&str, &SpatialItemInfo>,
    ) -> Option<()> {
        self.fill_node(&tree.root, tree, items, None, self.layout, (true, true))?;
        if self.layout != MindmapLayoutType::Balance {
            return Some(());
        }
        let nodes = &self.nodes;
        let children = &nodes[0].children;
        let side = |dir| {
            children
                .iter()
                .copied()
                .filter(move |&i| nodes[i].direction == dir)
        };
        let left = side(MindmapLayoutType::Left).rev().collect::<Vec<_>>();
        let right = side(MindmapLayoutType::Right).collect::<Vec<_>>();
        let span = |nodes: &[usize]| {
            nodes
                .iter()
                .map(|&i| self.nodes[i].area)
                .reduce(WorldRect::union)
        };
        if let (Some(l), Some(r)) = (span(&left), span(&right)) {
            let (short, tall) = if l.h < r.h { (&left, r) } else { (&right, l) };
            if let (Some(&top), Some(&bottom)) = (short.first(), short.last()) {
                let first = &mut self.nodes[top].area;
                let above = (first.y - tall.y).max(0.0);
                first.y -= above;
                first.h += above;
                let last = &mut self.nodes[bottom].area;
                last.h += (tall.bottom() - last.bottom()).max(0.0);
            }
        }
        Some(())
    }

    fn fill_node(
        &mut self,
        node: &MindmapTreeNode,
        tree: &MindmapTree,
        items: &HashMap<&str, &SpatialItemInfo>,
        parent: Option<usize>,
        direction: MindmapLayoutType,
        edges: (bool, bool),
    ) -> Option<usize> {
        use MindmapLayoutType::*;
        let item = *items.get(node.id.as_str())?;
        let rect = item.rect;
        let (head, tail) = edges;
        let area = if let Some(parent) = parent {
            let p = self.nodes[parent].rect;
            let upper = if head { VERTICAL * 2.0 } else { VERTICAL / 2.0 };
            let lower = if tail { VERTICAL * 2.0 } else { VERTICAL / 2.0 };
            let (x, w) = if direction == Left {
                (rect.x - HORIZONTAL, p.x - rect.x + HORIZONTAL)
            } else {
                (p.right(), rect.right() - p.right() + HORIZONTAL)
            };
            WorldRect::new(x, rect.y - upper, w, rect.h + upper + lower)
        } else {
            let l = if direction == Right { 0.0 } else { HORIZONTAL };
            let r = if direction == Left { 0.0 } else { HORIZONTAL };
            WorldRect::new(rect.x - l, rect.y, rect.w + l + r, rect.h)
        };
        let slot = self.nodes.len();
        self.nodes.push(DropNode {
            id: node.id.clone(),
            parent,
            children: Vec::new(),
            rect,
            area,
            direction,
            collapsed: node.collapsed,
            locked: item.locked,
        });
        self.bounds = self.bounds.union(rect);
        if !node.collapsed {
            let child_count = node.children.len();
            for (index, child) in node.children.iter().enumerate() {
                let side = if parent.is_none() {
                    if tree.left_ids.contains(&child.id) {
                        Left
                    } else {
                        Right
                    }
                } else {
                    direction
                };
                if let Some(child) = self.fill_node(
                    child,
                    tree,
                    items,
                    Some(slot),
                    side,
                    (head && index == 0, tail && index + 1 == child_count),
                ) {
                    self.nodes[slot].children.push(child);
                }
            }
            if parent.is_some() {
                let child_area = self.nodes[slot]
                    .children
                    .iter()
                    .map(|&index| self.nodes[index].area)
                    .reduce(WorldRect::union);
                if let Some(child_area) = child_area {
                    self.nodes[slot].area.y = child_area.y;
                    self.nodes[slot].area.h = child_area.h;
                }
            }
        }
        Some(slot)
    }

    fn target(&self, index: usize, point: (f32, f32)) -> Option<usize> {
        let node = &self.nodes[index];
        let recurse = match node.direction {
            MindmapLayoutType::Right => point.0 > node.rect.right(),
            MindmapLayoutType::Left => point.0 < node.rect.x,
            MindmapLayoutType::Balance => true,
        };
        if recurse
            && let Some(child) = node
                .children
                .iter()
                .find_map(|&child| self.target(child, point))
        {
            return Some(child);
        }
        contains(node.area, point).then_some(index)
    }
}

#[derive(Clone, Copy, Debug)]
struct Indicator {
    parent: WorldRect,
    target: WorldRect,
    left: bool,
    mode: ConnectorMode,
}

impl Indicator {
    fn next_to(rect: WorldRect, below: bool, left: bool) -> WorldRect {
        let x = if left {
            rect.right() - INDICATOR_W
        } else {
            rect.x
        };
        let y = if below {
            rect.bottom() + VERTICAL / 2.0
        } else {
            rect.y - VERTICAL / 2.0
        };
        WorldRect::new(x, y - INDICATOR_H / 2.0, INDICATOR_W, INDICATOR_H)
    }
}

#[derive(Clone, Debug)]
pub struct MindmapBranchDrag {
    pub source_id: String,
    pub surface_id: String,
    pub source_map_id: String,
    pub source_group: Option<String>,
    pub moving: Rc<BTreeSet<String>>,
    pub start: (f32, f32),
    pub position: (f32, f32),
    pub target: MindmapBranchDrop,
    pub active: bool,
    maps: Vec<DropMap>,
    indicator: Option<Indicator>,
    original_rects: HashMap<String, [f64; 4]>,
}

impl MindmapBranchDrag {
    pub fn begin(
        snapshot: &PageSnapshot,
        items: &[SpatialItemInfo],
        id: &str,
        start: (f32, f32),
    ) -> Option<Self> {
        let items: HashMap<_, _> = items.iter().map(|item| (item.id.as_str(), item)).collect();
        let mut maps = Vec::new();
        let mut source = None;
        for surface in snapshot.root.iter().flat_map(|root| root.walk()) {
            let BlockContent::Surface { elements, .. } = &surface.content else {
                continue;
            };
            for item in elements {
                let SurfaceElementKind::Mindmap(map) = &item.kind else {
                    continue;
                };
                let Some(tree) = build_mindmap_tree(map) else {
                    continue;
                };
                if map.nodes.contains_key(id) && tree.root.id == id {
                    return None;
                }
                let Some(root) = items.get(tree.root.id.as_str()) else {
                    continue;
                };
                let mut drop = DropMap {
                    id: item.id.clone(),
                    surface_id: surface.id.clone(),
                    style: map.style,
                    layout: map.layout_type,
                    bounds: root.rect,
                    locked: root.locked || item.locked_by_self,
                    nodes: Vec::new(),
                };
                drop.fill_response_areas(&tree, &items)?;
                if source.is_none() && !drop.locked && map.nodes.contains_key(id) {
                    let mut by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
                    for (child, detail) in &map.nodes {
                        if let Some(parent) = &detail.parent {
                            by_parent.entry(parent).or_default().push(child);
                        }
                    }
                    let mut moving = BTreeSet::from([id.to_owned()]);
                    let mut pending = vec![id];
                    while let Some(parent) = pending.pop() {
                        for &child in by_parent.get(parent).into_iter().flatten() {
                            if moving.insert(child.to_owned()) {
                                pending.push(child);
                            }
                        }
                    }
                    if elements
                        .iter()
                        .any(|element| moving.contains(&element.id) && element.locked_by_self)
                    {
                        return None;
                    }
                    source = Some((surface.id.clone(), item.id.clone(), moving));
                }
                drop.bounds = WorldRect::new(
                    drop.bounds.x - HORIZONTAL,
                    drop.bounds.y - VERTICAL * 2.0,
                    drop.bounds.w + HORIZONTAL * 2.0,
                    drop.bounds.h + VERTICAL * 4.0,
                );
                maps.push(drop);
            }
        }
        let (surface_id, source_map_id, moving) = source?;
        let source_group = snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .find_map(|node| {
                let BlockContent::Surface { elements, .. } = &node.content else {
                    return None;
                };
                elements.iter().find_map(|element| match &element.kind {
                    SurfaceElementKind::Group { children, .. }
                        if children.contains(&source_map_id) =>
                    {
                        Some(element.id.clone())
                    }
                    _ => None,
                })
            });
        let BlockContent::Surface { elements, .. } = &snapshot.block(&surface_id)?.content else {
            return None;
        };
        let original_rects = elements
            .iter()
            .filter_map(|element| match &element.kind {
                SurfaceElementKind::Shape(shape) => Some((element.id.clone(), shape.xywh)),
                _ => None,
            })
            .collect();
        Some(Self {
            source_id: id.into(),
            surface_id,
            source_map_id,
            source_group,
            moving: Rc::new(moving),
            start,
            position: start,
            target: MindmapBranchDrop::Stay,
            active: false,
            maps,
            indicator: None,
            original_rects,
        })
    }

    pub fn stationary_node_moved(&self, id: &str, xywh: [f64; 4]) -> bool {
        !self.moving.contains(id) && self.original_rects.get(id) != Some(&xywh)
    }

    pub fn update(&mut self, position: (f32, f32), zoom: f32) {
        self.position = position;
        let (dx, dy) = self.delta();
        self.active |= dx.hypot(dy) * zoom >= 3.0;
        if !self.active {
            return;
        }
        (self.target, self.indicator) = self.resolve(position);
    }

    pub fn delta(&self) -> (f32, f32) {
        (
            self.position.0 - self.start.0,
            self.position.1 - self.start.1,
        )
    }

    fn resolve(&self, point: (f32, f32)) -> (MindmapBranchDrop, Option<Indicator>) {
        let Some(map) = self
            .maps
            .iter()
            .rev()
            .find(|map| map.surface_id == self.surface_id && contains(map.bounds, point))
        else {
            return (MindmapBranchDrop::Detach, None);
        };
        if map.locked {
            return (MindmapBranchDrop::Stay, None);
        }
        let target = map.target(0, point).map(|index| &map.nodes[index]);
        let mode = if map.style == MindmapStyle::Two {
            ConnectorMode::Orthogonal
        } else {
            ConnectorMode::Curve
        };
        let Some(node) = target.filter(|node| !node.locked && !self.moving.contains(&node.id))
        else {
            let indicator = (map.id == self.source_map_id)
                .then(|| {
                    let source = map.nodes.iter().find(|node| node.id == self.source_id)?;
                    let parent = &map.nodes[source.parent?];
                    let left = source.direction == MindmapLayoutType::Left;
                    Some(Indicator {
                        parent: parent.rect,
                        target: Indicator::next_to(
                            source.rect,
                            point.1 > source.rect.center().1,
                            left,
                        ),
                        left,
                        mode,
                    })
                })
                .flatten();
            return (MindmapBranchDrop::Stay, indicator);
        };
        let left = match node.direction {
            MindmapLayoutType::Left => true,
            MindmapLayoutType::Right => false,
            MindmapLayoutType::Balance => point.0 <= node.rect.center().0,
        };
        let as_child = contains(node.rect, point)
            || match node.direction {
                MindmapLayoutType::Right => point.0 > node.rect.right(),
                _ => point.0 < node.rect.x,
            };
        let (parent, sibling, indicator) = if as_child {
            let last = node
                .children
                .iter()
                .rev()
                .map(|index| &map.nodes[*index])
                .find(|child| !self.moving.contains(&child.id));
            let rect = if let Some(last) = last.filter(|_| !node.collapsed) {
                Indicator::next_to(
                    last.rect,
                    !(map.layout == MindmapLayoutType::Balance && node.parent.is_none() && left),
                    left,
                )
            } else {
                let x = node.rect.x
                    + (if left { -1.0 } else { 1.0 }) * (HORIZONTAL / 2.0 + node.rect.w);
                WorldRect::new(
                    x,
                    node.rect.center().1 - INDICATOR_H / 2.0,
                    INDICATOR_W,
                    INDICATOR_H,
                )
            };
            (node, None, rect)
        } else {
            let Some(parent) = node.parent.map(|index| &map.nodes[index]) else {
                return (MindmapBranchDrop::Stay, None);
            };
            let below = point.1 > node.rect.center().1;
            let after = below
                ^ (map.layout == MindmapLayoutType::Balance && parent.parent.is_none() && left);
            (
                parent,
                Some((node.id.clone(), after)),
                Indicator::next_to(node.rect, below, left),
            )
        };
        if parent.locked || self.moving.contains(&parent.id) {
            return (MindmapBranchDrop::Stay, None);
        }
        let drop = MindmapBranchDrop::Attach {
            map_id: map.id.clone(),
            parent_id: parent.id.clone(),
            sibling,
        };
        (
            drop,
            Some(Indicator {
                parent: parent.rect,
                target: indicator,
                left,
                mode,
            }),
        )
    }
}

pub(super) fn mindmap_drop_indicator(
    drag: &MindmapBranchDrag,
    camera: EdgelessCamera,
    color: ui::Hsla,
) -> Option<AnyElement> {
    let indicator = drag.indicator?;
    let origin = point(px(0.0), px(0.0));
    let at = move |pt: (f32, f32)| camera.world_to_screen(point(px(pt.0), px(pt.1)), origin);
    let target = at((indicator.target.x, indicator.target.y));
    let world = |rect: WorldRect| WorldBounds {
        xywh: [rect.x.into(), rect.y.into(), rect.w.into(), rect.h.into()],
        rotate: 0.0,
    };
    let path = drag_indicator_path(
        indicator.mode,
        world(indicator.parent),
        world(indicator.target),
        indicator.left,
        camera.zoom,
        |x, y| at((x, y)),
    )?;
    let line = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let translate = ui::TransformationMatrix::unit().translate(point(
                ui::ScaledPixels(f32::from(bounds.origin.x)),
                ui::ScaledPixels(f32::from(bounds.origin.y)),
            ));
            window.with_paint_transformation(translate, |window| {
                window.paint_path(&path, color);
            });
        },
    )
    .absolute()
    .inset_0();
    let pill = div()
        .absolute()
        .left(target.x)
        .top(target.y)
        .w(px(INDICATOR_W * camera.zoom))
        .h(px(INDICATOR_H * camera.zoom))
        .rounded(px(4.0 * camera.zoom))
        .bg(color)
        .snapshot(
            ui::snap_id!("edgeless.mindmap.drop_indicator"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
    Some(
        div()
            .absolute()
            .inset_0()
            .child(line)
            .child(pill)
            .into_any_element(),
    )
}

pub(crate) struct MindmapDragPaint {
    pub source: String,
    pub moving: Rc<BTreeSet<String>>,
    pub delta: (f32, f32),
    pub detached: bool,
}

impl MindmapBranchDrag {
    pub(crate) fn paint_state(&self) -> Option<MindmapDragPaint> {
        self.active.then(|| MindmapDragPaint {
            source: self.source_id.clone(),
            moving: Rc::clone(&self.moving),
            delta: self.delta(),
            detached: self.target == MindmapBranchDrop::Detach,
        })
    }
}

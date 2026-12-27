use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use crate::{PlaygroundTheme, edgeless::LiveGeomOverride};
use blocksuite_playground_doc::read::{
    ConnectorEndpoint, ConnectorMode, ShapeType, SurfaceConnector, SurfaceElement,
    SurfaceElementKind, SurfaceShape, SurfaceStroke, SurfaceText,
};
use ui::{
    Bounds, Hsla, Path, PathBuilder, Pixels, ScaledPixels, TransformationMatrix, Window, point, px,
};

use super::{
    Contour, P, WorldBounds, connector,
    mindmap::{Branch, MindmapTopology, WorldBoundsLookup},
    paint::{Item, resolve},
    strokes::{self, stroke_bounds},
};

pub(super) struct CachedItem {
    pub item: Rc<Item>,
    reference: Rc<Geometry>,
    translation: P,
}

struct Geometry {
    item: Rc<Item>,
    kind: SurfaceElementKind,
    seed: i32,
    region: WorldBounds,
    endpoints: Option<[Endpoint; 2]>,
}

impl CachedItem {
    pub fn new(
        item: Rc<Item>,
        element: &SurfaceElement,
        region: WorldBounds,
        endpoints: Option<[Endpoint; 2]>,
    ) -> Self {
        Self {
            item: Rc::clone(&item),
            reference: Rc::new(Geometry {
                item,
                kind: element.kind.clone(),
                seed: element.seed,
                region,
                endpoints,
            }),
            translation: P::default(),
        }
    }

    pub fn element(&self, element: &SurfaceElement, region: WorldBounds) -> Option<P> {
        if self.reference.seed != element.seed {
            return None;
        }
        let delta = translation(self.reference.region, region)?;
        if region.rotate != 0. && delta != P::default() {
            return None;
        }
        if delta == P::default() {
            return (self.reference.kind == element.kind).then_some(delta);
        }
        kind_eq_ignoring_xywh(&self.reference.kind, &element.kind).then_some(delta)
    }

    /// Fast translation check for a unique element at the same document revision and theme.
    /// Keeps size and rotation checks so resize and rotate gestures always rebuild.
    pub fn same_rev_element(&self, region: WorldBounds) -> Option<P> {
        let delta = translation(self.reference.region, region)?;
        if region.rotate != 0. && delta != P::default() {
            return None;
        }
        Some(delta)
    }

    pub fn connector(
        &self,
        connector: &SurfaceConnector,
        seed: i32,
        endpoints: [Endpoint; 2],
    ) -> Option<(P, WorldBounds)> {
        let SurfaceElementKind::Connector(old) = &self.reference.kind else {
            return None;
        };
        if seed != self.reference.seed {
            return None;
        }
        let [old_a, old_b] = self.reference.endpoints?;
        let [a, b] = endpoints;
        let delta = old_a.translation_to(a)?;
        if old_b.translation_to(b)? != delta {
            return None;
        }
        if !connector_eq_ignoring_translation(old, connector, delta == P::default()) {
            return None;
        }
        self.finish_connector_translation(connector, old_a, old_b, a, b, delta, old)
    }

    /// Fast translation check for a unique connector at the same document revision and theme.
    pub fn same_rev_connector(
        &self,
        connector: &SurfaceConnector,
        endpoints: [Endpoint; 2],
    ) -> Option<(P, WorldBounds)> {
        let [old_a, old_b] = self.reference.endpoints?;
        let [a, b] = endpoints;
        let delta = old_a.translation_to(a)?;
        if old_b.translation_to(b)? != delta {
            return None;
        }
        self.finish_connector_translation(connector, old_a, old_b, a, b, delta, connector)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_connector_translation(
        &self,
        connector: &SurfaceConnector,
        old_a: Endpoint,
        old_b: Endpoint,
        a: Endpoint,
        b: Endpoint,
        delta: P,
        old_connector: &SurfaceConnector,
    ) -> Option<(P, WorldBounds)> {
        if connector.mode == ConnectorMode::Orthogonal
            && delta != P::default()
            && (!(a.on_integer_grid(&connector.source)
                && b.on_integer_grid(&connector.target)
                && old_a.on_integer_grid(&old_connector.source)
                && old_b.on_integer_grid(&old_connector.target))
                || delta.0.fract() != 0.
                || delta.1.fract() != 0.)
        {
            // Orthogonal routing rounds world coordinates when it builds the graph.
            return None;
        }
        let mut region = self.reference.region;
        region.xywh[0] += delta.0;
        region.xywh[1] += delta.1;
        Some((delta, region))
    }

    pub fn placed(self: &Rc<Self>, delta: P, region: WorldBounds) -> Rc<Self> {
        if delta == self.translation {
            return Rc::clone(self);
        }
        let mut item = (*self.reference.item).clone();
        let offset = TransformationMatrix::unit().translate(point(
            ScaledPixels(delta.0 as f32),
            ScaledPixels(delta.1 as f32),
        ));
        item.path_transform = offset.compose(item.path_transform);
        if let Some(label) = &mut item.label {
            label.origin = label.origin.add(delta);
            if let Some((pill, _)) = &mut label.pill {
                translate_bounds(pill, delta);
            }
        }
        if let Some(clip) = &mut item.label_clip {
            translate_bounds(clip, delta);
        }
        item.bounds.origin += delta.ui();
        item.local_xywh = region.xywh;
        if !item.polyline.is_empty() && delta != P::default() {
            item.polyline = item
                .polyline
                .iter()
                .map(|&(x, y)| {
                    (
                        (f64::from(x) + delta.0) as f32,
                        (f64::from(y) + delta.1) as f32,
                    )
                })
                .collect();
        }
        Rc::new(Self {
            item: Rc::new(item),
            reference: Rc::clone(&self.reference),
            translation: delta,
        })
    }
}

fn kind_eq_ignoring_xywh(old: &SurfaceElementKind, new: &SurfaceElementKind) -> bool {
    match (old, new) {
        (SurfaceElementKind::Shape(a), SurfaceElementKind::Shape(b)) => {
            shape_eq_ignoring_xywh(a, b)
        }
        (SurfaceElementKind::Text(a), SurfaceElementKind::Text(b)) => text_eq_ignoring_xywh(a, b),
        (SurfaceElementKind::Brush(a), SurfaceElementKind::Brush(b))
        | (SurfaceElementKind::Highlighter(a), SurfaceElementKind::Highlighter(b)) => {
            stroke_eq_ignoring_xywh(a, b)
        }
        (
            SurfaceElementKind::Group {
                title: a_title,
                children: a_children,
            },
            SurfaceElementKind::Group {
                title: b_title,
                children: b_children,
            },
        ) => a_title == b_title && a_children == b_children,
        (SurfaceElementKind::Mindmap(a), SurfaceElementKind::Mindmap(b)) => a == b,
        (SurfaceElementKind::Connector(a), SurfaceElementKind::Connector(b)) => a == b,
        (
            SurfaceElementKind::Unknown { element_type: a },
            SurfaceElementKind::Unknown { element_type: b },
        ) => a == b,
        _ => false,
    }
}

fn shape_eq_ignoring_xywh(a: &SurfaceShape, b: &SurfaceShape) -> bool {
    let SurfaceShape {
        shape_type,
        radius,
        xywh: _,
        filled,
        fill_color,
        stroke_color,
        stroke_width,
        stroke_style,
        shape_style,
        roughness,
        text,
        text_display,
        color,
        font_family,
        font_size,
        font_weight,
        font_style,
        text_align,
        text_vertical_align,
        padding,
    } = a;
    *shape_type == b.shape_type
        && *radius == b.radius
        && *filled == b.filled
        && fill_color == &b.fill_color
        && stroke_color == &b.stroke_color
        && *stroke_width == b.stroke_width
        && *stroke_style == b.stroke_style
        && *shape_style == b.shape_style
        && *roughness == b.roughness
        && text == &b.text
        && *text_display == b.text_display
        && color == &b.color
        && font_family == &b.font_family
        && *font_size == b.font_size
        && font_weight == &b.font_weight
        && font_style == &b.font_style
        && *text_align == b.text_align
        && *text_vertical_align == b.text_vertical_align
        && *padding == b.padding
}

fn text_eq_ignoring_xywh(a: &SurfaceText, b: &SurfaceText) -> bool {
    let SurfaceText {
        xywh: _,
        text,
        color,
        font_family,
        font_size,
        font_weight,
        font_style,
        text_align,
        has_max_width,
    } = a;
    text == &b.text
        && color == &b.color
        && font_family == &b.font_family
        && *font_size == b.font_size
        && font_weight == &b.font_weight
        && font_style == &b.font_style
        && *text_align == b.text_align
        && *has_max_width == b.has_max_width
}

fn stroke_eq_ignoring_xywh(a: &SurfaceStroke, b: &SurfaceStroke) -> bool {
    let SurfaceStroke {
        simulated_pressure,
        points,
        xywh: _,
        color,
        line_width,
    } = a;
    *simulated_pressure == b.simulated_pressure
        && points == &b.points
        && color == &b.color
        && *line_width == b.line_width
}

fn connector_endpoint_eq_ignoring_free_pos(
    old: &ConnectorEndpoint,
    new: &ConnectorEndpoint,
) -> bool {
    let ConnectorEndpoint { id, position } = old;
    if id.is_none() && new.id.is_none() {
        true
    } else {
        id == &new.id && position == &new.position
    }
}

fn connector_label_xywh_eq(
    old: Option<[f64; 4]>,
    new: Option<[f64; 4]>,
    exact_origin: bool,
) -> bool {
    if exact_origin {
        old == new
    } else {
        match (old, new) {
            (Some([_, _, w1, h1]), Some([_, _, w2, h2])) => w1 == w2 && h1 == h2,
            (None, None) => true,
            _ => false,
        }
    }
}

fn connector_eq_ignoring_translation(
    old: &SurfaceConnector,
    new: &SurfaceConnector,
    exact_label_origin: bool,
) -> bool {
    let SurfaceConnector {
        rough,
        mode,
        source,
        target,
        stroke,
        stroke_width,
        stroke_style,
        roughness,
        front_endpoint_style,
        rear_endpoint_style,
        text,
        label_display,
        label_xywh,
        label_offset,
        label_constraints,
        label_style,
    } = old;
    *rough == new.rough
        && *mode == new.mode
        && connector_endpoint_eq_ignoring_free_pos(source, &new.source)
        && connector_endpoint_eq_ignoring_free_pos(target, &new.target)
        && stroke == &new.stroke
        && *stroke_width == new.stroke_width
        && *stroke_style == new.stroke_style
        && *roughness == new.roughness
        && *front_endpoint_style == new.front_endpoint_style
        && *rear_endpoint_style == new.rear_endpoint_style
        && text == &new.text
        && *label_display == new.label_display
        && connector_label_xywh_eq(*label_xywh, new.label_xywh, exact_label_origin)
        && label_offset == &new.label_offset
        && label_constraints == &new.label_constraints
        && label_style == &new.label_style
}

fn translate_bounds(bounds: &mut WorldBounds, delta: P) {
    bounds.xywh[0] += delta.0;
    bounds.xywh[1] += delta.1;
}

fn is_grid(x: f64) -> bool {
    x.fract() == 0. && x.abs() <= 1_048_576.
}

fn translation(old: WorldBounds, new: WorldBounds) -> Option<P> {
    (old.rotate == new.rotate && old.xywh[2..] == new.xywh[2..])
        .then(|| P(new.xywh[0] - old.xywh[0], new.xywh[1] - old.xywh[1]))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Endpoint {
    Bound(WorldBounds, ShapeType),
    Free([f64; 2]),
    Missing,
}

impl Endpoint {
    pub fn resolve(
        endpoint: &ConnectorEndpoint,
        geom: Option<&LiveGeomOverride>,
        bounds: &impl WorldBoundsLookup,
        shapes: &HashMap<Rc<str>, ShapeType>,
    ) -> Self {
        match endpoint.id.as_deref() {
            Some(id) => bounds.get_bounds(id).map_or(Self::Missing, |b| {
                Self::Bound(b, shapes.get(id).copied().unwrap_or(ShapeType::Rect))
            }),
            None => endpoint.position.map_or(Self::Missing, |[x, y]| {
                let (dx, dy) = geom.map_or((0., 0.), |g| g.delta);
                Self::Free([x + f64::from(dx), y + f64::from(dy)])
            }),
        }
    }

    fn translation_to(self, new: Self) -> Option<P> {
        match (self, new) {
            (Self::Bound(old, a), Self::Bound(new, b)) if a == b => translation(old, new),
            (Self::Free([x, y]), Self::Free([u, v])) => Some(P(u - x, v - y)),
            _ => None,
        }
    }

    fn on_integer_grid(self, endpoint: &ConnectorEndpoint) -> bool {
        match self {
            Self::Bound(b, ShapeType::Rect) => {
                b.rotate == 0.
                    && b.xywh.into_iter().all(is_grid)
                    && endpoint
                        .position
                        .is_none_or(|p| matches!(p, [0.5, 0.] | [0.5, 1.] | [0., 0.5] | [1., 0.5]))
            }
            Self::Free(p) => p.into_iter().all(is_grid),
            _ => false,
        }
    }
}

pub(super) fn world_override(current: WorldBounds, geom: &LiveGeomOverride) -> WorldBounds {
    let r = geom.rect;
    WorldBounds {
        xywh: [r.x, r.y, r.w, r.h].map(f64::from),
        rotate: geom.rotate_deg.map_or(current.rotate, f64::from),
    }
}

pub(super) fn patch_connector<'a>(
    connector: &'a SurfaceConnector,
    geom: &LiveGeomOverride,
) -> Cow<'a, SurfaceConnector> {
    let (dx, dy) = geom.delta;
    if (dx, dy) == (0., 0.)
        || [&connector.source, &connector.target]
            .into_iter()
            .all(|e| e.id.is_some())
    {
        return Cow::Borrowed(connector);
    }
    let mut connector = connector.clone();
    for endpoint in [&mut connector.source, &mut connector.target] {
        if endpoint.id.is_none()
            && let Some([x, y]) = endpoint.position
        {
            endpoint.position = Some([x + f64::from(dx), y + f64::from(dy)]);
        }
    }
    Cow::Owned(connector)
}

#[derive(Clone, Copy, PartialEq)]
struct BranchEndpoints {
    source: (WorldBounds, ShapeType),
    target: Option<(WorldBounds, ShapeType)>,
}

impl BranchEndpoints {
    /// Returns the offset that moves both nodes of a polyline branch as one rigid body.
    /// Polyline routes round coordinates to hundredths. With unrotated integer bounds and an
    /// integer offset, every routing step stays exact, so the moved route is the old route
    /// plus the offset.
    fn rigid_translation(self, new: Self) -> Option<P> {
        let moved = |(old, a): (WorldBounds, ShapeType), (new, b): (WorldBounds, ShapeType)| {
            (a == b && old.rotate == 0. && old.xywh.into_iter().all(is_grid))
                .then(|| translation(old, new))
                .flatten()
        };
        let delta = moved(self.source, new.source)?;
        let target = match (self.target, new.target) {
            (None, None) => delta,
            (Some(old), Some(new)) => moved(old, new)?,
            _ => return None,
        };
        (target == delta && is_grid(delta.0) && is_grid(delta.1)).then_some(delta)
    }
}

pub(super) struct MindmapEdges {
    topology: Rc<MindmapTopology>,
    edges: Vec<Option<Rc<MindmapEdge>>>,
}

struct MindmapEdge {
    endpoints: BranchEndpoints,
    contour: Contour,
    bounds: Bounds<Pixels>,
    width: f64,
    color: Hsla,
    path: RefCell<Option<Path<Pixels>>>,
}

impl MindmapEdges {
    pub fn new(
        topology: &Rc<MindmapTopology>,
        bounds: &impl WorldBoundsLookup,
        shapes: &HashMap<Rc<str>, ShapeType>,
        theme: crate::PlaygroundTheme,
        previous: Option<&Self>,
    ) -> Self {
        let previous = previous.filter(|old| Rc::ptr_eq(&old.topology, topology));
        let mut edges = vec![None; topology.edge_count()];
        let endpoint = |id: &str| {
            Some((
                bounds.get_bounds(id)?,
                shapes.get(id).copied().unwrap_or(ShapeType::Rect),
            ))
        };
        for (index, branch, source, target) in topology.branches(bounds) {
            let Some(source) = endpoint(source) else {
                continue;
            };
            let endpoints = BranchEndpoints {
                source,
                target: target.and_then(endpoint),
            };
            let old = previous.and_then(|old| old.edges[index].as_ref());
            edges[index] = match old {
                Some(old) if old.endpoints == endpoints => Some(Rc::clone(old)),
                Some(old) if branch.mode != ConnectorMode::Curve => old
                    .endpoints
                    .rigid_translation(endpoints)
                    .map(|delta| {
                        let contour = old.contour.clone().mapped(|p| p.add(delta));
                        Rc::new(MindmapEdge::with_contour(
                            endpoints, contour, old.width, old.color,
                        ))
                    })
                    .or_else(|| MindmapEdge::new(branch, endpoints, theme).map(Rc::new)),
                _ => MindmapEdge::new(branch, endpoints, theme).map(Rc::new),
            };
        }
        Self {
            topology: Rc::clone(topology),
            edges,
        }
    }

    pub fn bounds(&self, nodes: Bounds<Pixels>) -> Bounds<Pixels> {
        self.edges
            .iter()
            .flatten()
            .fold(nodes, |bounds, edge| bounds.union(&edge.bounds))
    }

    pub fn paint(
        &self,
        viewport: Option<Bounds<Pixels>>,
        drag: Option<&crate::edgeless::MindmapDragPaint>,
        window: &mut Window,
    ) {
        if let Some(drag) = drag {
            for (index, edge) in self.edges.iter().enumerate() {
                let Some(edge) = edge else { continue };
                let node = self.topology.edge_node_id(index);
                if drag.detached && node == drag.source {
                    continue;
                }
                let opacity = drag.moving.contains(node).then_some(0.3);
                window.with_element_opacity(opacity, |window| edge.paint(viewport, window));
            }
        } else {
            for edge in self.edges.iter().flatten() {
                edge.paint(viewport, window);
            }
        }
    }
}

impl MindmapEdge {
    fn paint(&self, viewport: Option<Bounds<Pixels>>, window: &mut Window) {
        let mut path = self.path.borrow_mut();
        // Curve flattening can put the drawn stroke up to its 0.1 px tolerance outside the
        // exact bounds, so the cull test keeps a pixel of margin.
        if viewport.is_some_and(|view| !self.bounds.dilate(px(1.)).intersects(&view)) {
            path.take();
            return;
        }
        if path.is_none() {
            let mut builder = PathBuilder::stroke(px(self.width as f32));
            self.contour.emit(&mut builder);
            *path = builder
                .build()
                .ok()
                .filter(|path| !path.vertices.is_empty());
        }
        if let Some(path) = path.as_ref() {
            window.paint_path(path, self.color);
        }
    }

    fn new(
        branch: &Branch,
        endpoints: BranchEndpoints,
        theme: crate::PlaygroundTheme,
    ) -> Option<Self> {
        let (bounds, kind) = endpoints.source;
        let route = connector::mindmap_route(
            branch.mode,
            (bounds, kind, branch.source_position()),
            endpoints.target,
            branch.target_position(bounds),
        )?;
        Some(Self::with_contour(
            endpoints,
            route.contour,
            branch.width,
            resolve(theme, &branch.stroke),
        ))
    }

    fn with_contour(endpoints: BranchEndpoints, contour: Contour, width: f64, color: Hsla) -> Self {
        Self {
            endpoints,
            bounds: stroke_bounds(&contour, width).ui(),
            contour,
            width,
            color,
            path: RefCell::new(None),
        }
    }
}

/// Reusable document-revision structure shared across frames at the same revision.
pub(super) struct SurfaceStructure {
    pub ordered_indices: Rc<[usize]>,
    pub collapsed_hidden: BTreeSet<String>,
    pub shapes: HashMap<Rc<str>, ShapeType>,
    pub has_containers: bool,
    pub connector_count: usize,
    pub topologies: HashMap<String, Rc<MindmapTopology>>,
}

pub(super) struct ItemEnv<'a> {
    pub overrides: &'a BTreeMap<String, LiveGeomOverride>,
    pub shapes: &'a HashMap<Rc<str>, ShapeType>,
    pub topologies: &'a HashMap<String, Rc<MindmapTopology>>,
    pub same_rev: bool,
    pub record_cache: bool,
    pub theme: PlaygroundTheme,
    pub window: &'a Window,
}

pub(super) enum CacheEntry {
    Cached(Rc<CachedItem>),
    Uncached(Rc<Item>),
}

impl CacheEntry {
    pub(super) fn from_pair(item: &Rc<Item>, entry: Option<Rc<CachedItem>>) -> Self {
        entry.map_or_else(|| Self::Uncached(Rc::clone(item)), Self::Cached)
    }

    pub(super) fn item(&self) -> &Item {
        match self {
            Self::Cached(c) => c.item.as_ref(),
            Self::Uncached(item) => item.as_ref(),
        }
    }

    pub(super) fn cached(&self) -> Option<&Rc<CachedItem>> {
        match self {
            Self::Cached(c) => Some(c),
            Self::Uncached(_) => None,
        }
    }
}

/// Immutable clean-frame baseline reused across same-revision live drag frames.
pub(super) struct CleanBase {
    pub external_fingerprint: u64,
    pub base_bounds: HashMap<Rc<str>, WorldBounds>,
    pub base_routed_bounds: HashMap<Rc<str>, WorldBounds>,
    pub base_cache: HashMap<Rc<str>, CacheEntry>,
    pub base_items: Rc<Vec<Rc<Item>>>,
    pub id_to_slot: HashMap<Rc<str>, (usize, Option<usize>)>,
    pub connector_slots: Box<[(usize, Option<usize>)]>,
    pub container_slots: Box<[(usize, Option<usize>)]>,
    pub group_leaves: HashMap<usize, Box<[Rc<str>]>>,
}

impl CleanBase {
    pub(super) fn intern(&self, id: &str) -> Rc<str> {
        self.id_to_slot
            .get_key_value(id)
            .map_or_else(|| Rc::from(id), |(key, _)| Rc::clone(key))
    }

    pub(super) fn is_external_affected(&self, id: &str, external_unchanged: bool) -> bool {
        !external_unchanged && !self.base_bounds.contains_key(id)
    }

    pub(super) fn connector_affected(
        &self,
        connector: &SurfaceConnector,
        overrides: &BTreeMap<String, LiveGeomOverride>,
        external_unchanged: bool,
    ) -> bool {
        let ep_hit = |ep: &ConnectorEndpoint| {
            ep.id.as_deref().is_some_and(|id| {
                overrides.contains_key(id) || self.is_external_affected(id, external_unchanged)
            })
        };
        ep_hit(&connector.source) || ep_hit(&connector.target)
    }

    pub(super) fn container_drag_region(
        &self,
        pos: usize,
        e: &SurfaceElement,
        overrides: &BTreeMap<String, LiveGeomOverride>,
        delta_routed: &HashMap<&str, Option<WorldBounds>>,
        collapsed_hidden: &BTreeSet<String>,
        bounds: &impl WorldBoundsLookup,
        external_unchanged: bool,
    ) -> Option<Option<WorldBounds>> {
        match &e.kind {
            SurfaceElementKind::Group { .. } => {
                let leaves = self.group_leaves.get(&pos)?;
                let hit = leaves.iter().any(|l| {
                    overrides.contains_key(l.as_ref())
                        || delta_routed.contains_key(l.as_ref())
                        || self.is_external_affected(l.as_ref(), external_unchanged)
                });
                hit.then(|| strokes::union_leaf_bounds(leaves, bounds).map(|b| b.expand(12.)))
            }
            SurfaceElementKind::Mindmap(mm) => {
                let hit = if !external_unchanged {
                    mm.nodes.keys().any(|id| {
                        overrides.contains_key(id)
                            || delta_routed.contains_key(id.as_str())
                            || self.is_external_affected(id, external_unchanged)
                    })
                } else {
                    let over = if overrides.len() <= mm.nodes.len() {
                        overrides.keys().any(|id| mm.nodes.contains_key(id))
                    } else {
                        mm.nodes.keys().any(|id| overrides.contains_key(id))
                    };
                    over || delta_routed.keys().any(|id| mm.nodes.contains_key(*id))
                };
                hit.then(|| {
                    mm.nodes
                        .keys()
                        .filter(|id| !collapsed_hidden.contains(*id))
                        .filter_map(|id| bounds.get_bounds(id))
                        .reduce(WorldBounds::union)
                        .map(|b| b.expand(12.))
                })
            }
            _ => None,
        }
    }

    pub(super) fn apply_delta_slot(
        slot: Option<usize>,
        result: Option<(Rc<Item>, Option<Rc<CachedItem>>)>,
        delta_cache: &mut HashMap<Rc<str>, CacheEntry>,
        items: &mut [Rc<Item>],
    ) -> bool {
        match (slot, result) {
            (Some(idx), Some((item, entry))) => {
                delta_cache.insert(Rc::clone(&item.id), CacheEntry::from_pair(&item, entry));
                items[idx] = item;
                true
            }
            (None, None) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::Edge;
    use super::*;

    pub(in super::super) fn patch_element(
        element: &SurfaceElement,
        geom: Option<&LiveGeomOverride>,
    ) -> SurfaceElement {
        let mut kind = element.kind.clone();
        let mut rotate = element.rotate;
        if let Some(geom) = geom {
            let world = world_override(
                WorldBounds {
                    xywh: [0.; 4],
                    rotate,
                },
                geom,
            );
            rotate = world.rotate;
            let xywh = world.xywh;
            match &mut kind {
                SurfaceElementKind::Shape(s) => s.xywh = xywh,
                SurfaceElementKind::Text(t) => t.xywh = xywh,
                SurfaceElementKind::Brush(b) | SurfaceElementKind::Highlighter(b) => b.xywh = xywh,
                SurfaceElementKind::Connector(c) => {
                    if let Cow::Owned(patched) = patch_connector(c, geom) {
                        *c = patched;
                    }
                }
                _ => {}
            }
        }
        SurfaceElement {
            id: element.id.clone(),
            index: element.index.clone(),
            hidden: element.hidden,
            locked_by_self: element.locked_by_self,
            seed: element.seed,
            rotate,
            props: BTreeMap::new(),
            kind,
        }
    }

    #[test]
    fn stroke_bounds_match_tessellated_mindmap_branches() {
        let node = |x: f64, y: f64, rotate: f64| WorldBounds {
            xywh: [x, y, 100., 40.],
            rotate,
        };
        let source = node(0., 0., 0.);
        let (curve, orthogonal) = (ConnectorMode::Curve, ConnectorMode::Orthogonal);
        let cases = [
            ("curve", curve, Some(node(240., 100., 0.)), 3.),
            ("curve rotated", curve, Some(node(240., 100., 35.)), 3.),
            ("curve folded", curve, Some(node(-200., 150., 0.)), 3.),
            ("curve folded in line", curve, Some(node(-130., 0., 0.)), 3.),
            (
                "curve folded rotated",
                curve,
                Some(node(-200., 150., 35.)),
                2.,
            ),
            ("orthogonal", orthogonal, Some(node(240., 100., 0.)), 3.),
            (
                "orthogonal folded",
                orthogonal,
                Some(node(-200., 150., 0.)),
                3.,
            ),
            (
                "orthogonal rotated",
                orthogonal,
                Some(node(240., 100., 35.)),
                3.,
            ),
            ("collapsed stub", ConnectorMode::Straight, None, 3.),
        ];
        for (name, mode, target, width) in cases {
            let position = match target {
                Some(_) => P(0., 0.5),
                None => P(106., 20.),
            };
            let route = connector::mindmap_route(
                mode,
                (source, ShapeType::Rect, P(1., 0.5)),
                target.map(|b| (b, ShapeType::Rect)),
                position,
            )
            .unwrap();
            let mut builder = PathBuilder::stroke(px(width as f32));
            route.contour.emit(&mut builder);
            let drawn = builder.build().unwrap().bounds;
            let exact = stroke_bounds(&route.contour, width).ui();
            let sides = |b: Bounds<Pixels>| {
                [b.left(), b.top(), -b.right(), -b.bottom()].map(|v| f64::from(f32::from(v)))
            };
            for (side, (exact, drawn)) in sides(exact).into_iter().zip(sides(drawn)).enumerate() {
                assert!(
                    (exact - drawn).abs() < 0.12,
                    "{name} side {side}: exact {exact}, drawn {drawn}"
                );
            }
        }
    }

    #[test]
    fn rigid_translation_reuses_polyline_routes_only_when_routing_stays_exact() {
        let node = |x: f64, y: f64, rotate: f64| {
            (
                WorldBounds {
                    xywh: [x, y, 100., 40.],
                    rotate,
                },
                ShapeType::Rect,
            )
        };
        let moved = |(b, kind): (WorldBounds, ShapeType), P(dx, dy): P| {
            let [x, y, w, h] = b.xywh;
            (
                WorldBounds {
                    xywh: [x + dx, y + dy, w, h],
                    ..b
                },
                kind,
            )
        };
        let route = |mode, ends: BranchEndpoints| {
            let position = match ends.target {
                Some(_) => P(0., 0.5),
                None => P(ends.source.0.xywh[0] + 106., ends.source.0.xywh[1] + 20.),
            };
            let (bounds, kind) = ends.source;
            let contour =
                connector::mindmap_route(mode, (bounds, kind, P(1., 0.5)), ends.target, position)
                    .unwrap()
                    .contour;
            let mut points = vec![contour.start];
            points.extend(contour.edges.iter().map(|edge| match *edge {
                Edge::Line(p) | Edge::Quad(_, p) | Edge::Cubic(_, _, p) => p,
            }));
            points
        };
        let cases = [
            ("right", Some(node(240., 100., 0.)), P(12., 5.), true),
            ("folded", Some(node(-200., 150., 0.)), P(-30., 21.), true),
            ("adjacent", Some(node(110., 7., 0.)), P(39., -5.), true),
            ("collapsed stub", None, P(21., 5.), true),
            (
                "fractional offset",
                Some(node(240., 100., 0.)),
                P(12.5, 5.),
                false,
            ),
            (
                "rotated child",
                Some(node(240., 100., 35.)),
                P(12., 5.),
                false,
            ),
        ];
        for (name, target, delta, rigid) in cases {
            let old = BranchEndpoints {
                source: node(0., 0., 0.),
                target,
            };
            let new = BranchEndpoints {
                source: moved(old.source, delta),
                target: target.map(|t| moved(t, delta)),
            };
            assert_eq!(old.rigid_translation(new), rigid.then_some(delta), "{name}");
            if !rigid {
                continue;
            }
            for mode in [ConnectorMode::Orthogonal, ConnectorMode::Straight] {
                let shifted: Vec<_> = route(mode, old).into_iter().map(|p| p.add(delta)).collect();
                assert_eq!(shifted, route(mode, new), "{name} {mode:?}");
            }
        }
        let child = node(240., 100., 0.);
        let uneven = BranchEndpoints {
            source: moved(node(0., 0., 0.), P(12., 5.)),
            target: Some(moved(child, P(13., 5.))),
        };
        let old = BranchEndpoints {
            source: node(0., 0., 0.),
            target: Some(child),
        };
        assert_eq!(old.rigid_translation(uneven), None, "nodes move apart");
    }

    fn dummy_item(id: &str) -> Rc<Item> {
        Rc::new(Item {
            id: Rc::from(id),
            group: false,
            local_xywh: [0.; 4],
            bounds: Bounds::default(),
            transform: TransformationMatrix::unit(),
            path_transform: TransformationMatrix::unit(),
            paths: Rc::default(),
            mindmap: None,
            label: None,
            label_clip: None,
            path_cutout: None,
            polyline: Rc::from([]),
            stroke_width: 0.0,
        })
    }

    fn rich_text(s: &str) -> blocksuite_playground_doc::read::RichText {
        blocksuite_playground_doc::read::RichText {
            plain: s.to_owned(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.to_owned()),
                format: None,
            }],
        }
    }

    #[test]
    fn cached_element_checks_every_shape_text_stroke_field_and_float_semantics() {
        use blocksuite_playground_doc::read::{
            ColorValue, ShapeStyle, StrokeStyle, TextAlign, VerticalAlign,
        };
        use serde_json::json;

        let shape_el = SurfaceElement::from_properties(
            "s1".into(),
            json!({
                "type": "shape",
                "xywh": [10, 20, 100, 60],
                "filled": true,
                "fillColor": "#112233",
                "strokeColor": "#445566",
                "strokeWidth": 2.0,
                "radius": 0.0,
                "roughness": 1.0,
                "fontSize": 14.0,
                "padding": [4.0, 8.0]
            }),
            rich_text("hello"),
        );
        let base_region = WorldBounds {
            xywh: [10., 20., 100., 60.],
            rotate: 0.,
        };
        let moved_region = WorldBounds {
            xywh: [35., 45., 100., 60.],
            rotate: 0.,
        };
        let cached = CachedItem::new(dummy_item("s1"), &shape_el, base_region, None);

        // Pure translation with xywh shifted hits.
        let mut translated = shape_el.clone();
        if let SurfaceElementKind::Shape(s) = &mut translated.kind {
            s.xywh = moved_region.xywh;
        }
        assert_eq!(cached.element(&translated, moved_region), Some(P(25., 25.)));

        // Every non-xywh SurfaceShape field mutation must miss on translation.
        let shape_mutations: Vec<(&str, Box<dyn Fn(&mut SurfaceShape)>)> = vec![
            (
                "shape_type",
                Box::new(|s| s.shape_type = ShapeType::Diamond),
            ),
            ("radius", Box::new(|s| s.radius = 0.25)),
            ("filled", Box::new(|s| s.filled = false)),
            (
                "fill_color",
                Box::new(|s| s.fill_color = ColorValue::Single("#ff0000".into())),
            ),
            (
                "stroke_color",
                Box::new(|s| s.stroke_color = ColorValue::Single("#00ff00".into())),
            ),
            ("stroke_width", Box::new(|s| s.stroke_width = 4.0)),
            (
                "stroke_style",
                Box::new(|s| s.stroke_style = StrokeStyle::Dash),
            ),
            (
                "shape_style",
                Box::new(|s| s.shape_style = ShapeStyle::Scribbled),
            ),
            ("roughness", Box::new(|s| s.roughness = 2.0)),
            ("text", Box::new(|s| s.text = rich_text("changed"))),
            ("text_display", Box::new(|s| s.text_display = false)),
            (
                "color",
                Box::new(|s| s.color = ColorValue::Single("#abcdef".into())),
            ),
            ("font_family", Box::new(|s| s.font_family = "Mono".into())),
            ("font_size", Box::new(|s| s.font_size = 20.0)),
            ("font_weight", Box::new(|s| s.font_weight = "700".into())),
            ("font_style", Box::new(|s| s.font_style = "italic".into())),
            ("text_align", Box::new(|s| s.text_align = TextAlign::Right)),
            (
                "text_vertical_align",
                Box::new(|s| s.text_vertical_align = VerticalAlign::Top),
            ),
            ("padding", Box::new(|s| s.padding = [6.0, 8.0])),
        ];
        for (field, mutate) in shape_mutations {
            let mut m = translated.clone();
            if let SurfaceElementKind::Shape(s) = &mut m.kind {
                mutate(s);
            }
            assert_eq!(
                cached.element(&m, moved_region),
                None,
                "SurfaceShape.{field} change must invalidate cache"
            );
        }

        // Standard IEEE float semantics: -0.0 == +0.0 hits, NaN == NaN misses.
        let mut neg_zero = translated.clone();
        if let SurfaceElementKind::Shape(s) = &mut neg_zero.kind {
            s.radius = -0.0;
        }
        assert_eq!(cached.element(&neg_zero, moved_region), Some(P(25., 25.)));
        let mut nan_shape = shape_el.clone();
        if let SurfaceElementKind::Shape(s) = &mut nan_shape.kind {
            s.radius = f64::NAN;
        }
        let cached_nan = CachedItem::new(dummy_item("s1"), &nan_shape, base_region, None);
        let mut nan_moved = nan_shape.clone();
        if let SurfaceElementKind::Shape(s) = &mut nan_moved.kind {
            s.xywh = moved_region.xywh;
        }
        assert_eq!(cached_nan.element(&nan_moved, moved_region), None);

        // SurfaceText exhaustive check.
        let text_el = SurfaceElement::from_properties(
            "t1".into(),
            json!({"type": "text", "xywh": [10, 20, 100, 60], "fontSize": 16.0}),
            rich_text("note"),
        );
        let cached_text = CachedItem::new(dummy_item("t1"), &text_el, base_region, None);
        let mut text_moved = text_el.clone();
        if let SurfaceElementKind::Text(t) = &mut text_moved.kind {
            t.xywh = moved_region.xywh;
        }
        assert_eq!(
            cached_text.element(&text_moved, moved_region),
            Some(P(25., 25.))
        );
        let text_mutations: Vec<(&str, Box<dyn Fn(&mut SurfaceText)>)> = vec![
            ("text", Box::new(|t| t.text = rich_text("other"))),
            (
                "color",
                Box::new(|t| t.color = ColorValue::Single("#123456".into())),
            ),
            ("font_family", Box::new(|t| t.font_family = "Serif".into())),
            ("font_size", Box::new(|t| t.font_size = 24.0)),
            ("font_weight", Box::new(|t| t.font_weight = "600".into())),
            ("font_style", Box::new(|t| t.font_style = "italic".into())),
            (
                "text_align",
                Box::new(|t| {
                    t.text_align = if t.text_align == TextAlign::Right {
                        TextAlign::Left
                    } else {
                        TextAlign::Right
                    };
                }),
            ),
            (
                "has_max_width",
                Box::new(|t| t.has_max_width = !t.has_max_width),
            ),
        ];
        for (field, mutate) in text_mutations {
            let mut m = text_moved.clone();
            if let SurfaceElementKind::Text(t) = &mut m.kind {
                mutate(t);
            }
            assert_eq!(
                cached_text.element(&m, moved_region),
                None,
                "SurfaceText.{field} change must invalidate cache"
            );
        }

        // SurfaceStroke exhaustive check (points array, pressure, color, line_width).
        let stroke_el = SurfaceElement::from_properties(
            "b1".into(),
            json!({
                "type": "brush",
                "xywh": [10, 20, 100, 60],
                "points": [[0.0, 0.0, 0.5], [40.0, 20.0, 0.5]],
                "lineWidth": 4.0,
                "color": "#000000"
            }),
            rich_text(""),
        );
        let cached_stroke = CachedItem::new(dummy_item("b1"), &stroke_el, base_region, None);
        let mut stroke_moved = stroke_el.clone();
        if let SurfaceElementKind::Brush(s) = &mut stroke_moved.kind {
            s.xywh = moved_region.xywh;
        }
        assert_eq!(
            cached_stroke.element(&stroke_moved, moved_region),
            Some(P(25., 25.))
        );
        let stroke_mutations: Vec<(&str, Box<dyn Fn(&mut SurfaceStroke)>)> = vec![
            (
                "simulated_pressure",
                Box::new(|s| s.simulated_pressure = !s.simulated_pressure),
            ),
            ("points", Box::new(|s| s.points[1][0] = 45.0)),
            (
                "color",
                Box::new(|s| s.color = ColorValue::Single("#ff00ff".into())),
            ),
            ("line_width", Box::new(|s| s.line_width = 8.0)),
        ];
        for (field, mutate) in stroke_mutations {
            let mut m = stroke_moved.clone();
            if let SurfaceElementKind::Brush(s) = &mut m.kind {
                mutate(s);
            }
            assert_eq!(
                cached_stroke.element(&m, moved_region),
                None,
                "SurfaceStroke.{field} change must invalidate cache"
            );
        }
    }

    #[test]
    fn cached_connector_checks_bound_ports_label_size_and_float_semantics() {
        use blocksuite_playground_doc::read::{ColorValue, EndpointStyle, StrokeStyle};
        use serde_json::json;

        let region = WorldBounds {
            xywh: [0., 0., 200., 100.],
            rotate: 0.,
        };
        let bound_el = SurfaceElement::from_properties(
            "c-bound".into(),
            json!({
                "type": "connector",
                "mode": 0,
                "source": {"id": "a", "position": [1.0, 0.5]},
                "target": {"id": "b", "position": [0.0, 0.5]},
                "labelXYWH": [50.0, 40.0, 80.0, 24.0],
                "strokeWidth": 2.0,
                "roughness": 1.0
            }),
            rich_text("edge"),
        );
        let SurfaceElementKind::Connector(bound_conn) = &bound_el.kind else {
            unreachable!()
        };
        let box_a = WorldBounds {
            xywh: [0., 0., 40., 40.],
            rotate: 0.,
        };
        let box_b = WorldBounds {
            xywh: [160., 0., 40., 40.],
            rotate: 0.,
        };
        let shift = |b: WorldBounds, dx: f64, dy: f64| WorldBounds {
            xywh: [b.xywh[0] + dx, b.xywh[1] + dy, b.xywh[2], b.xywh[3]],
            rotate: b.rotate,
        };
        let old_ends = [
            Endpoint::Bound(box_a, ShapeType::Rect),
            Endpoint::Bound(box_b, ShapeType::Rect),
        ];
        let moved_ends = [
            Endpoint::Bound(shift(box_a, 10., 20.), ShapeType::Rect),
            Endpoint::Bound(shift(box_b, 10., 20.), ShapeType::Rect),
        ];
        let cached_bound =
            CachedItem::new(dummy_item("c-bound"), &bound_el, region, Some(old_ends));

        // Translated label_xywh origin with identical [w, h] hits.
        let mut shifted_label = bound_conn.clone();
        shifted_label.label_xywh = Some([60.0, 60.0, 80.0, 24.0]);
        assert!(
            cached_bound
                .connector(&shifted_label, bound_el.seed, moved_ends)
                .is_some()
        );
        // Zero-delta translation with changed label_xywh origin misses.
        assert!(
            cached_bound
                .connector(&shifted_label, bound_el.seed, old_ends)
                .is_none()
        );

        // Bound endpoint port ratio change MUST miss.
        let mut port_changed = bound_conn.clone();
        port_changed.source.position = Some([0.5, 0.0]);
        assert!(
            cached_bound
                .connector(&port_changed, bound_el.seed, moved_ends)
                .is_none()
        );

        // Label size or presence mismatch MUST miss.
        let mut label_w = bound_conn.clone();
        label_w.label_xywh = Some([60.0, 60.0, 96.0, 24.0]);
        assert!(
            cached_bound
                .connector(&label_w, bound_el.seed, moved_ends)
                .is_none()
        );
        let mut label_none = bound_conn.clone();
        label_none.label_xywh = None;
        assert!(
            cached_bound
                .connector(&label_none, bound_el.seed, moved_ends)
                .is_none()
        );

        // Other connector field mutations MUST miss.
        let conn_mutations: Vec<(&str, Box<dyn Fn(&mut SurfaceConnector)>)> = vec![
            ("rough", Box::new(|c| c.rough = !c.rough)),
            ("mode", Box::new(|c| c.mode = ConnectorMode::Curve)),
            (
                "stroke",
                Box::new(|c| c.stroke = ColorValue::Single("#ff0000".into())),
            ),
            ("stroke_width", Box::new(|c| c.stroke_width = 5.0)),
            (
                "stroke_style",
                Box::new(|c| c.stroke_style = StrokeStyle::Dash),
            ),
            ("roughness", Box::new(|c| c.roughness = 2.5)),
            (
                "front_endpoint_style",
                Box::new(|c| c.front_endpoint_style = EndpointStyle::Diamond),
            ),
            (
                "rear_endpoint_style",
                Box::new(|c| c.rear_endpoint_style = EndpointStyle::Circle),
            ),
            ("text", Box::new(|c| c.text = rich_text("other"))),
            ("label_display", Box::new(|c| c.label_display = false)),
            ("label_offset", Box::new(|c| c.label_offset.distance = 0.25)),
            (
                "label_constraints",
                Box::new(|c| {
                    c.label_constraints.has_max_width = !c.label_constraints.has_max_width
                }),
            ),
            ("label_style", Box::new(|c| c.label_style.font_size = 22.0)),
        ];
        for (field, mutate) in conn_mutations {
            let mut m = bound_conn.clone();
            mutate(&mut m);
            assert!(
                cached_bound
                    .connector(&m, bound_el.seed, moved_ends)
                    .is_none(),
                "SurfaceConnector.{field} change must invalidate cache"
            );
        }

        // -0.0 == +0.0 on bound port ratio hits; NaN == NaN misses.
        let mut neg_zero_port = bound_conn.clone();
        neg_zero_port.target.position = Some([-0.0, 0.5]);
        assert!(
            cached_bound
                .connector(&neg_zero_port, bound_el.seed, moved_ends)
                .is_some()
        );
        let mut nan_el = bound_el.clone();
        if let SurfaceElementKind::Connector(c) = &mut nan_el.kind {
            c.label_xywh = Some([50.0, 40.0, f64::NAN, 24.0]);
        }
        let SurfaceElementKind::Connector(nan_conn) = &nan_el.kind else {
            unreachable!()
        };
        let cached_nan = CachedItem::new(dummy_item("c-bound"), &nan_el, region, Some(old_ends));
        assert!(
            cached_nan
                .connector(nan_conn, nan_el.seed, moved_ends)
                .is_none()
        );

        // Free connector: both id.is_none() ignores stored position when translating by same delta.
        let free_el = SurfaceElement::from_properties(
            "c-free".into(),
            json!({
                "type": "connector",
                "mode": 0,
                "source": {"position": [10.0, 20.0]},
                "target": {"position": [110.0, 60.0]}
            }),
            rich_text(""),
        );
        let SurfaceElementKind::Connector(free_conn) = &free_el.kind else {
            unreachable!()
        };
        let free_old = [Endpoint::Free([10., 20.]), Endpoint::Free([110., 60.])];
        let free_new = [Endpoint::Free([25., 35.]), Endpoint::Free([125., 75.])];
        let cached_free = CachedItem::new(dummy_item("c-free"), &free_el, region, Some(free_old));
        let mut free_moved = free_conn.clone();
        free_moved.source.position = Some([25.0, 35.0]);
        free_moved.target.position = Some([125.0, 75.0]);
        assert_eq!(
            cached_free
                .connector(&free_moved, free_el.seed, free_new)
                .map(|(d, _)| d),
            Some(P(15., 15.))
        );
    }

    #[test]
    fn same_rev_element_rejects_resize_rotate_and_rotated_translation() {
        use serde_json::json;

        let shape_el = SurfaceElement::from_properties(
            "s-rot".into(),
            json!({"type": "shape", "xywh": [10, 20, 100, 60]}),
            rich_text("box"),
        );
        let base = WorldBounds {
            xywh: [10., 20., 100., 60.],
            rotate: 0.,
        };
        let cached = CachedItem::new(dummy_item("s-rot"), &shape_el, base, None);
        assert_eq!(
            cached.same_rev_element(WorldBounds {
                xywh: [35., 45., 100., 60.],
                rotate: 0.,
            }),
            Some(P(25., 25.))
        );
        // Resize must miss so wrapping and paths rebuild.
        assert_eq!(
            cached.same_rev_element(WorldBounds {
                xywh: [10., 20., 140., 60.],
                rotate: 0.,
            }),
            None
        );
        // Rotate must miss.
        assert_eq!(
            cached.same_rev_element(WorldBounds {
                xywh: [10., 20., 100., 60.],
                rotate: 15.,
            }),
            None
        );
        // Translating an already rotated element must miss.
        let mut rotated_el = shape_el.clone();
        rotated_el.rotate = 25.;
        let rotated_base = WorldBounds {
            xywh: [10., 20., 100., 60.],
            rotate: 25.,
        };
        let cached_rot = CachedItem::new(dummy_item("s-rot"), &rotated_el, rotated_base, None);
        assert_eq!(cached_rot.same_rev_element(rotated_base), Some(P(0., 0.)));
        assert_eq!(
            cached_rot.same_rev_element(WorldBounds {
                xywh: [20., 30., 100., 60.],
                rotate: 25.,
            }),
            None
        );
    }
}

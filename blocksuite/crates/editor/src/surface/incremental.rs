use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, rc::Rc};

use crate::edgeless::LiveGeomOverride;
use blocksuite_playground_doc::read::{
    ConnectorEndpoint, ConnectorMode, ShapeType, SurfaceConnector, SurfaceElement,
    SurfaceElementKind,
};
use ui::{
    Bounds, Hsla, Path, PathBuilder, Pixels, ScaledPixels, TransformationMatrix, Window, point, px,
};

use super::{
    Contour, Edge, P, WorldBounds, connector, extent,
    mindmap::{Branch, MindmapTopology},
    paint::{Item, resolve},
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
        if self.reference.kind == element.kind {
            return Some(delta);
        }
        if delta == P::default() {
            return None;
        }
        let mut kind = element.kind.clone();
        match (&self.reference.kind, &mut kind) {
            (SurfaceElementKind::Shape(old), SurfaceElementKind::Shape(new)) => {
                new.xywh = old.xywh;
            }
            (SurfaceElementKind::Text(old), SurfaceElementKind::Text(new)) => {
                new.xywh = old.xywh;
            }
            (SurfaceElementKind::Brush(old), SurfaceElementKind::Brush(new))
            | (SurfaceElementKind::Highlighter(old), SurfaceElementKind::Highlighter(new)) => {
                new.xywh = old.xywh;
            }
            _ => return None,
        }
        (self.reference.kind == kind).then_some(delta)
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
        if connector != old {
            if delta == P::default() {
                return None;
            }
            let mut translated = connector.clone();
            for (endpoint, previous) in [
                (&mut translated.source, &old.source),
                (&mut translated.target, &old.target),
            ] {
                if endpoint.id.is_none() && previous.id.is_none() {
                    endpoint.position = previous.position;
                }
            }
            // Rendering uses the route for the label origin and only reads its stored size.
            if let (Some([x, y, ..]), Some([_, _, w, h])) = (old.label_xywh, connector.label_xywh) {
                translated.label_xywh = Some([x, y, w, h]);
            }
            if translated != *old {
                return None;
            }
        }
        if connector.mode == ConnectorMode::Orthogonal
            && delta != P::default()
            && (!(a.on_integer_grid(&connector.source)
                && b.on_integer_grid(&connector.target)
                && old_a.on_integer_grid(&old.source)
                && old_b.on_integer_grid(&old.target))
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
        for (x, y) in &mut item.polyline {
            *x = (f64::from(*x) + delta.0) as f32;
            *y = (f64::from(*y) + delta.1) as f32;
        }
        Rc::new(Self {
            item: Rc::new(item),
            reference: Rc::clone(&self.reference),
            translation: delta,
        })
    }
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
        bounds: &BTreeMap<String, WorldBounds>,
        shapes: &BTreeMap<&str, ShapeType>,
    ) -> Self {
        match endpoint.id.as_deref() {
            Some(id) => bounds.get(id).map_or(Self::Missing, |b| {
                Self::Bound(*b, shapes.get(id).copied().unwrap_or(ShapeType::Rect))
            }),
            None => endpoint.position.map_or(Self::Missing, Self::Free),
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

#[cfg(test)]
pub(super) fn patch_element(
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
        bounds: &BTreeMap<String, WorldBounds>,
        shapes: &BTreeMap<&str, ShapeType>,
        theme: crate::PlaygroundTheme,
        previous: Option<&Self>,
    ) -> Self {
        let previous = previous.filter(|old| Rc::ptr_eq(&old.topology, topology));
        let mut edges = vec![None; topology.edge_count()];
        let endpoint = |id: &str| {
            Some((
                *bounds.get(id)?,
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

    pub fn paint(&self, viewport: Option<Bounds<Pixels>>, window: &mut Window) {
        for edge in self.edges.iter().flatten() {
            let mut path = edge.path.borrow_mut();
            // Curve flattening can put the drawn stroke up to its 0.1 px tolerance outside the
            // exact bounds, so the cull test keeps a pixel of margin.
            if viewport.is_some_and(|view| !edge.bounds.dilate(px(1.)).intersects(&view)) {
                path.take();
                continue;
            }
            if path.is_none() {
                let mut builder = PathBuilder::stroke(px(edge.width as f32));
                edge.contour.emit(&mut builder);
                *path = builder
                    .build()
                    .ok()
                    .filter(|path| !path.vertices.is_empty());
            }
            if let Some(path) = path.as_ref() {
                window.paint_path(path, edge.color);
            }
        }
    }
}

impl MindmapEdge {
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

/// Returns the exact bounds of the open stroke that `PathBuilder::stroke` draws: butt caps and
/// miter joins. Selection and export use these bounds, as they use the tessellated bounds of
/// other items. Curve control points are not on the stroke.
fn stroke_bounds(contour: &Contour, width: f64) -> WorldBounds {
    const MITER_LIMIT: f64 = 4.;
    let half = width * 0.5;
    let (mut min, mut max) = (contour.start, contour.start);
    let mut include = |P(x, y): P| {
        min = P(min.0.min(x), min.1.min(y));
        max = P(max.0.max(x), max.1.max(y));
    };
    let mut from = contour.start;
    let mut incoming: Option<P> = None;
    for &edge in &contour.edges {
        let [a, b, end] = match edge {
            Edge::Line(end) => [from, end, end],
            Edge::Quad(control, end) => {
                [from.lerp(control, 2. / 3.), end.lerp(control, 2. / 3.), end]
            }
            Edge::Cubic(a, b, end) => [a, b, end],
        };
        let points = [from, a, b, end];
        let direction = |pairs: [(usize, usize); 3]| {
            pairs
                .into_iter()
                .map(|(i, j)| points[j].sub(points[i]))
                .find(|v| v.length() > 1e-9)
        };
        let Some(start_tangent) = direction([(0, 1), (0, 2), (0, 3)]).map(P::unit) else {
            include(end);
            from = end;
            continue;
        };
        let end_tangent = direction([(2, 3), (1, 3), (0, 3)]).map_or(start_tangent, P::unit);
        // Butt caps and segment ends span the normal at each end.
        for (p, tangent) in [(from, start_tangent), (end, end_tangent)] {
            let normal = P(-tangent.1, tangent.0).scale(half);
            include(p.add(normal));
            include(p.sub(normal));
        }
        // The outer miter tip, when the join stays within the miter limit.
        if let Some(previous) = incoming {
            let cos_half = ((1. + previous.0 * start_tangent.0 + previous.1 * start_tangent.1)
                * 0.5)
                .max(0.)
                .sqrt();
            let bisector = previous.sub(start_tangent);
            if bisector.length() > 1e-9 && cos_half * MITER_LIMIT >= 1. {
                include(from.add(bisector.unit().scale(half / cos_half)));
            }
        }
        // Inside a curve, the stroke reaches its extreme where the tangent is parallel to an axis,
        // one half width along the normal.
        let axes = if matches!(edge, Edge::Line(_)) { 0 } else { 2 };
        let [v0, v1, v2] = [a.sub(from), b.sub(a), end.sub(b)];
        for axis in 0..axes {
            let coord = |p: P| if axis == 0 { p.0 } else { p.1 };
            let [p0, p1, p2, p3] = points.map(coord);
            let (d0, d1, d2) = (p1 - p0, p2 - p1, p3 - p2);
            let (qa, qb, qc) = (d0 - 2. * d1 + d2, 2. * (d1 - d0), d0);
            let roots = if qa.abs() < 1e-12 {
                [(qb.abs() > 1e-12).then(|| -qc / qb), None]
            } else {
                let disc = qb * qb - 4. * qa * qc;
                if disc < 0. {
                    [None, None]
                } else {
                    let root = disc.sqrt();
                    [
                        Some((-qb - root) / (2. * qa)),
                        Some((-qb + root) / (2. * qa)),
                    ]
                }
            };
            for t in roots.into_iter().flatten().filter(|t| *t > 0. && *t < 1.) {
                let p = super::connector::cubic(from, a, b, end, t);
                let s = 1. - t;
                let velocity = v0
                    .scale(s * s)
                    .add(v1.scale(2. * s * t))
                    .add(v2.scale(t * t));
                // At a cusp the curve turns back along its acceleration, and the stroke spans
                // only the normal of that direction.
                let scale = v0.length() + v1.length() + v2.length();
                let tangent = if velocity.length() > 1e-9 * scale {
                    velocity
                } else {
                    v1.sub(v0).scale(s).add(v2.sub(v1).scale(t))
                };
                let normal = P(-tangent.1, tangent.0).unit().scale(half);
                include(p.add(normal));
                include(p.sub(normal));
            }
        }
        incoming = Some(end_tangent);
        from = end;
    }
    extent(&[min, max])
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

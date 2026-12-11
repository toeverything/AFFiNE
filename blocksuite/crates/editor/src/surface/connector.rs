use super::{
    Contour, Edge, P, WorldBounds,
    incremental::{CachedItem, Endpoint, ItemEnv, patch_connector},
    mindmap::WorldBoundsLookup,
    paint::{Item, layout_connector},
    shapes,
};
use blocksuite_playground_doc::read::{
    ConnectorEndpoint, ConnectorMode, EndpointStyle, ShapeType, SurfaceConnector, SurfaceElement,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

pub(super) trait ShapeKindLookup {
    fn shape_type(&self, id: &str) -> Option<ShapeType>;
}

impl ShapeKindLookup for BTreeMap<&str, ShapeType> {
    #[inline]
    fn shape_type(&self, id: &str) -> Option<ShapeType> {
        self.get(id).copied()
    }
}

impl ShapeKindLookup for HashMap<Rc<str>, ShapeType> {
    #[inline]
    fn shape_type(&self, id: &str) -> Option<ShapeType> {
        self.get(id).copied()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Port {
    pub p: P,
    pub normal: P,
    pub bound: Option<WorldBounds>,
}
#[derive(Clone, Copy)]
struct Target {
    bounds: WorldBounds,
    kind: ShapeType,
}
const CARDINAL: [P; 4] = [P(0.5, 0.), P(0.5, 1.), P(0., 0.5), P(1., 0.5)];
impl Target {
    fn from_item(item: &crate::edgeless::SpatialItemInfo) -> Self {
        Self {
            bounds: WorldBounds {
                xywh: [item.rect.x, item.rect.y, item.rect.w, item.rect.h].map(f64::from),
                rotate: f64::from(item.rotate_deg),
            },
            kind: item.shape_type.unwrap_or(ShapeType::Rect),
        }
    }

    fn cardinal_ports(self) -> [Port; 4] {
        CARDINAL.map(|relative| self.port(relative, true))
    }

    fn vertices(self) -> Vec<P> {
        let points: &[P] = match self.kind {
            ShapeType::Rect => &[P(0., 0.), P(1., 0.), P(1., 1.), P(0., 1.)],
            ShapeType::Triangle => &[P(0., 1.), P(0.5, 0.), P(1., 1.)],
            ShapeType::Diamond => &[P(0., 0.5), P(0.5, 0.), P(1., 0.5), P(0.5, 1.)],
            ShapeType::Ellipse => &[
                P(0., 0.),
                P(0.5, 0.),
                P(1., 0.),
                P(1., 0.5),
                P(1., 1.),
                P(0.5, 1.),
                P(0., 1.),
                P(0., 0.5),
            ],
        };
        points.iter().map(|p| self.bounds.at(p.0, p.1)).collect()
    }
    fn port(self, relative: P, ray: bool) -> Port {
        let b = self.bounds;
        // Cardinal center rays intersect the sloping triangle sides halfway to the box edge.
        let u = if ray && self.kind == ShapeType::Triangle && relative.1 == 0.5 {
            P(0.25 + relative.0 * 0.5, 0.5)
        } else {
            relative
        };
        let p = b.at(u.0, u.1);
        let center = b.at(0.5, 0.5);
        let normal = if !ray && CARDINAL.contains(&relative) {
            relative.sub(P(0.5, 0.5)).scale(2.).rotate(b.rotate)
        } else if ray && self.kind == ShapeType::Ellipse {
            let [_, _, w, h] = b.xywh;
            let d = p.sub(center);
            P(d.0 / (w / 2.).powi(4), d.1 / (h / 2.).powi(4)).unit()
        } else {
            let vertices = self.vertices();
            let tangent = vertices
                .iter()
                .zip(vertices.iter().cycle().skip(1))
                .find_map(|(&a, &z)| {
                    let v = p.sub(a);
                    let w = p.sub(z);
                    let on_edge =
                        (v.0 * w.1 - v.1 * w.0).abs() < 0.01 && v.0 * w.0 + v.1 * w.1 <= 1e-9;
                    let ellipse = self.kind == ShapeType::Ellipse
                        && super::extent(&[a, z, center]).contains(p, -1e-10);
                    (on_edge || ellipse).then(|| z.sub(a).unit())
                })
                .unwrap_or(if self.kind == ShapeType::Ellipse {
                    P(0., 0.5)
                } else {
                    P::default()
                });
            P(tangent.1, -tangent.0)
        };
        Port {
            p,
            normal,
            bound: Some(b.aabb()),
        }
    }
    fn nearest(self, other: P) -> Port {
        self.cardinal_ports()
            .into_iter()
            .min_by(|a, b| a.p.sub(other).length().total_cmp(&b.p.sub(other).length()))
            .unwrap_or_else(|| self.port(CARDINAL[0], true))
    }
}
fn endpoints(
    c: &SurfaceConnector,
    start: Option<Target>,
    end: Option<Target>,
) -> Option<(Port, Port)> {
    let pinned = |e: &ConnectorEndpoint, t: Option<Target>| {
        let [x, y] = e.position?;
        if let Some(t) = t {
            Some(t.port(P(x, y), false))
        } else if e.id.is_none() {
            Some(Port {
                p: P(x, y),
                normal: P::default(),
                bound: None,
            })
        } else {
            None
        }
    };
    match (pinned(&c.source, start), pinned(&c.target, end)) {
        (Some(a), Some(b)) => Some((a, b)),
        (None, Some(b)) => Some((start?.nearest(b.p), b)),
        (Some(a), None) => Some((a, end?.nearest(a.p))),
        (None, None) => {
            let (s, t) = (start?, end?);
            if c.mode != ConnectorMode::Orthogonal {
                return Some((
                    s.nearest(t.bounds.at(0.5, 0.5)),
                    t.nearest(s.bounds.at(0.5, 0.5)),
                ));
            }
            let mut best = None;
            let mut distance = f64::INFINITY;
            for a in s.cardinal_ports() {
                for b in t.cardinal_ports() {
                    let d = a.p.sub(b.p).length();
                    if d + 0.1 < distance {
                        best = Some((a, b));
                        distance = d;
                    }
                }
            }
            best
        }
    }
}
pub(super) struct Route {
    pub contour: Contour,
    pub samples: Vec<P>,
}
impl Route {
    pub(super) fn point_at_distance(&self, mode: ConnectorMode, t: f64) -> P {
        match mode {
            ConnectorMode::Straight => self.contour.start.lerp(
                self.samples.last().copied().unwrap_or(self.contour.start),
                t,
            ),
            ConnectorMode::Orthogonal => along(&self.samples, t),
            ConnectorMode::Curve => {
                let a = self.contour.start;
                let (b, c, d) = match self.contour.edges[..] {
                    [Edge::Cubic(b, c, d)] => (b, c, d),
                    _ => {
                        let d = self.samples.last().copied().unwrap_or(a);
                        (a, d, d)
                    }
                };
                cubic(a, b, c, d, t)
            }
        }
    }

    /// Endpoint and inward-facing tangent for each cap. A stationary Bézier endpoint
    /// inherits the direction between its two controls, as in getBezierTangent.
    pub fn endpoint_directions(&self) -> [(P, P); 2] {
        let start = self.contour.start;
        if let [Edge::Cubic(c, d, end)] = self.contour.edges[..] {
            return [
                (start, if c == start { d } else { c }),
                (end, if d == end { c } else { d }),
            ];
        }
        let n = self.samples.len();
        [
            (start, self.samples[1]),
            (self.samples[n - 1], self.samples[n - 2]),
        ]
    }
}
pub(super) fn cubic(a: P, b: P, c: P, d: P, t: f64) -> P {
    let middle = b.lerp(c, t);
    a.lerp(b, t)
        .lerp(middle, t)
        .lerp(middle.lerp(c.lerp(d, t), t), t)
}

fn curve_controls(a: Port, b: Port) -> (P, P) {
    let delta = b.p.sub(a.p);
    let tangent = |port: &Port, v: P| {
        if port.bound.is_some() {
            let projection = (v.0 * port.normal.0 + v.1 * port.normal.1).abs();
            if port.normal.length() < 1e-8 {
                P(-v.1, v.0).unit().scale(20.)
            } else {
                port.normal
                    .scale((projection / port.normal.length() / 3.).max(100.))
            }
        } else if a.bound.is_none() && b.bound.is_none() {
            if v.0.abs() > v.1.abs() {
                P(v.0 * 2. / 3., 0.)
            } else {
                P(0., v.1 * 2. / 3.)
            }
        } else {
            P::default()
        }
    };
    (
        a.p.add(tangent(&a, delta)),
        b.p.add(tangent(&b, delta.scale(-1.))),
    )
}

pub fn preview_curve_cubic(
    source_id: Option<&str>,
    source_port: Option<[f64; 2]>,
    source_world: (f32, f32),
    target_id: Option<&str>,
    target_port: Option<[f64; 2]>,
    target_world: (f32, f32),
    items: &[crate::edgeless::SpatialItemInfo],
) -> ((f32, f32), (f32, f32), (f32, f32), (f32, f32)) {
    let (a, b) = resolve_preview_ports(
        source_id,
        source_port,
        source_world,
        target_id,
        target_port,
        target_world,
        items,
    );
    let (p, q) = curve_controls(a, b);
    (
        (a.p.0 as f32, a.p.1 as f32),
        (p.0 as f32, p.1 as f32),
        (q.0 as f32, q.1 as f32),
        (b.p.0 as f32, b.p.1 as f32),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preview_connector_polyline(
    mode: ConnectorMode,
    source_id: Option<&str>,
    source_port: Option<[f64; 2]>,
    source_world: (f32, f32),
    target_id: Option<&str>,
    target_port: Option<[f64; 2]>,
    target_world: (f32, f32),
    items: &[crate::edgeless::SpatialItemInfo],
) -> Vec<(f32, f32)> {
    let (a, b) = resolve_preview_ports(
        source_id,
        source_port,
        source_world,
        target_id,
        target_port,
        target_world,
        items,
    );
    match mode {
        ConnectorMode::Straight => vec![(a.p.0 as f32, a.p.1 as f32), (b.p.0 as f32, b.p.1 as f32)],
        ConnectorMode::Orthogonal => super::orthogonal::path(a, b)
            .into_iter()
            .map(|p| (p.0 as f32, p.1 as f32))
            .collect(),
        ConnectorMode::Curve => {
            let (p, q) = curve_controls(a, b);
            (0..=32)
                .map(|i| {
                    let pt = cubic(a.p, p, q, b.p, i as f64 / 32.0);
                    (pt.0 as f32, pt.1 as f32)
                })
                .collect()
        }
    }
}

fn resolve_preview_ports(
    source_id: Option<&str>,
    source_port: Option<[f64; 2]>,
    source_world: (f32, f32),
    target_id: Option<&str>,
    target_port: Option<[f64; 2]>,
    target_world: (f32, f32),
    items: &[crate::edgeless::SpatialItemInfo],
) -> (Port, Port) {
    let resolve_port = |id: Option<&str>,
                        port: Option<[f64; 2]>,
                        fallback: (f32, f32),
                        other: (f32, f32)|
     -> Port {
        if let Some(id) = id
            && let Some(item) = items.iter().find(|i| i.id == id)
        {
            let target = Target::from_item(item);
            if let Some([rx, ry]) = port {
                return target.port(P(rx, ry), false);
            }
            return target.nearest(P(f64::from(other.0), f64::from(other.1)));
        }
        Port {
            p: P(f64::from(fallback.0), f64::from(fallback.1)),
            normal: P::default(),
            bound: None,
        }
    };
    (
        resolve_port(source_id, source_port, source_world, target_world),
        resolve_port(target_id, target_port, target_world, source_world),
    )
}

const SNAP_STEP: f64 = std::f64::consts::PI / 12.0;

fn diagonal_offset(direction: P) -> f64 {
    if (direction.0.abs() - direction.1.abs()).abs() < 1e-6 {
        0.05 * direction.0.signum()
    } else {
        0.0
    }
}

fn floating_snap(anchors: [P; 4], point: P) -> P {
    let mut closest = point;
    let mut error = f64::INFINITY;

    // Keep each candidate in its starting port's nearest-anchor region.
    for anchor in anchors {
        let radius = point.sub(anchor).length();
        for step in 0..24 {
            let (sin, cos) = (f64::from(step) * SNAP_STEP).sin_cos();
            let dir = P(cos, sin);
            let tie = diagonal_offset(dir);
            let mut reach = f64::INFINITY;
            for other in anchors {
                let delta = other.sub(anchor);
                let toward = dir.0 * delta.0 + dir.1 * delta.1;
                if toward > 0.0 {
                    let bisector = (delta.0 * delta.0 + delta.1 * delta.1 - 2.0 * tie * delta.0)
                        / (2.0 * toward);
                    reach = reach.min(bisector);
                }
            }
            let distance = radius.min(reach - 0.1);
            if distance < 0.0 {
                continue;
            }
            let snapped = anchor.add(dir.scale(distance)).add(P(tie, 0.0));
            let anchor_distance = snapped.sub(anchor).length();
            if anchors
                .iter()
                .any(|other| *other != anchor && snapped.sub(*other).length() <= anchor_distance)
            {
                continue;
            }
            let candidate_error = snapped.sub(point).length();
            if candidate_error < error {
                closest = snapped;
                error = candidate_error;
            }
        }
    }
    closest
}

/// Snap the free end to a 15-degree step around a fixed point or the nearest port of its binding.
pub fn snap_connector_endpoint(
    origin: (f32, f32),
    pointer: (f32, f32),
    floating: Option<&crate::edgeless::SpatialItemInfo>,
) -> (f32, f32) {
    let point = P(f64::from(pointer.0), f64::from(pointer.1));
    let snapped = if let Some(item) = floating {
        let anchors = Target::from_item(item).cardinal_ports().map(|port| port.p);
        floating_snap(anchors, point)
    } else {
        let anchor = P(f64::from(origin.0), f64::from(origin.1));
        let delta = point.sub(anchor);
        let length = delta.length();
        if length == 0.0 {
            return origin;
        }
        let (sin, cos) = ((delta.1.atan2(delta.0) / SNAP_STEP).round() * SNAP_STEP).sin_cos();
        let direction = P(cos, sin);
        anchor
            .add(direction.scale(length))
            .add(P(diagonal_offset(direction), 0.0))
    };
    (snapped.0 as f32, snapped.1 as f32)
}

pub(super) fn layout_connector_item(
    env: &ItemEnv<'_>,
    e: &SurfaceElement,
    connector: &SurfaceConnector,
    geom: Option<&crate::edgeless::LiveGeomOverride>,
    bounds: &impl WorldBoundsLookup,
    old_entry: Option<&Rc<CachedItem>>,
    id: impl FnOnce() -> Rc<str>,
) -> Option<(Rc<Item>, Option<Rc<CachedItem>>, WorldBounds)> {
    let endpoints = [
        Endpoint::resolve(&connector.source, geom, bounds, env.shapes),
        Endpoint::resolve(&connector.target, geom, bounds, env.shapes),
    ];
    let hit = old_entry.and_then(|old| {
        if env.same_rev {
            old.same_rev_connector(connector, endpoints)
        } else {
            old.connector(connector, e.seed, endpoints)
        }
    });
    if let (Some((delta, region)), Some(old)) = (hit, old_entry) {
        let placed = old.placed(delta, region);
        return Some((Rc::clone(&placed.item), Some(placed), region));
    }
    let c = geom.map_or(Cow::Borrowed(connector), |g| patch_connector(connector, g));
    let route = route(&c, bounds, env.shapes)?;
    let region = super::extent(&route.samples).expand((c.stroke_width * 0.5).max(0.5));
    let mut item = Item::empty(id(), e, region);
    item.polyline = route
        .samples
        .iter()
        .map(|p| (p.0 as f32, p.1 as f32))
        .collect();
    item.stroke_width = c.stroke_width as f32;
    layout_connector(&mut item, &c, &route, e.seed, env.theme, env.window);
    let item = Rc::new(item);
    let entry = (env.record_cache && geom.is_none()).then(|| {
        Rc::new(CachedItem::new(
            Rc::clone(&item),
            e,
            region,
            Some(endpoints),
        ))
    });
    Some((item, entry, region))
}

pub(super) fn route(
    c: &SurfaceConnector,
    bounds: &impl WorldBoundsLookup,
    kinds: &impl ShapeKindLookup,
) -> Option<Route> {
    let target = |ep: &ConnectorEndpoint| {
        ep.id.as_deref().and_then(|id| {
            Some(Target {
                bounds: bounds.get_bounds(id)?,
                kind: kinds.shape_type(id).unwrap_or(ShapeType::Rect),
            })
        })
    };
    let (sa, ea) = (target(&c.source), target(&c.target));
    let (a, b) = endpoints(c, sa, ea)?;
    route_ports(c.mode, a, b, true)
}

pub(super) fn mindmap_route(
    mode: ConnectorMode,
    source: (WorldBounds, ShapeType, P),
    target: Option<(WorldBounds, ShapeType)>,
    position: P,
) -> Option<Route> {
    let (bounds, kind, port) = source;
    let a = Target { bounds, kind }.port(port, false);
    let b = target.map_or(
        Port {
            p: position,
            normal: P::default(),
            bound: None,
        },
        |(bounds, kind)| Target { bounds, kind }.port(position, false),
    );
    route_ports(mode, a, b, false)
}

pub(crate) fn drag_indicator_path(
    mode: ConnectorMode,
    parent: WorldBounds,
    target: WorldBounds,
    left: bool,
    zoom: f32,
    project: impl Fn(f32, f32) -> ui::Point<ui::Pixels>,
) -> Option<ui::Path<ui::Pixels>> {
    use blocksuite_playground_doc::read::ShapeType::Rect;

    let start = if left { 0.0 } else { 1.0 };
    let route = mindmap_route(
        mode,
        (parent, Rect, P(start, 0.5)),
        Some((target, Rect)),
        P(1.0 - start, 0.5),
    )?;
    let mut stroke = ui::PathBuilder::stroke(ui::px(3.0 * zoom));
    route
        .contour
        .mapped(|p| {
            let point = project(p.0 as f32, p.1 as f32);
            P(f32::from(point.x).into(), f32::from(point.y).into())
        })
        .emit(&mut stroke);
    stroke.build().ok()
}

fn route_ports(mode: ConnectorMode, a: Port, b: Port, sample_curve: bool) -> Option<Route> {
    if mode == ConnectorMode::Curve {
        let (p, q) = curve_controls(a, b);
        let samples = if sample_curve {
            (0..=64)
                .map(|i| cubic(a.p, p, q, b.p, i as f64 / 64.))
                .collect()
        } else {
            Vec::new()
        };
        return Some(Route {
            contour: Contour {
                start: a.p,
                edges: vec![Edge::Cubic(p, q, b.p)],
                closed: false,
            },
            samples,
        });
    }
    let samples = if mode == ConnectorMode::Straight {
        vec![a.p, b.p]
    } else {
        super::orthogonal::path(a, b)
    };
    if samples.len() < 2 {
        return None;
    }
    Some(Route {
        contour: Contour::polygon(&samples, false),
        samples,
    })
}
pub(super) fn along(points: &[P], fraction: f64) -> P {
    let len = |s: &[P]| s[1].sub(s[0]).length();
    let mut dist = points.windows(2).map(len).sum::<f64>() * fraction.clamp(0., 1.);
    for seg in points.windows(2) {
        let l = len(seg);
        if dist <= l && l > 0. {
            return seg[0].lerp(seg[1], dist / l);
        }
        dist -= l;
    }
    points.last().copied().unwrap_or_default()
}
pub(super) fn head(
    style: EndpointStyle,
    tip: P,
    prev: P,
    width: f64,
    rough: bool,
) -> Option<Contour> {
    let axis = prev.sub(tip).unit();
    let wings = |size, angle: f64| {
        [
            tip.add(axis.rotate(angle).scale(size)),
            tip,
            tip.add(axis.rotate(-angle).scale(size)),
        ]
    };
    Some(match style {
        EndpointStyle::Arrow => Contour::polygon(&wings(width * 7.5, 45.), false),
        EndpointStyle::Triangle => Contour::polygon(&wings(width * 7.5, 30.), true),
        EndpointStyle::Diamond => {
            let [a, tip, b] = wings(width * 5., 45.);
            Contour::polygon(
                &[a, tip, b, tip.add(axis.scale(width * 5. * 2_f64.sqrt()))],
                true,
            )
        }
        EndpointStyle::Circle => {
            let base = width * 2.5;
            let center = tip.add(axis.scale(base));
            let r = if rough { (base + 2.) / 2. } else { base };
            shapes::rounded(2. * r, 2. * r, r, r).mapped(|p| p.add(center).sub(P(r, r)))
        }
        EndpointStyle::None => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::{RichText, SurfaceElement, SurfaceElementKind};
    use serde_json::json;

    #[test]
    fn floating_endpoint_keeps_angle_steps_after_resolving_the_nearest_rotated_port() {
        for kind in [ShapeType::Rect, ShapeType::Triangle, ShapeType::Ellipse] {
            let target = Target {
                bounds: WorldBounds {
                    xywh: [60.0, -20.0, 115.0, 88.0],
                    rotate: 26.0,
                },
                kind,
            };
            let anchors = target.cardinal_ports().map(|port| port.p);
            for point in [P(40.0, -120.0), P(220.0, 79.0), P(140.0, 160.0)] {
                let snapped = floating_snap(anchors, point);
                assert_ne!(snapped, point);
                let delta = snapped.sub(target.nearest(snapped).p);
                let angle = delta.1.atan2(delta.0) / SNAP_STEP;
                assert!((angle - angle.round()).abs() < 0.004, "{kind:?} {point:?}");
            }
        }
    }

    #[test]
    fn orthogonal_graph_uses_only_endpoint_bounds() {
        let rect = |xywh| WorldBounds { xywh, rotate: 0. };
        let mut bounds = BTreeMap::from([
            ("from".into(), rect([0., 0., 80., 100.])),
            ("to".into(), rect([200., 100., 80., 100.])),
        ]);
        let e = SurfaceElement::from_properties(
            "line".into(),
            json!({"type":"connector","mode":1,"source":{"id":"from","position":[1.,0.5]},"target":{"id":"to","position":[0.,0.5]}}),
            RichText::default(),
        );
        let SurfaceElementKind::Connector(c) = e.kind else {
            unreachable!()
        };
        let kinds = BTreeMap::new();
        let expected = route(&c, &bounds, &kinds).unwrap().samples;
        assert!(expected.len() >= 3);
        bounds.insert("other".into(), rect([90., 0., 100., 180.]));
        let run = || route(&c, &bounds, &kinds).unwrap();
        assert_eq!(run().samples, expected);
        let target = |id: &str| {
            Some(Target {
                bounds: bounds[id],
                kind: ShapeType::Rect,
            })
        };
        let (a, b) = endpoints(&c, target("from"), target("to")).unwrap();
        let (path, nodes) = super::super::orthogonal::path_with_node_count(a, b);
        assert_eq!(path, expected);
        assert!((1..=64).contains(&nodes), "{nodes} graph nodes");
    }

    #[test]
    fn labels_follow_the_bezier_parameter_for_curve_and_linear_for_straight() {
        for (mode, end, expected) in [(2, [180, 60], P(61.875, 9.375)), (0, [100, 0], P(25., 0.))] {
            let e = SurfaceElement::from_properties(
                "line".into(),
                json!({"type":"connector","mode":mode,"source":{"position":[0,0]},"target":{"position":end}}),
                RichText::default(),
            );
            let SurfaceElementKind::Connector(c) = e.kind else {
                unreachable!()
            };
            let route = route(&c, &BTreeMap::new(), &BTreeMap::new()).unwrap();
            assert_eq!(route.point_at_distance(c.mode, 0.25), expected);
        }
    }

    #[test]
    fn dangling_bound_endpoint_is_skipped_instead_of_routing_to_origin() {
        let mut bounds = BTreeMap::new();
        bounds.insert(
            "frame-1".into(),
            WorldBounds {
                xywh: [400., 200., 200., 160.],
                rotate: 0.,
            },
        );
        let e = SurfaceElement::from_properties(
            "conn-dangling".into(),
            json!({
                "type": "connector",
                "mode": 2,
                "source": { "id": "missing-embed", "position": [1.0, 0.5] },
                "target": { "id": "frame-1", "position": [0.0, 0.5] }
            }),
            RichText::default(),
        );
        let SurfaceElementKind::Connector(c) = e.kind else {
            unreachable!()
        };
        assert!(
            route(&c, &bounds, &BTreeMap::new()).is_none(),
            "missing bound target must not interpret normalized [1.0, 0.5] as world pixels"
        );
    }
}

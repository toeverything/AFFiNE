// Stroke geometry ported from framework/global/src/gfx/perfect-freehand
// (MIT, Copyright (c) 2021 Stephen Ruiz Ltd; see its LICENSE).
use super::{
    Contour, Edge, P, WorldBounds,
    mindmap::WorldBoundsLookup,
    paint::{Item, resolve, themed_value},
};
use crate::PlaygroundTheme;
use blocksuite_playground_doc::read::{SurfaceElement, SurfaceElementKind, SurfaceStroke};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{FRAC_PI_2, PI},
    rc::Rc,
};
use ui::Hsla;

#[derive(Clone, Copy)]
struct StrokePoint {
    point: P,
    pressure: f64,
    vector: P,
    distance: f64,
    length: f64,
}

fn stroke_points_with_complete(stroke: &SurfaceStroke, is_complete: bool) -> Vec<StrokePoint> {
    let one_point: [[f64; 3]; 2];
    let two_points: [[f64; 3]; 5];
    let input: &[[f64; 3]] = match stroke.points.as_slice() {
        [] => return vec![],
        &[[x, y, pressure]] => {
            let second = P(x, y).add(P(1., 1.));
            one_point = [[x, y, pressure], [second.0, second.1, pressure]];
            &one_point
        }
        &[[x0, y0, p0], [x1, y1, _]] => {
            let first_p = P(x0, y0);
            let target = P(x1, y1);
            let interp = |i: usize| {
                let pt = first_p.lerp(target, i as f64 / 4.);
                [pt.0, pt.1, 0.5]
            };
            two_points = [[x0, y0, p0], interp(1), interp(2), interp(3), interp(4)];
            &two_points
        }
        points => points,
    };
    let [fx, fy, pressure] = input[0];
    let first = P(fx, fy);
    let mut prev = StrokePoint {
        point: first,
        pressure: if stroke.simulated_pressure || pressure < 0. {
            0.25
        } else {
            pressure
        },
        vector: P(0., 0.),
        distance: 0.,
        length: 0.,
    };
    let mut points = Vec::with_capacity(input.len());
    points.push(prev);
    let mut length = 0.;
    for (i, &[tx, ty, pressure]) in input.iter().enumerate().skip(1) {
        let point = if is_complete && i + 1 == input.len() {
            P(tx, ty)
        } else {
            prev.point.lerp(P(tx, ty), 0.15 + 0.5 * 0.85)
        };
        if point == prev.point {
            continue;
        }
        let backwards = prev.point.sub(point);
        let distance = backwards.length();
        length += distance;
        if i + 1 < input.len() && length < stroke.line_width {
            continue;
        }
        prev = StrokePoint {
            point,
            pressure: if pressure >= 0. { pressure } else { 0.5 },
            vector: backwards.scale(1. / distance),
            distance,
            length,
        };
        points.push(prev);
    }
    if points.len() > 1 {
        points[0].vector = points[1].vector;
    }
    points
}
const FIXED_PI: f64 = PI + 0.0001;
fn per(p: P) -> P {
    P(p.1, -p.0)
}
fn dot(p: P, q: P) -> f64 {
    p.0 * q.0 + p.1 * q.1
}
fn push_arc(
    out: &mut Vec<P>,
    center: P,
    offset: P,
    angle: f64,
    steps: usize,
    include_start: bool,
    include_end: bool,
) {
    let step = 1. / steps as f64;
    let mut t = if include_start { 0. } else { step };
    while t < 1. || (include_end && t == 1.) {
        let (s, c) = (angle * t).sin_cos();
        out.push(center.add(P(offset.0 * c - offset.1 * s, offset.0 * s + offset.1 * c)));
        t += step;
    }
}
pub(super) fn outline_points(stroke: &SurfaceStroke) -> Vec<P> {
    outline_points_with_complete(stroke, true)
}

#[cfg(test)]
pub(super) fn outline_points_incomplete(stroke: &SurfaceStroke) -> Vec<P> {
    outline_points_with_complete(stroke, false)
}

fn outline_points_with_complete(stroke: &SurfaceStroke, is_complete: bool) -> Vec<P> {
    let size = stroke.line_width;
    let points = stroke_points_with_complete(stroke, is_complete);
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return vec![];
    };
    if size <= 0. {
        return vec![];
    }
    let pressure_at = |prev: f64, p: &StrokePoint| {
        if stroke.simulated_pressure {
            let speed = (p.distance / size).min(1.);
            (prev + (1. - speed - prev) * (speed * 0.275)).min(1.)
        } else {
            p.pressure
        }
    };
    let mut previous_pressure = points.iter().take(10).fold(first.pressure, |prev, p| {
        (prev + pressure_at(prev, p)) * 0.5
    });
    let mut previous_vector = first.vector;
    let mut radius = 0.;
    let mut left = Vec::with_capacity(points.len() * 2 + 48);
    let mut right = Vec::with_capacity(points.len());
    let mut pl = first.point;
    let mut pr = pl;
    let mut sharp = false;
    let min_distance = (size * 0.5).powi(2);
    for (i, p) in points.iter().enumerate() {
        if i + 1 < points.len() && last.length - p.length < 3. {
            continue;
        }
        let pressure = pressure_at(previous_pressure, p);
        radius = (size * ((0.5 - 0.6 * (0.5 - pressure)) * FRAC_PI_2).sin()).max(0.01);
        let next = points.get(i + 1).unwrap_or(p);
        let d = if i + 1 == points.len() {
            1.
        } else {
            dot(p.vector, next.vector)
        };
        if (dot(p.vector, previous_vector) < 0. && !sharp) || d < 0. {
            let off = per(previous_vector).scale(radius);
            push_arc(&mut left, p.point, off.scale(-1.), FIXED_PI, 13, true, true);
            push_arc(&mut right, p.point, off, -FIXED_PI, 13, true, true);
            if let Some(&l_last) = left.last() {
                pl = l_last;
            }
            if let Some(&r_last) = right.last() {
                pr = r_last;
            }
            sharp |= d < 0.;
            continue;
        }
        sharp = false;
        if i + 1 == points.len() {
            let off = per(p.vector).scale(radius);
            left.push(p.point.sub(off));
            right.push(p.point.add(off));
            continue;
        }
        let off = per(next.vector.lerp(p.vector, d)).scale(radius);
        let l = p.point.sub(off);
        let r = p.point.add(off);
        if i <= 1 || dot(l.sub(pl), l.sub(pl)) > min_distance {
            left.push(l);
            pl = l;
        }
        if i <= 1 || dot(r.sub(pr), r.sub(pr)) > min_distance {
            right.push(r);
            pr = r;
        }
        previous_pressure = pressure;
        previous_vector = p.vector;
    }
    if points.len() == 1 {
        let mut out = Vec::with_capacity(14);
        push_arc(
            &mut out,
            first.point,
            per(P(-1., -1.)).unit().scale(-radius),
            FIXED_PI * 2.,
            13,
            false,
            true,
        );
        return out;
    }
    let start_offset = right.first().map_or(P(0., 0.), |&r0| r0.sub(first.point));
    push_arc(
        &mut left,
        last.point,
        per(last.vector).scale(-radius),
        FIXED_PI * 3.,
        29,
        false,
        false,
    );
    left.extend(right.into_iter().rev());
    push_arc(
        &mut left,
        first.point,
        start_offset,
        FIXED_PI,
        13,
        false,
        true,
    );
    left
}

// getSvgPathFromStroke serializes M/Q/T coordinates to two decimals. T reflects
// the previous control through the rounded endpoint, as an SVG parser does.
pub(super) fn svg_contour(points: &[P]) -> Option<Contour> {
    if points.len() < 4 {
        return None;
    }
    let rounded = |p: P| P(super::hundredths(p.0), super::hundredths(p.1));
    let start = rounded(points[0]);
    let mut control = rounded(points[1]);
    let mut edges = Vec::with_capacity(points.len().saturating_sub(2));
    for pair in points[1..].windows(2) {
        let end = rounded(pair[0].lerp(pair[1], 0.5));
        edges.push(Edge::Quad(control, end));
        control = end.scale(2.).sub(control);
    }
    Some(Contour {
        start,
        edges,
        closed: true,
    })
}
fn outline_at(stroke: &SurfaceStroke, xywh: [f64; 4], rotate: f64) -> Option<Contour> {
    let [x, y, w, h] = xywh;
    let center = P(w / 2., h / 2.);
    Some(
        svg_contour(&outline_points(stroke))?
            .mapped(|p| p.sub(center).rotate(rotate).add(center).add(P(x, y))),
    )
}

pub(super) fn layout_stroke(
    item: &mut Item,
    stroke: &SurfaceStroke,
    bounds: WorldBounds,
    region: WorldBounds,
    highlight: bool,
    theme: PlaygroundTheme,
) {
    let rotate = region.rotate;
    let half = (stroke.line_width * 0.5).max(0.5);
    item.bounds = bounds.aabb().expand(half).ui();
    let [x, y, w, h] = region.xywh;
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let (sin, cos) = rotate.to_radians().sin_cos();
    item.polyline = stroke
        .points
        .iter()
        .map(|p| {
            let dx = (x + p[0]) - cx;
            let dy = (y + p[1]) - cy;
            (
                (cx + dx * cos - dy * sin) as f32,
                (cy + dx * sin + dy * cos) as f32,
            )
        })
        .collect();
    item.stroke_width = stroke.line_width as f32;
    if let Some(path) = outline_at(stroke, region.xywh, rotate) {
        let color = if highlight {
            let value = themed_value(theme, &stroke.color).trim();
            if value.is_empty() {
                ui::rgba(0x84cfff4d).into()
            } else {
                theme
                    .resolve_color_value(&stroke.color)
                    .unwrap_or_else(Hsla::transparent_black)
            }
        } else {
            resolve(theme, &stroke.color)
        };
        item.fill(&path, color);
    }
}
/// Returns the exact bounds of the open stroke that `PathBuilder::stroke` draws: butt caps and
/// miter joins. Selection and export use these bounds, as they use the tessellated bounds of
/// other items. Curve control points are not on the stroke.
pub(super) fn stroke_bounds(contour: &Contour, width: f64) -> WorldBounds {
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
    super::extent(&[min, max])
}

pub(super) fn collect_group_leaves<'a>(
    children: &'a [String],
    elements: &BTreeMap<&'a str, &'a SurfaceElement>,
) -> Vec<&'a str> {
    let mut stack: Vec<_> = children.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    let mut leaves = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(el) = elements.get(id) {
            if el.hidden {
                continue;
            }
            match &el.kind {
                SurfaceElementKind::Group { children, .. } => {
                    stack.extend(children.iter().map(String::as_str));
                    continue;
                }
                SurfaceElementKind::Mindmap(mm) => {
                    stack.extend(mm.nodes.keys().map(String::as_str));
                    continue;
                }
                _ => {}
            }
        }
        leaves.push(id);
    }
    leaves
}

pub(super) fn union_leaf_bounds(
    leaves: &[Rc<str>],
    bounds: &impl WorldBoundsLookup,
) -> Option<WorldBounds> {
    leaves
        .iter()
        .filter_map(|id| bounds.get_bounds(id.as_ref()))
        .map(|b| b.aabb())
        .reduce(WorldBounds::union)
}

pub(super) fn group_bounds(
    children: &[String],
    elements: &BTreeMap<&str, &SurfaceElement>,
    bounds: &impl WorldBoundsLookup,
) -> Option<WorldBounds> {
    collect_group_leaves(children, elements)
        .into_iter()
        .filter_map(|id| bounds.get_bounds(id))
        .map(|b| b.aabb())
        .reduce(WorldBounds::union)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::RichText;
    use serde_json::json;
    #[test]
    fn nested_groups_skip_cycles_and_hidden_children() {
        let make = |id: &str, props| {
            SurfaceElement::from_properties(id.into(), props, RichText::default())
        };
        let group = make("group", json!({"type":"group","children":{"nested":true}}));
        let nested = make(
            "nested",
            json!({"type":"group","children":{"group":true,"missing":true,"hidden":true,"block":true}}),
        );
        let hidden = make("hidden", json!({"type":"shape","hidden":true}));
        let elements =
            BTreeMap::from([("group", &group), ("nested", &nested), ("hidden", &hidden)]);
        let block = WorldBounds {
            xywh: [7., 9., 12., 16.],
            rotate: 0.,
        };
        let bounds = BTreeMap::from([
            ("block".into(), block),
            ("hidden".into(), block.expand(10.)),
        ]);
        assert_eq!(
            group_bounds(&["group".into()], &elements, &bounds),
            Some(block)
        );
    }

    #[test]
    fn group_bounds_expands_mindmap_nodes_and_sibling_shape() {
        let make = |id: &str, props| {
            SurfaceElement::from_properties(id.into(), props, RichText::default())
        };
        let mindmap = make(
            "mm",
            json!({
                "type": "mindmap",
                "children": {
                    "mm-root": { "index": "a0" },
                    "mm-leaf": { "index": "a1", "parent": "mm-root" }
                }
            }),
        );
        let group = make(
            "grp",
            json!({ "type": "group", "children": { "mm": true, "sh": true } }),
        );
        let elements = BTreeMap::from([("grp", &group), ("mm", &mindmap)]);
        let root_b = WorldBounds {
            xywh: [10., 20., 100., 40.],
            rotate: 0.,
        };
        let leaf_b = WorldBounds {
            xywh: [160., 10., 90., 50.],
            rotate: 0.,
        };
        let shape_b = WorldBounds {
            xywh: [300., 100., 80., 60.],
            rotate: 0.,
        };
        let bounds = BTreeMap::from([
            ("mm-root".into(), root_b),
            ("mm-leaf".into(), leaf_b),
            ("sh".into(), shape_b),
        ]);
        let expected = root_b.union(leaf_b).union(shape_b);
        assert_eq!(
            group_bounds(&["grp".into()], &elements, &bounds),
            Some(expected)
        );
    }

    #[test]
    fn outline_points_handles_empty_single_two_and_reversal_strokes() {
        let make_stroke = |points: Vec<[f64; 3]>, line_width: f64| {
            let e = SurfaceElement::from_properties(
                "st".into(),
                json!({ "type": "brush", "points": points, "lineWidth": line_width }),
                RichText::default(),
            );
            let SurfaceElementKind::Brush(s) = e.kind else {
                panic!()
            };
            s
        };
        assert!(outline_points(&make_stroke(vec![], 4.)).is_empty());
        assert!(outline_points(&make_stroke(vec![[0., 0., 0.5]], 0.)).is_empty());
        for pts in [
            vec![[10., 10., 0.5]],
            vec![[0., 0., 0.5], [40., 0., 0.5]],
            vec![
                [0., 0., 0.5],
                [30., 0., 0.5],
                [60., 0., 0.5],
                [30., 1., 0.5],
                [0., 2., 0.5],
            ],
        ] {
            let outline = outline_points(&make_stroke(pts, 6.));
            assert!(outline.len() >= 4);
            assert!(svg_contour(&outline).is_some());
        }
    }

    #[test]
    fn zero_clone_stroke_layout_matches_legacy_reference_bitwise() {
        fn legacy_stroke_points(stroke: &SurfaceStroke) -> Vec<StrokePoint> {
            let mut input: Vec<_> = stroke
                .points
                .iter()
                .map(|&[x, y, p]| (P(x, y), p))
                .collect();
            let Some(&(first, pressure)) = input.first() else {
                return vec![];
            };
            if let [(first_p, _), (target, _)] = *input.as_slice() {
                input.truncate(1);
                input.extend((1..=4).map(|i| (first_p.lerp(target, i as f64 / 4.), 0.5)));
            } else if input.len() == 1 {
                input.push((first.add(P(1., 1.)), pressure));
            }
            let mut prev = StrokePoint {
                point: first,
                pressure: if stroke.simulated_pressure || pressure < 0. {
                    0.25
                } else {
                    pressure
                },
                vector: P(0., 0.),
                distance: 0.,
                length: 0.,
            };
            let mut points = Vec::with_capacity(input.len());
            points.push(prev);
            let mut length = 0.;
            for (i, &(target, pressure)) in input.iter().enumerate().skip(1) {
                let point = if i + 1 == input.len() {
                    target
                } else {
                    prev.point.lerp(target, 0.15 + 0.5 * 0.85)
                };
                if point == prev.point {
                    continue;
                }
                let backwards = prev.point.sub(point);
                let distance = backwards.length();
                length += distance;
                if i + 1 < input.len() && length < stroke.line_width {
                    continue;
                }
                prev = StrokePoint {
                    point,
                    pressure: if pressure >= 0. { pressure } else { 0.5 },
                    vector: backwards.scale(1. / distance),
                    distance,
                    length,
                };
                points.push(prev);
            }
            if points.len() > 1 {
                points[0].vector = points[1].vector;
            }
            points
        }

        fn legacy_outline_points(stroke: &SurfaceStroke) -> Vec<P> {
            let size = stroke.line_width;
            let points = legacy_stroke_points(stroke);
            let (Some(first), Some(last)) = (points.first(), points.last()) else {
                return vec![];
            };
            if size <= 0. {
                return vec![];
            }
            let pressure_at = |prev: f64, p: &StrokePoint| {
                if stroke.simulated_pressure {
                    let speed = (p.distance / size).min(1.);
                    (prev + (1. - speed - prev) * (speed * 0.275)).min(1.)
                } else {
                    p.pressure
                }
            };
            let mut previous_pressure = points.iter().take(10).fold(first.pressure, |prev, p| {
                (prev + pressure_at(prev, p)) * 0.5
            });
            let mut previous_vector = first.vector;
            let mut radius = 0.;
            let mut left = Vec::with_capacity(points.len() * 2 + 48);
            let mut right = Vec::with_capacity(points.len());
            let mut pl = first.point;
            let mut pr = pl;
            let mut sharp = false;
            let min_distance = (size * 0.5).powi(2);
            for (i, p) in points.iter().enumerate() {
                if i + 1 < points.len() && last.length - p.length < 3. {
                    continue;
                }
                let pressure = pressure_at(previous_pressure, p);
                radius = (size * ((0.5 - 0.6 * (0.5 - pressure)) * FRAC_PI_2).sin()).max(0.01);
                let next = points.get(i + 1).unwrap_or(p);
                let d = if i + 1 == points.len() {
                    1.
                } else {
                    dot(p.vector, next.vector)
                };
                if (dot(p.vector, previous_vector) < 0. && !sharp) || d < 0. {
                    let off = per(previous_vector).scale(radius);
                    push_arc(&mut left, p.point, off.scale(-1.), FIXED_PI, 13, true, true);
                    push_arc(&mut right, p.point, off, -FIXED_PI, 13, true, true);
                    if let Some(&l_last) = left.last() {
                        pl = l_last;
                    }
                    if let Some(&r_last) = right.last() {
                        pr = r_last;
                    }
                    sharp |= d < 0.;
                    continue;
                }
                sharp = false;
                if i + 1 == points.len() {
                    let off = per(p.vector).scale(radius);
                    left.push(p.point.sub(off));
                    right.push(p.point.add(off));
                    continue;
                }
                let off = per(next.vector.lerp(p.vector, d)).scale(radius);
                let l = p.point.sub(off);
                let r = p.point.add(off);
                if i <= 1 || dot(l.sub(pl), l.sub(pl)) > min_distance {
                    left.push(l);
                    pl = l;
                }
                if i <= 1 || dot(r.sub(pr), r.sub(pr)) > min_distance {
                    right.push(r);
                    pr = r;
                }
                previous_pressure = pressure;
                previous_vector = p.vector;
            }
            if points.len() == 1 {
                let mut out = Vec::with_capacity(14);
                push_arc(
                    &mut out,
                    first.point,
                    per(P(-1., -1.)).unit().scale(-radius),
                    FIXED_PI * 2.,
                    13,
                    false,
                    true,
                );
                return out;
            }
            let start_offset = right.first().map_or(P(0., 0.), |&r0| r0.sub(first.point));
            push_arc(
                &mut left,
                last.point,
                per(last.vector).scale(-radius),
                FIXED_PI * 3.,
                29,
                false,
                false,
            );
            left.extend(right.into_iter().rev());
            push_arc(
                &mut left,
                first.point,
                start_offset,
                FIXED_PI,
                13,
                false,
                true,
            );
            left
        }

        fn legacy_outline(stroke: &SurfaceStroke, rotate: f64) -> Option<Contour> {
            let [x, y, w, h] = stroke.xywh;
            let center = P(w / 2., h / 2.);
            Some(
                svg_contour(&legacy_outline_points(stroke))?
                    .mapped(|p| p.sub(center).rotate(rotate).add(center).add(P(x, y))),
            )
        }

        fn legacy_layout_stroke(
            item: &mut Item,
            stroke: &SurfaceStroke,
            bounds: WorldBounds,
            region: WorldBounds,
            highlight: bool,
            theme: PlaygroundTheme,
        ) -> Option<Contour> {
            let rotate = region.rotate;
            let patched;
            let s = if stroke.xywh != region.xywh {
                patched = SurfaceStroke {
                    xywh: region.xywh,
                    ..stroke.clone()
                };
                &patched
            } else {
                stroke
            };
            let half = (s.line_width * 0.5).max(0.5);
            item.bounds = bounds.aabb().expand(half).ui();
            let [x, y, w, h] = s.xywh;
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            let (sin, cos) = rotate.to_radians().sin_cos();
            item.polyline = s
                .points
                .iter()
                .map(|p| {
                    let dx = (x + p[0]) - cx;
                    let dy = (y + p[1]) - cy;
                    (
                        (cx + dx * cos - dy * sin) as f32,
                        (cy + dx * sin + dy * cos) as f32,
                    )
                })
                .collect();
            item.stroke_width = s.line_width as f32;
            let contour = legacy_outline(s, rotate);
            if let Some(ref path) = contour {
                let color = if highlight {
                    let value = themed_value(theme, &s.color).trim();
                    if value.is_empty() {
                        ui::rgba(0x84cfff4d).into()
                    } else {
                        theme
                            .resolve_color_value(&s.color)
                            .unwrap_or_else(Hsla::transparent_black)
                    }
                } else {
                    resolve(theme, &s.color)
                };
                item.fill(path, color);
            }
            contour
        }

        fn assert_p_bits(a: P, b: P, label: &str) {
            assert_eq!(a.0.to_bits(), b.0.to_bits(), "{label} x bits mismatch");
            assert_eq!(a.1.to_bits(), b.1.to_bits(), "{label} y bits mismatch");
        }

        fn assert_contour_bits(a: Option<Contour>, b: Option<Contour>, label: &str) {
            match (a, b) {
                (None, None) => {}
                (Some(ac), Some(bc)) => {
                    assert_eq!(ac.closed, bc.closed, "{label} closed mismatch");
                    assert_p_bits(ac.start, bc.start, label);
                    assert_eq!(
                        ac.edges.len(),
                        bc.edges.len(),
                        "{label} edge count mismatch"
                    );
                    for (i, (ae, be)) in ac.edges.iter().zip(bc.edges.iter()).enumerate() {
                        match (ae, be) {
                            (Edge::Line(ap), Edge::Line(bp)) => {
                                assert_p_bits(*ap, *bp, &format!("{label} line[{i}]"));
                            }
                            (Edge::Quad(ac1, ap), Edge::Quad(bc1, bp)) => {
                                assert_p_bits(*ac1, *bc1, &format!("{label} quad[{i}].ctrl"));
                                assert_p_bits(*ap, *bp, &format!("{label} quad[{i}].end"));
                            }
                            (Edge::Cubic(ac1, ac2, ap), Edge::Cubic(bc1, bc2, bp)) => {
                                assert_p_bits(*ac1, *bc1, &format!("{label} cubic[{i}].c1"));
                                assert_p_bits(*ac2, *bc2, &format!("{label} cubic[{i}].c2"));
                                assert_p_bits(*ap, *bp, &format!("{label} cubic[{i}].end"));
                            }
                            _ => panic!("{label} edge[{i}] variant mismatch"),
                        }
                    }
                }
                _ => panic!("{label} contour Some/None mismatch"),
            }
        }

        let thousand_points: Vec<[f64; 3]> = (0..1000)
            .map(|i| {
                let t = i as f64 * 0.25;
                [
                    t * 2.5,
                    (t * 0.3).sin() * 40. + 50.,
                    0.2 + (i % 7) as f64 * 0.1,
                ]
            })
            .collect();
        let point_cases: &[(&str, Vec<[f64; 3]>)] = &[
            ("empty", vec![]),
            ("one", vec![[10., 10., 0.6]]),
            ("two", vec![[0., 0., 0.4], [40., 20., 0.8]]),
            (
                "multi",
                vec![
                    [0., 0., 0.3],
                    [20., 10., 0.5],
                    [50., 5., 0.7],
                    [80., 30., 0.9],
                ],
            ),
            (
                "duplicate",
                vec![
                    [0., 0., 0.5],
                    [0., 0., 0.5],
                    [30., 0., 0.6],
                    [30., 0., 0.6],
                    [60., 10., 0.7],
                ],
            ),
            (
                "reversal",
                vec![
                    [0., 0., 0.5],
                    [30., 0., 0.5],
                    [60., 0., 0.5],
                    [30., 1., 0.5],
                    [0., 2., 0.5],
                ],
            ),
            (
                "negative_pressure",
                vec![
                    [0., 0., -0.5],
                    [20., 15., -1.0],
                    [45., 30., 0.4],
                    [70., 10., -0.2],
                ],
            ),
            ("thousand", thousand_points),
        ];

        let stroke_xywh = [100., 200., 300., 150.];
        let region_variants = [
            ("same_region", stroke_xywh),
            ("moved_region", [125., 240., 320., 180.]),
        ];
        let theme = PlaygroundTheme::default();

        for (case_name, pts) in point_cases {
            for simulated_pressure in [false, true] {
                let mut el = SurfaceElement::from_properties(
                    "st".into(),
                    json!({
                        "type": "brush",
                        "xywh": format!("[{},{},{},{}]", stroke_xywh[0], stroke_xywh[1], stroke_xywh[2], stroke_xywh[3]),
                        "points": pts,
                        "lineWidth": 6.0,
                        "simulatePressure": simulated_pressure,
                    }),
                    RichText::default(),
                );
                let SurfaceElementKind::Brush(ref mut stroke) = el.kind else {
                    panic!();
                };
                stroke.simulated_pressure = simulated_pressure;
                let stroke = stroke.clone();
                for (region_name, region_xywh) in region_variants {
                    for rotate in [0., 37.] {
                        let bounds = WorldBounds {
                            xywh: region_xywh,
                            rotate,
                        };
                        let region = WorldBounds {
                            xywh: region_xywh,
                            rotate,
                        };
                        let label = format!(
                            "{case_name}/sim={simulated_pressure}/{region_name}/rot={rotate}"
                        );
                        let mut new_item = Item::empty(Rc::from("st"), &el, bounds);
                        let mut ref_item = Item::empty(Rc::from("st"), &el, bounds);
                        layout_stroke(&mut new_item, &stroke, bounds, region, false, theme);
                        let ref_contour = legacy_layout_stroke(
                            &mut ref_item,
                            &stroke,
                            bounds,
                            region,
                            false,
                            theme,
                        );
                        let new_contour = outline_at(&stroke, region.xywh, rotate);
                        assert_contour_bits(new_contour, ref_contour, &label);
                        assert_eq!(
                            new_item.polyline.len(),
                            ref_item.polyline.len(),
                            "{label} polyline len"
                        );
                        for (i, (&(nx, ny), &(rx, ry))) in new_item
                            .polyline
                            .iter()
                            .zip(ref_item.polyline.iter())
                            .enumerate()
                        {
                            assert_eq!(nx.to_bits(), rx.to_bits(), "{label} polyline[{i}].x bits");
                            assert_eq!(ny.to_bits(), ry.to_bits(), "{label} polyline[{i}].y bits");
                        }
                        assert_eq!(new_item.bounds, ref_item.bounds, "{label} bounds");
                        assert_eq!(
                            new_item.stroke_width.to_bits(),
                            ref_item.stroke_width.to_bits(),
                            "{label} stroke_width"
                        );
                        assert_eq!(
                            new_item.paths.len(),
                            ref_item.paths.len(),
                            "{label} paths len"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn outline_points_reaches_final_input_point_without_tail_truncation() {
        let make_stroke = |points: Vec<[f64; 3]>, line_width: f64, simulated_pressure: bool| {
            let e = SurfaceElement::from_properties(
                "st".into(),
                json!({
                    "type": "brush",
                    "points": points,
                    "lineWidth": line_width,
                    "simulatePressure": simulated_pressure,
                }),
                RichText::default(),
            );
            let SurfaceElementKind::Brush(mut s) = e.kind else {
                panic!()
            };
            s.simulated_pressure = simulated_pressure;
            s
        };

        // Fast long-span stroke: incomplete mode stops 42.5% short of the final segment,
        // while shipping `outline_points` extends all the way to the true final point (220, 0).
        let long_span = make_stroke(
            vec![[0., 0., 0.5], [20., 0., 0.5], [220., 0., 0.5]],
            8.0,
            true,
        );
        let incomplete_max_x = outline_points_incomplete(&long_span)
            .iter()
            .map(|p| p.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let complete_max_x = outline_points(&long_span)
            .iter()
            .map(|p| p.0)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            incomplete_max_x < 140.0,
            "incomplete tail should fall ~42.5% short of x=220, got {incomplete_max_x}"
        );
        assert!(
            complete_max_x >= 220.0,
            "complete tail must reach final input point x=220, got {complete_max_x}"
        );

        // Multi-point, 2-point, 1-point, duplicate-tail, short (< line_width), and pressure array.
        let cases: &[(&str, Vec<[f64; 3]>, f64, bool, f64)] = &[
            (
                "multi_pressure",
                vec![[0., 0., 0.2], [30., 10., 0.6], [120., 10., 0.9]],
                6.0,
                false,
                120.0,
            ),
            (
                "two_points",
                vec![[0., 0., 0.4], [100., 0., 0.8]],
                6.0,
                false,
                100.0,
            ),
            ("one_point", vec![[10., 10., 0.6]], 6.0, false, 10.0),
            (
                "duplicate_tail",
                vec![[0., 0., 0.5], [40., 0., 0.5], [40., 0., 0.5]],
                6.0,
                true,
                40.0,
            ),
            (
                "short_under_line_width",
                vec![[0., 0., 0.5], [2., 0., 0.5], [5., 0., 0.5]],
                12.0,
                true,
                5.0,
            ),
            (
                "zero_span_two_points",
                vec![[15., 15., 0.5], [15., 15., 0.5]],
                6.0,
                true,
                15.0,
            ),
        ];
        for (label, pts, width, sim, expected_tail_x) in cases {
            let outline = outline_points(&make_stroke(pts.clone(), *width, *sim));
            assert!(
                outline.len() >= 4,
                "{label}: expected valid outline, got len {}",
                outline.len()
            );
            assert!(
                outline.iter().all(|p| p.0.is_finite() && p.1.is_finite()),
                "{label}: outline contains non-finite coordinates"
            );
            let max_x = outline
                .iter()
                .map(|p| p.0)
                .fold(f64::NEG_INFINITY, f64::max);
            assert!(
                max_x >= *expected_tail_x,
                "{label}: expected outline max_x >= {expected_tail_x}, got {max_x}"
            );
        }
    }
}

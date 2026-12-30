use super::{Contour, Edge, P, shapes};
use blocksuite_playground_doc::read::{ShapeType, StrokeStyle, SurfaceShape};
use ui::PathBuilder;

pub(super) trait RoughSink {
    fn move_to(&mut self, p: P);
    fn cubic_to(&mut self, c1: P, c2: P, end: P);
}

pub(super) struct TranslatedPathSink<F> {
    offset: Option<P>,
    make_builder: F,
    builder: Option<PathBuilder>,
    pending_move: Option<P>,
}

impl<F> TranslatedPathSink<F> {
    pub(super) fn new(offset: Option<P>, make_builder: F) -> Self {
        Self {
            offset,
            make_builder,
            builder: None,
            pending_move: None,
        }
    }

    pub(super) fn into_builder(self) -> Option<PathBuilder> {
        self.builder
    }
}

impl<F: FnMut() -> PathBuilder> RoughSink for TranslatedPathSink<F> {
    fn move_to(&mut self, p: P) {
        // Wait for an edge before the builder starts the subpath.
        self.pending_move = Some(p);
    }

    fn cubic_to(&mut self, c1: P, c2: P, end: P) {
        let translate = |p: P| self.offset.map_or(p, |offset| p.add(offset)).ui();
        let builder = self.builder.get_or_insert_with(&mut self.make_builder);
        if let Some(start) = self.pending_move.take() {
            builder.move_to(translate(start));
        }
        builder.cubic_bezier_to(translate(end), translate(c1), translate(c2));
    }
}

struct NoopSink;

impl RoughSink for NoopSink {
    fn move_to(&mut self, _: P) {}
    fn cubic_to(&mut self, _: P, _: P, _: P) {}
}

struct Random(i32);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(48271) & 0x7fff_ffff;
        f64::from(self.0) / 2_147_483_648.
    }
    fn offset(&mut self, m: f64) -> f64 {
        (self.next() * 2. - 1.) * m
    }
    fn jitter(&mut self, p: P, m: f64) -> P {
        p.add(P(self.offset(m), self.offset(m)))
    }
    fn line(&mut self, sink: &mut impl RoughSink, a: P, z: P, roughness: f64) {
        let v = z.sub(a);
        let len = v.length();
        let gain = if len < 200. {
            1.
        } else if len > 500. {
            0.4
        } else {
            -0.0016668 * len + 1.233334
        };
        let gain = gain * roughness;
        for overlay in [1., 0.5] {
            let divergence = 0.2 + self.next() * 0.2;
            let bow = P(
                self.offset(gain * v.1 / 100.),
                self.offset(-gain * v.0 / 100.),
            );
            let off = (len / 10.).min(2.) * gain * overlay;
            let start = self.jitter(a, off);
            let c = self.jitter(a.add(v.scale(divergence)).add(bow), off);
            let d = self.jitter(a.add(v.scale(2. * divergence)).add(bow), off);
            sink.move_to(start);
            sink.cubic_to(c, d, self.jitter(z, off));
        }
    }
    fn cubic(&mut self, sink: &mut impl RoughSink, a: P, edge: [P; 3], roughness: f64) {
        let [c, d, z] = edge;
        for (i, r) in [2., 2.3].into_iter().enumerate() {
            let start = if i == 0 {
                a
            } else {
                self.jitter(a, 2. * roughness)
            };
            let end = self.jitter(z, r * roughness);
            sink.move_to(start);
            sink.cubic_to(
                self.jitter(c, r * roughness),
                self.jitter(d, r * roughness),
                end,
            );
        }
    }
}
pub(super) fn emit(contour: &Contour, sink: &mut impl RoughSink, seed: i32, roughness: f64) {
    let mut rng = Random(if seed == 0 { 1 } else { seed });
    trace(
        contour,
        sink,
        &mut rng,
        roughness,
        matches!(contour.edges.first(), Some(Edge::Cubic(..))),
    );
}

fn trace(
    contour: &Contour,
    sink: &mut impl RoughSink,
    rng: &mut Random,
    roughness: f64,
    svg: bool,
) {
    if svg {
        sink.move_to(rng.jitter(contour.start, 2. * roughness));
    }
    let mut a = contour.start;
    for &e in &contour.edges {
        a = match e {
            Edge::Quad(c, z) => {
                rng.cubic(
                    sink,
                    a,
                    [a.lerp(c, 2. / 3.), z.lerp(c, 2. / 3.), z],
                    roughness,
                );
                z
            }
            Edge::Line(z) => {
                rng.line(sink, a, z, roughness);
                z
            }
            Edge::Cubic(c, d, z) => {
                rng.cubic(sink, a, [c, d, z], roughness);
                z
            }
        }
    }
    if contour.closed {
        rng.line(sink, a, contour.start, roughness);
    }
}
fn curve(points: &[P], sink: &mut impl RoughSink) {
    sink.move_to(points[1]);
    for p in points.windows(4) {
        sink.cubic_to(
            p[1].add(p[2].sub(p[0]).scale(1. / 6.)),
            p[2].add(p[1].sub(p[3]).scale(1. / 6.)),
            p[2],
        );
    }
}
/// RoughJS curveFitting=1 ellipse. Even the two zero radius offsets consume
/// random samples; keeping those draws preserves the seeded outline.
fn ellipse(w: f64, h: f64, rng: &mut Random, roughness: f64, sink: &mut impl RoughSink) -> Vec<P> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let (rx, ry) = (w * 0.5, h * 0.5);
    let center = P(rx, ry);
    let steps = (9. * (TAU * ((rx * rx + ry * ry) / 2.).sqrt() / 200.).sqrt())
        .max(9.)
        .ceil();
    let increment = TAU / steps.min(4096.);
    rng.next();
    rng.next();
    let upper = roughness * (0.4 + rng.next() * 0.6);
    let first_overlap = increment * roughness * (0.1 + rng.next() * (upper - 0.1));
    if roughness == 0. {
        let increment = increment / 4.;
        let sample = |a: f64| center.add(P(rx * a.cos(), ry * a.sin()));
        let mut points = vec![sample(-increment)];
        let mut angle = 0.;
        while angle <= TAU {
            points.push(sample(angle));
            angle += increment;
        }
        let estimated = points[1..].to_vec();
        points.extend([sample(0.), sample(increment)]);
        curve(&points, sink);
        return estimated;
    }
    let mut estimated = vec![];
    let mut points = Vec::with_capacity(steps.min(4096.) as usize + 8);
    for (offset, overlap) in [(1., first_overlap), (1.5, 0.)] {
        let start = rng.offset(0.5 * roughness) - FRAC_PI_2;
        let mut sample = |angle: f64, factor: f64| {
            let (s, c) = angle.sin_cos();
            rng.jitter(P(rx * c * factor, ry * s * factor), offset * roughness)
                .add(center)
        };
        points.clear();
        points.push(sample(start - increment, 0.9));
        let mut angle = start;
        while angle < start + TAU - 0.01 {
            points.push(sample(angle, 1.));
            angle += increment;
        }
        if offset == 1. {
            estimated.extend_from_slice(&points[1..]);
        }
        points.extend([
            sample(start + TAU + overlap * 0.5, 1.),
            sample(start + overlap, 0.98),
            sample(start + overlap * 0.5, 0.9),
        ]);
        curve(&points, sink);
    }
    estimated
}

fn sample_cubic([a, b, c, d]: [P; 4], out: &mut Vec<P>) {
    let u = b.scale(3.).sub(a.scale(2.)).sub(d);
    let v = c.scale(3.).sub(d.scale(2.)).sub(a);
    if u.0.powi(2).max(v.0.powi(2)) + u.1.powi(2).max(v.1.powi(2)) < 1. {
        if out.last().is_none_or(|p| a.sub(*p).length() > 1.) {
            out.push(a);
        }
        out.push(d);
    } else {
        let ab = a.lerp(b, 0.5);
        let bc = b.lerp(c, 0.5);
        let cd = c.lerp(d, 0.5);
        let left = ab.lerp(bc, 0.5);
        let right = bc.lerp(cd, 0.5);
        let middle = left.lerp(right, 0.5);
        sample_cubic([a, ab, left, middle], out);
        sample_cubic([middle, right, cd, d], out);
    }
}
fn simplify(vertices: &[P], distance: f64, out: &mut Vec<P>) {
    let (Some(&a), Some(&b)) = (vertices.first(), vertices.last()) else {
        return;
    };
    let v = b.sub(a);
    let len = v.0 * v.0 + v.1 * v.1;
    let mut best = distance;
    let mut split = 0;
    for (i, &p) in vertices
        .iter()
        .enumerate()
        .skip(1)
        .take(vertices.len().saturating_sub(2))
    {
        let d = p.sub(a);
        let t = if len == 0. {
            0.
        } else {
            ((d.0 * v.0 + d.1 * v.1) / len).clamp(0., 1.)
        };
        let dist = p.sub(a.lerp(b, t)).length();
        if dist > best {
            best = dist;
            split = i;
        }
    }
    if split > 0 {
        simplify(&vertices[..=split], distance, out);
        simplify(&vertices[split..], distance, out);
    } else {
        if out.is_empty() {
            out.push(a);
        }
        out.push(b);
    }
}
fn points_on_path(contour: &Contour, roughness: f64) -> Vec<P> {
    let mut points = Vec::with_capacity(contour.edges.len() + 2);
    points.push(contour.start);
    let mut curve = Vec::new();
    let mut a = contour.start;
    for edge in &contour.edges {
        match *edge {
            Edge::Line(p) => {
                points.push(p);
                a = p;
            }
            Edge::Cubic(b, c, d) => {
                curve.clear();
                sample_cubic([a, b, c, d], &mut curve);
                points.extend_from_slice(&curve);
                a = d;
            }
            Edge::Quad(c, d) => {
                curve.clear();
                sample_cubic([a, a.lerp(c, 2. / 3.), d.lerp(c, 2. / 3.), d], &mut curve);
                points.extend_from_slice(&curve);
                a = d;
            }
        }
    }
    points.push(contour.start);
    let mut simplified = Vec::with_capacity(points.len());
    simplify(&points, (1. + roughness) / 2., &mut simplified);
    simplified
}

#[derive(Clone, Copy)]
struct ScanEdge {
    ymin: f64,
    ymax: f64,
    x: f64,
    slope: f64,
}
fn hachure(poly: &[P], width: f64, roughness: f64, rng: &mut Random, sink: &mut impl RoughSink) {
    let Some(first_pt) = poly.first() else {
        return;
    };
    let (sin, cos) = 49_f64.to_radians().sin_cos();
    let (inverse_sin, inverse_cos) = (-49_f64).to_radians().sin_cos();
    let rotate = |P(x, y): P| P(cos * x - sin * y, sin * x + cos * y);
    let mut edges = Vec::with_capacity(poly.len());
    let first_rot = rotate(*first_pt);
    let mut prev = first_rot;
    for &p in &poly[1..] {
        let next = rotate(p);
        if prev.1 != next.1 {
            let (lo, hi) = if prev.1 < next.1 {
                (prev, next)
            } else {
                (next, prev)
            };
            edges.push(ScanEdge {
                ymin: lo.1,
                ymax: hi.1,
                x: lo.0,
                slope: (next.0 - prev.0) / (next.1 - prev.1),
            });
        }
        prev = next;
    }
    if prev.1 != first_rot.1 {
        let (lo, hi) = if prev.1 < first_rot.1 {
            (prev, first_rot)
        } else {
            (first_rot, prev)
        };
        edges.push(ScanEdge {
            ymin: lo.1,
            ymax: hi.1,
            x: lo.0,
            slope: (first_rot.0 - prev.0) / (first_rot.1 - prev.1),
        });
    }
    blocksuite_playground_doc::wasm_sort::sort_by(&mut edges, |a, b| {
        a.ymin
            .total_cmp(&b.ymin)
            .then(a.x.total_cmp(&b.x))
            .then(a.ymax.total_cmp(&b.ymax))
    });
    let Some(first) = edges.first() else {
        return;
    };
    let mut y = first.ymin;
    let gap = (width * 4.).max(0.1);
    let mut next_edge = 0;
    let mut active = Vec::with_capacity(edges.len().min(16));
    while next_edge < edges.len() || !active.is_empty() {
        while let Some(&edge) = edges.get(next_edge).filter(|e| e.ymin <= y) {
            active.push(edge);
            next_edge += 1;
        }
        active.retain(|e| e.ymax > y);
        blocksuite_playground_doc::wasm_sort::sort_by(&mut active, |a, b| a.x.total_cmp(&b.x));
        for pair in active.chunks_exact(2) {
            let point = |edge: ScanEdge| {
                let x = (edge.x + 0.5).floor();
                P(
                    inverse_cos * x - inverse_sin * y,
                    inverse_sin * x + inverse_cos * y,
                )
            };
            rng.line(sink, point(pair[0]), point(pair[1]), roughness);
        }
        if y + gap == y {
            break;
        }
        y += gap;
        for edge in &mut active {
            edge.x += gap * edge.slope;
        }
    }
}

/// RoughJS uses one RNG for the local fill and outline.
pub(super) fn emit_shape(
    s: &SurfaceShape,
    seed: i32,
    fill: &mut impl RoughSink,
    outline: &mut impl RoughSink,
) {
    if s.stroke_style == StrokeStyle::None {
        // Ellipse, triangle, and diamond outlines advance the RNG before the fill.
        generate_shape(s, seed, fill, &mut NoopSink);
    } else {
        generate_shape(s, seed, fill, outline);
    }
}

fn generate_shape(
    s: &SurfaceShape,
    seed: i32,
    fill: &mut impl RoughSink,
    outline: &mut impl RoughSink,
) {
    let mut rng = Random(if seed == 0 { 1 } else { seed });
    let [_, _, w, h] = s.xywh;
    let inset = s.stroke_width.max(0.) * 0.5;
    let (w, h) = ((w - 2. * inset).max(0.), (h - 2. * inset).max(0.));
    let radius = if s.radius < 1. {
        w.min(h) * s.radius
    } else {
        s.radius
    };
    match s.shape_type {
        ShapeType::Ellipse => {
            let points = ellipse(w.max(1.), h.max(1.), &mut rng, s.roughness, outline);
            if s.filled {
                hachure(&points, s.stroke_width, s.roughness, &mut rng, fill);
            }
        }
        ShapeType::Rect => {
            let contour = shapes::rounded_cubics(w, h, radius, radius);
            if s.filled {
                hachure(
                    &points_on_path(&contour, s.roughness),
                    s.stroke_width,
                    s.roughness,
                    &mut rng,
                    fill,
                );
            }
            if s.stroke_style != StrokeStyle::None {
                trace(&contour, outline, &mut rng, s.roughness, true);
            }
        }
        ShapeType::Triangle | ShapeType::Diamond => {
            let tri = [P(w * 0.5, 0.), P(w, h), P(0., h)];
            let dia = [P(w * 0.5, 0.), P(w, h * 0.5), P(w * 0.5, h), P(0., h * 0.5)];
            let points: &[P] = if s.shape_type == ShapeType::Triangle {
                &tri
            } else {
                &dia
            };
            for (&a, &z) in points.iter().zip(points.iter().cycle().skip(1)) {
                rng.line(outline, a, z, s.roughness);
            }
            if s.filled {
                hachure(points, s.stroke_width, s.roughness, &mut rng, fill);
            }
        }
    }
}

#[cfg(test)]
pub(super) use tests::shape;

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct ContourSink(Vec<Contour>);

    impl RoughSink for ContourSink {
        fn move_to(&mut self, start: P) {
            self.0.push(Contour {
                start,
                edges: Vec::new(),
                closed: false,
            });
        }

        fn cubic_to(&mut self, c1: P, c2: P, end: P) {
            self.0
                .last_mut()
                .unwrap()
                .edges
                .push(Edge::Cubic(c1, c2, end));
        }
    }

    pub(in crate::surface) fn shape(s: &SurfaceShape, seed: i32) -> (Vec<Contour>, Vec<Contour>) {
        let mut fill = ContourSink::default();
        let mut outline = ContourSink::default();
        emit_shape(s, seed, &mut fill, &mut outline);
        (fill.0, outline.0)
    }

    #[test]
    fn translated_trace_matches_contours_with_and_without_svg_move() {
        let start = P(1.25, -2.5);
        let end = P(81.75, 44.5);
        let offset = P(-124.25, 84.5);
        let make_builder = || PathBuilder::stroke(ui::px(3.)).dash_array(&[ui::px(12.); 2]);
        for edges in [
            vec![],
            vec![Edge::Line(end), Edge::Line(P(120., 10.))],
            vec![Edge::Cubic(P(12., -16.), P(52., 60.), end)],
            vec![Edge::Quad(P(100., -20.), end)],
        ] {
            let contour = Contour {
                start,
                edges,
                closed: false,
            };
            for svg in [false, true] {
                let mut collected = ContourSink::default();
                let mut direct = TranslatedPathSink::new(Some(offset), make_builder);
                trace(&contour, &mut collected, &mut Random(45), 1., svg);
                trace(&contour, &mut direct, &mut Random(45), 1., svg);

                if svg {
                    let isolated = collected.0.remove(0);
                    assert!(isolated.edges.is_empty());
                    assert_eq!(isolated.start, Random(45).jitter(start, 2.));
                }
                assert_eq!(collected.0.len(), 2 * contour.edges.len());
                if collected.0.is_empty() {
                    assert!(direct.into_builder().is_none());
                    continue;
                }
                let mut expected = make_builder();
                for subpath in collected.0 {
                    subpath.mapped(|p| p.add(offset)).emit(&mut expected);
                }
                let expected = expected.build().unwrap();
                let actual = direct.into_builder().unwrap().build().unwrap();
                assert_eq!(actual.bounds, expected.bounds);
                assert_eq!(&*actual.vertices, &*expected.vertices);
            }
        }
    }

    #[test]
    fn roughjs_random_sequence() {
        let mut r = Random(1);
        for expected in [48271, 182605793, 1291342511] {
            assert_eq!((r.next() * 2147483648.) as i32, expected);
        }
    }

    #[test]
    fn simplify_and_points_on_path_handle_boundary_contours() {
        let mut out = Vec::new();
        simplify(&[], 1.0, &mut out);
        assert!(out.is_empty());

        simplify(&[P(3., 4.)], 1.0, &mut out);
        assert_eq!(out, vec![P(3., 4.), P(3., 4.)]);

        let multi_cubic = Contour {
            start: P(0., 0.),
            edges: vec![
                Edge::Cubic(P(10., 0.), P(20., 20.), P(30., 20.)),
                Edge::Quad(P(30., 40.), P(0., 40.)),
                Edge::Line(P(0., 0.)),
            ],
            closed: true,
        };
        let pts = points_on_path(&multi_cubic, 1.0);
        assert!(pts.len() >= 3);
        assert_eq!(pts[0], P(0., 0.));

        let mut rng = Random(1);
        let mut sink = ContourSink::default();
        hachure(&[], 2.0, 1.0, &mut rng, &mut sink);
        assert!(sink.0.is_empty());
    }
}

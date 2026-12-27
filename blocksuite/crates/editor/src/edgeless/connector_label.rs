//! Geometry for a label anchored on a routed connector.

use blocksuite_playground_doc::read::ConnectorMode;

/// Return the nearest point and its normalized offset on the routed connector.
/// A curved route has 64 intervals with equal Bézier parameter steps.
pub fn project_connector_label(
    path: &[(f32, f32)],
    mode: ConnectorMode,
    point: (f64, f64),
) -> Option<((f64, f64), f64)> {
    if let (ConnectorMode::Curve, [a, .., d]) = (mode, path)
        && path.len() == 65
    {
        let controls = |a: f32, p: f32, q: f32, d: f32| {
            let (a, p, q, d) = (f64::from(a), f64::from(p), f64::from(q), f64::from(d));
            let p = 64.0 * p - 27.0 * a - d;
            let q = 64.0 * q - a - 27.0 * d;
            [a, (3.0 * p - q) / 72.0, (3.0 * q - p) / 72.0, d]
        };
        let x = controls(a.0, path[16].0, path[48].0, d.0);
        let y = controls(a.1, path[16].1, path[48].1, d.1);
        let evaluate = |[a, b, c, d]: [f64; 4], t: f64| {
            let r = 1.0 - t;
            a * r.powi(3) + 3.0 * b * r.powi(2) * t + 3.0 * c * r * t.powi(2) + d * t.powi(3)
        };
        let at = |t| (evaluate(x, t), evaluate(y, t));
        let mut best = (a.0.into(), a.1.into());
        let mut offset = 0.0;
        let mut minimum = f64::INFINITY;
        let mut refine = |t: f64, offset: &mut f64| {
            if !(0.0..=1.0).contains(&t) {
                return false;
            }
            let candidate = at(t);
            let distance = (candidate.0 - point.0).powi(2) + (candidate.1 - point.1).powi(2);
            if distance < minimum {
                minimum = distance;
                *offset = t;
                best = candidate;
                return true;
            }
            false
        };
        for i in 0..=100 {
            refine(f64::from(i) / 100.0, &mut offset);
        }
        let mut step = 0.005;
        while step > 1e-8 {
            if !refine(offset - step, &mut offset) && !refine(offset + step, &mut offset) {
                step *= 0.5;
            }
        }
        return Some((best, offset));
    }

    let (x, y) = path.first().copied()?;
    let mut best = ((f64::from(x), f64::from(y)), 0.0, f64::INFINITY);
    let mut length = 0.0;
    for segment in path.windows(2) {
        let [a, b] = [segment[0], segment[1]];
        let (x, y) = (f64::from(a.0), f64::from(a.1));
        let (dx, dy) = (f64::from(b.0) - x, f64::from(b.1) - y);
        let len_sq = dx * dx + dy * dy;
        if len_sq == 0.0 {
            continue;
        }
        let t = (((point.0 - x) * dx + (point.1 - y) * dy) / len_sq).clamp(0.0, 1.0);
        let candidate = (x + dx * t, y + dy * t);
        let distance = (candidate.0 - point.0).powi(2) + (candidate.1 - point.1).powi(2);
        let len = len_sq.sqrt();
        if distance < best.2 {
            best = (candidate, length + len * t, distance);
        }
        length += len;
    }
    Some((best.0, if length > 0.0 { best.1 / length } else { 0.5 }))
}

#[derive(Clone, Debug)]
pub struct ConnectorLabelDrag {
    pub id: String,
    pub surface_id: String,
    pub mode: ConnectorMode,
    pub start: (f32, f32),
    pub rect: [f64; 4],
    pub preview: Option<ConnectorLabelPlacement>,
}

#[derive(Clone, Copy, Debug)]
pub struct ConnectorLabelPlacement {
    pub xywh: [f64; 4],
    pub distance: f64,
}

impl ConnectorLabelDrag {
    pub fn placement(
        &self,
        path: &[(f32, f32)],
        pointer: (f32, f32),
        zoom: f32,
    ) -> Option<ConnectorLabelPlacement> {
        let (dx, dy) = (pointer.0 - self.start.0, pointer.1 - self.start.1);
        if dx.hypot(dy) * zoom < 3.0 {
            return None;
        }
        let [x, y, w, h] = self.rect;
        let desired = (x + w * 0.5 + f64::from(dx), y + h * 0.5 + f64::from(dy));
        let ((x, y), distance) = project_connector_label(path, self.mode, desired)?;
        Some(ConnectorLabelPlacement {
            xywh: [x - w * 0.5, y - h * 0.5, w, h],
            distance,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_label_projection_tracks_straight_polyline_and_cubic_offsets() {
        let cubic = (0..=64)
            .map(|i| {
                let t = i as f32 / 64.0;
                (100.0 * t, 120.0 * t * (1.0 - t))
            })
            .collect::<Vec<_>>();
        for (mode, path, cursor, expected, offset) in [
            (
                ConnectorMode::Straight,
                &[(0., 0.), (100., 0.)][..],
                (25., 8.),
                (25., 0.),
                0.25,
            ),
            (
                ConnectorMode::Orthogonal,
                &[(0., 0.), (50., 0.), (50., 100.)][..],
                (57., 25.),
                (50., 25.),
                0.5,
            ),
            (
                ConnectorMode::Curve,
                cubic.as_slice(),
                (50., 35.),
                (50., 30.),
                0.5,
            ),
        ] {
            let (point, actual) = project_connector_label(path, mode, cursor).unwrap();
            assert!((actual - offset).abs() < 1e-6, "{mode:?}: {actual}");
            assert!((point.0 - expected.0).hypot(point.1 - expected.1) < 1e-4);
        }
    }
}

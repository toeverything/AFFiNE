//! Eraser tool (BlockSuite `0.27.5` `eraser-tool.ts`): which items one pointer step crosses,
//! and the screen-space trail drawn while the eraser drags.

use blocksuite_playground_doc::read::ShapeType;
use ui::{AnyElement, Hsla, PathBuilder, canvas, point, prelude::*, px, rgb};

use super::{
    EdgelessCamera, SpatialItemInfo, SpatialItemKind, distance_to_segment, rotate_point_around,
};

/// Trail points kept for the preview, newest last.
pub const ERASER_TRAIL_POINTS: usize = 24;
/// Screen width of the trail (`size: 16 / zoom` in world units).
const TRAIL_WIDTH_PX: f32 = 16.0;
/// Opacity of each item that the eraser crosses during a drag.
pub const ERASE_TARGET_OPACITY: f32 = 0.3;
const ELLIPSE_SEGMENTS: usize = 32;
const BOUNDS_EPSILON: f32 = 1e-4;

type P = (f32, f32);

/// Whether the pointer step `a -> b` crosses `item`. Strokes and connectors match their path
/// within half their width. Other items match the edge of their outline (`linePolygonIntersects`
/// and `getLineIntersections`), so a step that stays inside an item does not erase it.
pub fn eraser_step_hits(item: &SpatialItemInfo, a: P, b: P) -> bool {
    if item.locked || item.kind == SpatialItemKind::Group {
        return false;
    }
    if item.polyline.len() >= 2 {
        let reach = (item.stroke_width * 0.5).max(1.0);
        let margin = reach + BOUNDS_EPSILON;
        let step_min_x = a.0.min(b.0) - margin;
        let step_min_y = a.1.min(b.1) - margin;
        let step_max_x = a.0.max(b.0) + margin;
        let step_max_y = a.1.max(b.1) + margin;
        return item.polyline.windows(2).any(|seg| {
            let p = seg[0];
            let q = seg[1];
            let outside = p.0.max(q.0) < step_min_x
                || p.1.max(q.1) < step_min_y
                || p.0.min(q.0) > step_max_x
                || p.1.min(q.1) > step_max_y;
            !outside && segment_distance(a, b, p, q) <= reach
        });
    }
    let (min_x, min_y, max_x, max_y) = item_world_bounds(item);
    // The outline rounds its vertices before rotation. Allow for that at large coordinates.
    let magnitude = min_x
        .abs()
        .max(min_y.abs())
        .max(max_x.abs())
        .max(max_y.abs());
    let margin = BOUNDS_EPSILON.max(magnitude * (4.0 * f32::EPSILON));
    if a.0.max(b.0) < min_x - margin
        || a.1.max(b.1) < min_y - margin
        || a.0.min(b.0) > max_x + margin
        || a.1.min(b.1) > max_y + margin
    {
        return false;
    }
    let outline = item_outline(item);
    (0..outline.len()).any(|i| {
        let next = outline[(i + 1) % outline.len()];
        segments_cross(a, b, outline[i], next)
    })
}

fn item_world_bounds(item: &SpatialItemInfo) -> (f32, f32, f32, f32) {
    let r = item.rect;
    if item.rotate_deg.abs() < BOUNDS_EPSILON {
        return (r.x, r.y, r.right(), r.bottom());
    }
    let (cx, cy) = r.center();
    let (sin, cos) = item.rotate_deg.to_radians().sin_cos();
    let hw = 0.5 * (r.w.abs() * cos.abs() + r.h.abs() * sin.abs());
    let hh = 0.5 * (r.w.abs() * sin.abs() + r.h.abs() * cos.abs());
    (cx - hw, cy - hh, cx + hw, cy + hh)
}

/// World-space outline of a box-like item, following its shape type and rotation.
fn item_outline(item: &SpatialItemInfo) -> Vec<P> {
    let r = item.rect;
    let (cx, cy) = r.center();
    let local: Vec<P> = match item.shape_type {
        Some(ShapeType::Ellipse) => (0..ELLIPSE_SEGMENTS)
            .map(|i| {
                let t = i as f32 / ELLIPSE_SEGMENTS as f32 * std::f32::consts::TAU;
                (cx + r.w * 0.5 * t.cos(), cy + r.h * 0.5 * t.sin())
            })
            .collect(),
        Some(ShapeType::Diamond) => vec![(cx, r.y), (r.right(), cy), (cx, r.bottom()), (r.x, cy)],
        Some(ShapeType::Triangle) => vec![(cx, r.y), (r.right(), r.bottom()), (r.x, r.bottom())],
        _ => vec![
            (r.x, r.y),
            (r.right(), r.y),
            (r.right(), r.bottom()),
            (r.x, r.bottom()),
        ],
    };
    local
        .into_iter()
        .map(|(x, y)| rotate_point_around(x, y, cx, cy, item.rotate_deg))
        .collect()
}

fn cross(o: P, a: P, b: P) -> f32 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn on_segment(p: P, a: P, b: P) -> bool {
    p.0 >= a.0.min(b.0) && p.0 <= a.0.max(b.0) && p.1 >= a.1.min(b.1) && p.1 <= a.1.max(b.1)
}

fn segments_cross(a: P, b: P, c: P, d: P) -> bool {
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1 == 0.0 && on_segment(a, c, d))
        || (d2 == 0.0 && on_segment(b, c, d))
        || (d3 == 0.0 && on_segment(c, a, b))
        || (d4 == 0.0 && on_segment(d, a, b))
}

fn segment_distance(a: P, b: P, c: P, d: P) -> f32 {
    if segments_cross(a, b, c, d) {
        return 0.0;
    }
    distance_to_segment(a, c, d)
        .min(distance_to_segment(b, c, d))
        .min(distance_to_segment(c, a, b))
        .min(distance_to_segment(d, a, b))
}

/// Draw the eraser trail above the canvas items.
pub(super) fn build_eraser_overlay(trail_world: &[P], camera: EdgelessCamera) -> AnyElement {
    let origin = point(px(0.0), px(0.0));
    let project = move |(x, y): P| {
        let p = camera.world_to_screen(point(px(x), px(y)), origin);
        (f32::from(p.x), f32::from(p.y))
    };
    let trail: Vec<P> = trail_world.iter().copied().map(project).collect();
    let trail_color = Hsla::from(rgb(0xaaaaaa)).opacity(0.33);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |(x, y): P| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
            if let Some((&first, rest)) = trail.split_first()
                && !rest.is_empty()
            {
                let mut path = PathBuilder::stroke(px(TRAIL_WIDTH_PX));
                path.move_to(at(first));
                for &p in rest {
                    path.line_to(at(p));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, trail_color);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::WorldRect;

    fn item(kind: SpatialItemKind, shape: Option<ShapeType>, polyline: Vec<P>) -> SpatialItemInfo {
        SpatialItemInfo {
            id: "a".into(),
            kind,
            shape_type: shape,
            surface_id: None,
            rect: WorldRect::new(100.0, 100.0, 100.0, 100.0),
            rotate_deg: 0.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 4.0,
            polyline,
            frame_children: vec![],
            group_children: vec![],
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        }
    }

    #[test]
    fn eraser_step_hits_outlines_and_paths_but_not_interiors_locks_or_groups() {
        let stroke = vec![(100.0, 300.0), (200.0, 300.0)];
        let cases: &[(SpatialItemInfo, P, P, bool)] = &[
            (
                item(SpatialItemKind::Shape, None, vec![]),
                (90.0, 150.0),
                (110.0, 150.0),
                true,
            ),
            (
                item(SpatialItemKind::Shape, None, vec![]),
                (130.0, 150.0),
                (170.0, 150.0),
                false,
            ),
            (
                item(SpatialItemKind::Note, None, vec![]),
                (150.0, 90.0),
                (150.0, 110.0),
                true,
            ),
            (
                item(SpatialItemKind::Shape, Some(ShapeType::Diamond), vec![]),
                (95.0, 105.0),
                (110.0, 110.0),
                false,
            ),
            (
                item(SpatialItemKind::Shape, Some(ShapeType::Ellipse), vec![]),
                (140.0, 90.0),
                (140.0, 110.0),
                true,
            ),
            (
                item(SpatialItemKind::Brush, None, stroke.clone()),
                (150.0, 290.0),
                (150.0, 310.0),
                true,
            ),
            (
                item(SpatialItemKind::Brush, None, stroke.clone()),
                (150.0, 303.0),
                (160.0, 303.0),
                false,
            ),
            (
                item(SpatialItemKind::Group, None, vec![]),
                (90.0, 150.0),
                (110.0, 150.0),
                false,
            ),
            (
                SpatialItemInfo {
                    locked: true,
                    ..item(SpatialItemKind::Shape, None, vec![])
                },
                (90.0, 150.0),
                (110.0, 150.0),
                false,
            ),
        ];
        for (index, (target, a, b, hit)) in cases.iter().enumerate() {
            assert_eq!(eraser_step_hits(target, *a, *b), *hit, "case {index}");
        }
    }

    #[test]
    fn eraser_step_hits_rotated_edges_and_paths_outside_stored_bounds() {
        let cases: [(SpatialItemInfo, P, P); 4] = [
            (
                SpatialItemInfo {
                    rotate_deg: 45.0,
                    rect: WorldRect::new(100.0, 100.0, 100.0, 20.0),
                    ..item(SpatialItemKind::Shape, Some(ShapeType::Ellipse), vec![])
                },
                (170.0, 139.0),
                (190.0, 139.0),
            ),
            (
                SpatialItemInfo {
                    rotate_deg: 30.0,
                    rect: WorldRect::new(100.0, 100.0, 100.0, 20.0),
                    ..item(SpatialItemKind::Shape, None, vec![])
                },
                (170.0, 132.0),
                (205.0, 132.0),
            ),
            (
                SpatialItemInfo {
                    rect: WorldRect::new(99.5, 99.5, 101.0, 1.0),
                    stroke_width: 1.0,
                    ..item(
                        SpatialItemKind::Brush,
                        None,
                        vec![(100.0, 100.0), (200.0, 100.0)],
                    )
                },
                (120.0, 100.75),
                (140.0, 100.75),
            ),
            (
                SpatialItemInfo {
                    rect: WorldRect::new(98.0, 98.0, 104.0, 4.0),
                    ..item(
                        SpatialItemKind::Connector,
                        None,
                        vec![(100.0, 100.0), (150.0, 160.0), (200.0, 100.0)],
                    )
                },
                (150.0, 157.0),
                (150.0, 163.0),
            ),
        ];
        for (target, a, b) in cases {
            assert!(a.1.min(b.1) > target.rect.bottom());
            assert!(eraser_step_hits(&target, a, b), "{:?}", target.kind);
        }
    }

    #[test]
    fn eraser_step_hits_rounded_ellipse_vertex_at_large_world_coordinates() {
        let target = SpatialItemInfo {
            rect: WorldRect::new(100.0, 1_000_001.0, 100.0, 100.09),
            ..item(SpatialItemKind::Shape, Some(ShapeType::Ellipse), vec![])
        };
        let vertex = (150.0, 1_000_101.125);
        assert!(vertex.1 > target.rect.bottom());
        assert!(eraser_step_hits(&target, vertex, vertex));
    }

    #[test]
    fn eraser_sparse_ellipses_match_exact_outline_hits() {
        let steps = [
            ((90.0, 125.0), (110.0, 125.0), 2),
            ((120.0, 125.0), (130.0, 125.0), 0),
            ((60.0, 0.0), (70.0, 10.0), 0),
        ];
        for (a, b, expected_hits) in steps {
            let mut hits = 0;
            for index in 0..4096 {
                let (x, y) = if index < 2 {
                    (100.0, 100.0)
                } else {
                    (
                        100.0 + (index % 64) as f32 * 160.0,
                        100.0 + (index / 64) as f32 * 160.0,
                    )
                };
                let target = SpatialItemInfo {
                    rect: WorldRect::new(x, y, 50.0, 50.0),
                    ..item(SpatialItemKind::Shape, Some(ShapeType::Ellipse), vec![])
                };
                let outline = item_outline(&target);
                let exact = (0..outline.len())
                    .any(|i| segments_cross(a, b, outline[i], outline[(i + 1) % outline.len()]));
                let hit = eraser_step_hits(&target, a, b);
                assert_eq!(hit, exact, "ellipse {index} for {a:?} -> {b:?}");
                hits += usize::from(hit);
            }
            assert_eq!(hits, expected_hits);
        }
    }
}

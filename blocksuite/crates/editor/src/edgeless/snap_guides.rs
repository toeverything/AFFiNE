//! Magnetic alignment snapping (`<= 5px`) and alignment guideline computation for Edgeless
//! element drag gestures.

use std::collections::BTreeSet;

use super::{SpatialItemInfo, SpatialItemKind, WorldRect};

/// Screen-space snap threshold (logical pixels).
pub const EDGELESS_SNAP_THRESHOLD_PX: f32 = 5.0;

/// One world-space alignment guideline segment to paint during an Edgeless drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SnapGuideLine {
    Vertical { x: f32, y0: f32, y1: f32 },
    Horizontal { y: f32, x0: f32, x1: f32 },
}

/// Magnetic snap offsets and active alignment guidelines for one drag frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EdgelessSnapResult {
    pub dx: f32,
    pub dy: f32,
    pub guides: Vec<SnapGuideLine>,
}

/// Compute nearest X/Y magnetic snap offsets (`<= threshold_world`) and matching alignment
/// guidelines between `moving_box` and all non-dragged visible items in `painted_items`.
pub fn compute_edgeless_drag_snap(
    painted_items: &[SpatialItemInfo],
    dragged_ids: &BTreeSet<&str>,
    moving_box: WorldRect,
    threshold_world: f32,
) -> EdgelessSnapResult {
    let mut best_dx: Option<(f32, f32, f32, f32)> = None; // (abs_err, dx, guide_x, other_y0..y1)
    let mut best_dy: Option<(f32, f32, f32, f32)> = None;
    let mut best_x_span = (moving_box.y, moving_box.bottom());
    let mut best_y_span = (moving_box.x, moving_box.right());

    let mx = [
        moving_box.x,
        moving_box.x + moving_box.w * 0.5,
        moving_box.right(),
    ];
    let my = [
        moving_box.y,
        moving_box.y + moving_box.h * 0.5,
        moving_box.bottom(),
    ];

    for item in painted_items {
        if dragged_ids.contains(item.id.as_str())
            || matches!(
                item.kind,
                SpatialItemKind::Group | SpatialItemKind::Connector
            )
        {
            continue;
        }
        let r = item.rect;
        let ox = [r.x, r.x + r.w * 0.5, r.right()];
        let oy = [r.y, r.y + r.h * 0.5, r.bottom()];

        for &m in &mx {
            for &o in &ox {
                let delta = o - m;
                let err = delta.abs();
                if err <= threshold_world && best_dx.is_none_or(|b| err < b.0) {
                    best_dx = Some((err, delta, o, 0.0));
                    best_x_span = (moving_box.y.min(r.y), moving_box.bottom().max(r.bottom()));
                }
            }
        }
        for &m in &my {
            for &o in &oy {
                let delta = o - m;
                let err = delta.abs();
                if err <= threshold_world && best_dy.is_none_or(|b| err < b.0) {
                    best_dy = Some((err, delta, o, 0.0));
                    best_y_span = (moving_box.x.min(r.x), moving_box.right().max(r.right()));
                }
            }
        }
    }

    let mut out = EdgelessSnapResult::default();
    if let Some((_, dx, gx, _)) = best_dx {
        out.dx = dx;
        out.guides.push(SnapGuideLine::Vertical {
            x: gx,
            y0: best_x_span.0,
            y1: best_x_span.1,
        });
    }
    if let Some((_, dy, gy, _)) = best_dy {
        out.dy = dy;
        out.guides.push(SnapGuideLine::Horizontal {
            y: gy,
            x0: best_y_span.0,
            x1: best_y_span.1,
        });
    }
    out
}

/// Compute magnetic snap `(dx, dy)` for an active `DragSelection` gesture given raw delta.
pub fn compute_drag_selection_snap_delta(
    painted_items: &[SpatialItemInfo],
    initial: &[super::DragItemInitial],
    raw_dx: f32,
    raw_dy: f32,
    zoom: f32,
) -> (f32, f32) {
    if initial.is_empty() {
        return (0.0, 0.0);
    }
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut dragged_ids = BTreeSet::new();
    for item in initial {
        dragged_ids.insert(item.id.as_str());
        min_x = min_x.min(item.rect.x + raw_dx);
        min_y = min_y.min(item.rect.y + raw_dy);
        max_x = max_x.max(item.rect.right() + raw_dx);
        max_y = max_y.max(item.rect.bottom() + raw_dy);
    }
    let moving = WorldRect::new(min_x, min_y, max_x - min_x, max_y - min_y);
    let snap = compute_edgeless_drag_snap(
        painted_items,
        &dragged_ids,
        moving,
        EDGELESS_SNAP_THRESHOLD_PX / zoom.max(0.1),
    );
    (snap.dx, snap.dy)
}

/// Normalize an angle in degrees to `(-180, 180]` for compact HUD display (e.g. `-14°`).
pub fn format_rotation_hud(deg: f64) -> String {
    let mut norm = deg.rem_euclid(360.0);
    if norm > 180.0 {
        norm -= 360.0;
    }
    let rounded = norm.round() as i32;
    format!("{rounded}°")
}

/// Format world width × height for the live resize HUD capsule (e.g. `240 × 160`).
pub fn format_size_hud(w: f32, h: f32) -> String {
    format!("{} × {}", w.round() as i32, h.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, x: f32, y: f32, w: f32, h: f32) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.into(),
            kind: SpatialItemKind::Shape,
            shape_type: None,
            surface_id: Some("s1".into()),
            rect: WorldRect::new(x, y, w, h),
            rotate_deg: 0.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: vec![],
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
    fn snaps_within_threshold_and_formats_hud_labels() {
        let items = vec![item("a", 100.0, 200.0, 120.0, 80.0)];
        let dragged = BTreeSet::from(["b"]);
        let moving = WorldRect::new(103.5, 40.0, 100.0, 60.0);
        let snap = compute_edgeless_drag_snap(&items, &dragged, moving, 5.0);
        assert!((snap.dx - (-3.5)).abs() < 1e-4);
        assert_eq!(snap.dy, 0.0);
        assert_eq!(snap.guides.len(), 1);
        assert_eq!(format_size_hud(240.4, 159.6), "240 × 160");
        assert_eq!(format_rotation_hud(346.0), "-14°");
        assert_eq!(format_rotation_hud(45.2), "45°");
    }
}

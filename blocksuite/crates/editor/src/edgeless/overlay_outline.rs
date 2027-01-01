//! Hover and selection outlines for Edgeless items.

use std::rc::Rc;

use ui::{AnyElement, Hsla, PathBuilder, Pixels, Point, canvas, point, prelude::*, px};

use super::{EdgelessCamera, SpatialItemInfo, WorldRect, rotate_point_around};

#[inline]
fn camera_is_finite(camera: EdgelessCamera) -> bool {
    camera.pan_x.is_finite()
        && camera.pan_y.is_finite()
        && camera.zoom.is_finite()
        && camera.zoom > 0.0
}

#[inline]
fn rect_is_finite(rect: WorldRect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.right().is_finite()
        && rect.bottom().is_finite()
}

pub(super) fn paint_hover_outline(
    camera: EdgelessCamera,
    items: Rc<[SpatialItemInfo]>,
    index: usize,
    color: Hsla,
) -> AnyElement {
    if !camera_is_finite(camera) {
        return ui::div().into_any_element();
    }
    let item = &items[index];
    if item.polyline.len() < 2 {
        return paint_rect_outline(camera, item.rect, item.rotate_deg, 1.0, color);
    }
    outline_canvas(camera, 1.0, color, move |path, project| {
        let mut points = items[index]
            .polyline
            .iter()
            .copied()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(project);
        if let Some(first) = points.next() {
            path.move_to(first);
            for point in points {
                path.line_to(point);
            }
        }
    })
}

pub(super) fn paint_rect_outline(
    camera: EdgelessCamera,
    rect: WorldRect,
    rotation: f32,
    width: f32,
    color: Hsla,
) -> AnyElement {
    if !camera_is_finite(camera)
        || !rect_is_finite(rect)
        || !rotation.is_finite()
        || !width.is_finite()
        || width <= 0.0
    {
        return ui::div().into_any_element();
    }
    let (cx, cy) = rect.center();
    if !cx.is_finite() || !cy.is_finite() {
        return ui::div().into_any_element();
    }
    let x = rect.x;
    let right = rect.right();
    let y = rect.y;
    let bottom = rect.bottom();
    outline_canvas(camera, width, color, move |path, project| {
        let project = |x, y| project(rotate_point_around(x, y, cx, cy, rotation));
        path.move_to(project(x, y));
        for (x, y) in [(right, y), (right, bottom), (x, bottom), (x, y)] {
            path.line_to(project(x, y));
        }
    })
}

/// Compute the first dash start coordinate anchored to `vis0` using `f64::rem_euclid`, avoiding
/// `f32` precision cancellation when `edge0` is far outside the viewport (e.g. `-1e15`).
pub(crate) fn clipped_dash_start(edge0: f32, vis0: f32, step: f32) -> f32 {
    if !edge0.is_finite() || !vis0.is_finite() || !step.is_finite() || step <= 0.0 {
        return vis0;
    }
    if edge0 < vis0 {
        let phase = (f64::from(vis0) - f64::from(edge0)).rem_euclid(f64::from(step));
        (f64::from(vis0) - phase) as f32
    } else {
        edge0
    }
}

/// Produce bounded, finite dash `(start, end)` segments along `[edge0, edge1]` clipped to
/// `[vis0, vis1]`. Uses an integer segment index in `f64` so large coordinates can never spin
/// due to `f32` addition cancellation (`x + step == x`).
pub(crate) fn clipped_dash_segments(
    edge0: f32,
    edge1: f32,
    vis0: f32,
    vis1: f32,
    dash: f32,
    step: f32,
) -> Vec<(f32, f32)> {
    const MAX_DASH_SEGMENTS: usize = 4096;
    if !edge0.is_finite()
        || !edge1.is_finite()
        || !vis0.is_finite()
        || !vis1.is_finite()
        || !dash.is_finite()
        || !step.is_finite()
        || dash <= 0.0
        || step <= 0.0
        || edge1 <= edge0
        || vis1 <= vis0
        || edge1 <= vis0
        || edge0 >= vis1
    {
        return Vec::new();
    }
    let start = clipped_dash_start(edge0, vis0, step);
    let end = edge1.min(vis1);
    if !start.is_finite() || !end.is_finite() || start >= end {
        return Vec::new();
    }
    let span = (f64::from(end) - f64::from(start)).max(0.0);
    let raw_count = (span / f64::from(step))
        .ceil()
        .min(MAX_DASH_SEGMENTS as f64);
    let count = (raw_count as usize)
        .saturating_add(1)
        .min(MAX_DASH_SEGMENTS);
    let mut out = Vec::with_capacity(count.min(256));
    for i in 0..count {
        let s_f64 = f64::from(start) + (i as f64) * f64::from(step);
        if !s_f64.is_finite() || s_f64 >= f64::from(end) {
            break;
        }
        let s = s_f64 as f32;
        let e = (s_f64 + f64::from(dash)).min(f64::from(end)) as f32;
        if s.is_finite() && e.is_finite() && e > s {
            out.push((s, e));
        }
    }
    out
}

/// Paint a `2px` rounded dashed region-selection outline in `color` without intercepting hits.
pub(super) fn paint_dashed_region_outline(
    camera: EdgelessCamera,
    rect: WorldRect,
    viewport_width: f32,
    viewport_height: f32,
    color: Hsla,
) -> AnyElement {
    if !camera_is_finite(camera)
        || !rect_is_finite(rect)
        || !viewport_width.is_finite()
        || !viewport_height.is_finite()
        || viewport_width <= 0.0
        || viewport_height <= 0.0
    {
        return ui::div().into_any_element();
    }
    let vp_origin = point(px(0.0), px(0.0));
    let tl = camera.world_to_screen(point(px(rect.x), px(rect.y)), vp_origin);
    let br = camera.world_to_screen(point(px(rect.right()), px(rect.bottom())), vp_origin);
    let sx = f32::from(tl.x);
    let sy = f32::from(tl.y);
    let sw = (f32::from(br.x) - sx).max(1.0);
    let sh = (f32::from(br.y) - sy).max(1.0);
    if !sx.is_finite()
        || !sy.is_finite()
        || !sw.is_finite()
        || !sh.is_finite()
        || !(sx + sw).is_finite()
        || !(sy + sh).is_finite()
    {
        return ui::div().into_any_element();
    }
    if sx + sw < -8.0 || sy + sh < -8.0 || sx > viewport_width + 8.0 || sy > viewport_height + 8.0 {
        return ui::div().into_any_element();
    }

    let el = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let x0 = ox + sx;
            let y0 = oy + sy;
            let x1 = x0 + sw;
            let y1 = y0 + sh;
            let r = 8.0_f32.min(sw * 0.5).min(sh * 0.5).max(0.0);
            let dash = 6.0_f32;
            let gap = 4.0_f32;
            let step = dash + gap;

            let vis_x0 = ox - step;
            let vis_x1 = ox + viewport_width + step;
            let vis_y0 = oy - step;
            let vis_y1 = oy + viewport_height + step;

            let mut path = PathBuilder::stroke(px(2.0));
            let edge_x0 = x0 + r;
            let edge_x1 = (x1 - r).max(edge_x0);
            let top_vis = y0 >= vis_y0 && y0 <= vis_y1;
            let bot_vis = y1 >= vis_y0 && y1 <= vis_y1;
            if top_vis || bot_vis {
                for (seg_start, seg_end) in
                    clipped_dash_segments(edge_x0, edge_x1, vis_x0, vis_x1, dash, step)
                {
                    if top_vis {
                        path.move_to(point(px(seg_start), px(y0)));
                        path.line_to(point(px(seg_end), px(y0)));
                    }
                    if bot_vis {
                        path.move_to(point(px(seg_start), px(y1)));
                        path.line_to(point(px(seg_end), px(y1)));
                    }
                }
            }
            let edge_y0 = y0 + r;
            let edge_y1 = (y1 - r).max(edge_y0);
            let left_vis = x0 >= vis_x0 && x0 <= vis_x1;
            let right_vis = x1 >= vis_x0 && x1 <= vis_x1;
            if left_vis || right_vis {
                for (seg_start, seg_end) in
                    clipped_dash_segments(edge_y0, edge_y1, vis_y0, vis_y1, dash, step)
                {
                    if left_vis {
                        path.move_to(point(px(x0), px(seg_start)));
                        path.line_to(point(px(x0), px(seg_end)));
                    }
                    if right_vis {
                        path.move_to(point(px(x1), px(seg_start)));
                        path.line_to(point(px(x1), px(seg_end)));
                    }
                }
            }
            if r > 0.5 {
                let corners = [
                    (
                        point(px(x0), px(y0 + r)),
                        point(px(x0), px(y0)),
                        point(px(x0 + r), px(y0)),
                        left_vis && top_vis,
                    ),
                    (
                        point(px(x1 - r), px(y0)),
                        point(px(x1), px(y0)),
                        point(px(x1), px(y0 + r)),
                        right_vis && top_vis,
                    ),
                    (
                        point(px(x1), px(y1 - r)),
                        point(px(x1), px(y1)),
                        point(px(x1 - r), px(y1)),
                        right_vis && bot_vis,
                    ),
                    (
                        point(px(x0 + r), px(y1)),
                        point(px(x0), px(y1)),
                        point(px(x0), px(y1 - r)),
                        left_vis && bot_vis,
                    ),
                ];
                for (start, ctrl, end, visible) in corners {
                    if visible {
                        path.move_to(start);
                        path.curve_to(end, ctrl);
                    }
                }
            }
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .absolute()
    .inset_0();

    let mut wrapper = ui::div().absolute().inset_0().child(el);
    if sx >= 0.0 && sy >= 0.0 && sx + sw <= viewport_width && sy + sh <= viewport_height {
        wrapper = wrapper.snapshot(
            ui::snap_id!("edgeless.region_selection"),
            Some(ui::snap_id!("{}", super::EDGELESS_VIEWPORT_ID)),
        );
    }
    wrapper.into_any_element()
}

fn outline_canvas(
    camera: EdgelessCamera,
    width: f32,
    color: Hsla,
    trace: impl FnOnce(&mut PathBuilder, &dyn Fn((f32, f32)) -> Point<Pixels>) + 'static,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let project = |(x, y)| {
                camera.world_to_screen(point(px(x), px(y)), point(px(0.0), px(0.0))) + bounds.origin
            };
            let mut path = PathBuilder::stroke(px(width));
            trace(&mut path, &project);
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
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

    #[test]
    fn outline_guards_reject_non_finite_and_bound_huge_rects() {
        let cam = EdgelessCamera::default();
        let bad_cam = EdgelessCamera {
            pan_x: f32::NAN,
            pan_y: 0.0,
            zoom: 1.0,
        };
        let color = ui::hsla(0.5, 0.5, 0.5, 1.0);
        let nan_rect = WorldRect::new(f32::NAN, 0.0, 100.0, 100.0);
        let inf_rect = WorldRect::new(0.0, 0.0, f32::INFINITY, 100.0);
        let huge_rect = WorldRect::new(-938_353_985_847_296.0, 0.0, 999_999_986_991_104.0, 80.0);

        let _ = paint_rect_outline(
            bad_cam,
            WorldRect::new(0.0, 0.0, 10.0, 10.0),
            0.0,
            1.0,
            color,
        );
        let _ = paint_rect_outline(cam, nan_rect, 0.0, 1.0, color);
        let _ = paint_rect_outline(cam, inf_rect, f32::NAN, 1.0, color);
        let _ = paint_dashed_region_outline(cam, nan_rect, 1280.0, 800.0, color);
        let _ = paint_dashed_region_outline(cam, inf_rect, 1280.0, 800.0, color);
        let _ = paint_dashed_region_outline(cam, huge_rect, f32::NAN, 800.0, color);
        let _ = paint_dashed_region_outline(
            EdgelessCamera {
                pan_x: 0.0,
                pan_y: 0.0,
                zoom: 6.0,
            },
            huge_rect,
            1280.0,
            800.0,
            color,
        );

        for (edge0, edge1) in [
            (
                -938_353_985_847_296.0_f32 * 6.0,
                61_646_001_143_808.0_f32 * 6.0,
            ),
            (-1e15_f32, 1e15_f32),
            (-1.000_000_26e18_f32, 1e18_f32),
            (-f32::MAX, f32::MAX),
        ] {
            let segs = clipped_dash_segments(edge0, edge1, -10.0, 1290.0, 6.0, 10.0);
            assert!(
                !segs.is_empty() && segs.len() <= 200,
                "expected bounded visible segments for [{edge0}, {edge1}], got {}",
                segs.len()
            );
            for (s, e) in &segs {
                assert!(s.is_finite() && e.is_finite() && *e > *s);
                assert!(*s >= -20.0 && *e <= 1290.0);
            }
        }
        let max_segs = clipped_dash_segments(0.0, f32::MAX, 0.0, f32::MAX, 6.0, 10.0);
        assert!(!max_segs.is_empty() && max_segs.len() <= 4096);
        assert!(clipped_dash_segments(f32::NAN, 100.0, 0.0, 1280.0, 6.0, 10.0).is_empty());
        assert!(clipped_dash_segments(0.0, f32::INFINITY, 0.0, 1280.0, 6.0, 10.0).is_empty());
    }
}

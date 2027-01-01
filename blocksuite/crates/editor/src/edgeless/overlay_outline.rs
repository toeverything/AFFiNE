//! Hover and selection outlines for Edgeless items.

use std::rc::Rc;

use ui::{AnyElement, Hsla, PathBuilder, Pixels, Point, canvas, point, prelude::*, px};

use super::{EdgelessCamera, SpatialItemInfo, WorldRect, rotate_point_around};

pub(super) fn paint_hover_outline(
    camera: EdgelessCamera,
    items: Rc<[SpatialItemInfo]>,
    index: usize,
    color: Hsla,
) -> AnyElement {
    let item = &items[index];
    if item.polyline.len() < 2 {
        return paint_rect_outline(camera, item.rect, item.rotate_deg, 1.0, color);
    }
    outline_canvas(camera, 1.0, color, move |path, project| {
        let mut points = items[index].polyline.iter().copied().map(project);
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
    let (cx, cy) = rect.center();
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

/// Paint a `2px` rounded dashed region-selection outline in `color` without intercepting hits.
pub(super) fn paint_dashed_region_outline(
    camera: EdgelessCamera,
    rect: WorldRect,
    viewport_width: f32,
    viewport_height: f32,
    color: Hsla,
) -> AnyElement {
    let vp_origin = point(px(0.0), px(0.0));
    let tl = camera.world_to_screen(point(px(rect.x), px(rect.y)), vp_origin);
    let br = camera.world_to_screen(point(px(rect.right()), px(rect.bottom())), vp_origin);
    let sx = f32::from(tl.x);
    let sy = f32::from(tl.y);
    let sw = (f32::from(br.x) - sx).max(1.0);
    let sh = (f32::from(br.y) - sy).max(1.0);

    let el = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x0 = f32::from(bounds.origin.x) + sx;
            let y0 = f32::from(bounds.origin.y) + sy;
            let x1 = x0 + sw;
            let y1 = y0 + sh;
            let r = 8.0_f32.min(sw * 0.5).min(sh * 0.5).max(0.0);
            let dash = 6.0_f32;
            let gap = 4.0_f32;
            let step = dash + gap;

            let mut path = PathBuilder::stroke(px(2.0));
            // Top and bottom straight edges (dashed)
            let mut x = x0 + r;
            let x_end = (x1 - r).max(x);
            while x < x_end {
                let seg_end = (x + dash).min(x_end);
                path.move_to(point(px(x), px(y0)));
                path.line_to(point(px(seg_end), px(y0)));
                path.move_to(point(px(x), px(y1)));
                path.line_to(point(px(seg_end), px(y1)));
                x += step;
            }
            // Left and right straight edges (dashed)
            let mut y = y0 + r;
            let y_end = (y1 - r).max(y);
            while y < y_end {
                let seg_end = (y + dash).min(y_end);
                path.move_to(point(px(x0), px(y)));
                path.line_to(point(px(x0), px(seg_end)));
                path.move_to(point(px(x1), px(y)));
                path.line_to(point(px(x1), px(seg_end)));
                y += step;
            }
            // Rounded corner arcs
            if r > 0.5 {
                let corners = [
                    (
                        point(px(x0), px(y0 + r)),
                        point(px(x0), px(y0)),
                        point(px(x0 + r), px(y0)),
                    ),
                    (
                        point(px(x1 - r), px(y0)),
                        point(px(x1), px(y0)),
                        point(px(x1), px(y0 + r)),
                    ),
                    (
                        point(px(x1), px(y1 - r)),
                        point(px(x1), px(y1)),
                        point(px(x1 - r), px(y1)),
                    ),
                    (
                        point(px(x0 + r), px(y1)),
                        point(px(x0), px(y1)),
                        point(px(x0), px(y1 - r)),
                    ),
                ];
                for (start, ctrl, end) in corners {
                    path.move_to(start);
                    path.curve_to(end, ctrl);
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

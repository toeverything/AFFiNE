//! Hover and selection outlines for Edgeless items.

use std::rc::Rc;

use ui::{AnyElement, Hsla, PathBuilder, Pixels, Point, canvas, point, prelude::*, px};

use super::{EdgelessCamera, SpatialItemInfo, SpatialItemKind, WorldRect, rotate_point_around};

pub(super) fn paint_hover_outline(
    camera: EdgelessCamera,
    items: Rc<[SpatialItemInfo]>,
    index: usize,
    color: Hsla,
) -> AnyElement {
    let item = &items[index];
    if item.polyline.len() < 2 {
        let title = item
            .title_pill_rect
            .filter(|_| item.kind == SpatialItemKind::Group);
        return paint_rect_outline(camera, item.rect, item.rotate_deg, title, 1.0, color);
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
    title: Option<WorldRect>,
    width: f32,
    color: Hsla,
) -> AnyElement {
    let (cx, cy) = rect.center();
    let x = rect.x;
    let right = rect.right();
    let y = rect.y;
    let bottom = rect.bottom();
    let padding = width / camera.zoom;
    let (start, end) = title.map_or((x, x), |title| {
        (
            (title.right() + padding).clamp(x, right),
            (title.x - padding).clamp(x, right),
        )
    });
    outline_canvas(camera, width, color, move |path, project| {
        let project = |x, y| project(rotate_point_around(x, y, cx, cy, rotation));
        path.move_to(project(start, y));
        for (x, y) in [(right, y), (right, bottom), (x, bottom), (x, y), (end, y)] {
            path.line_to(project(x, y));
        }
    })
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

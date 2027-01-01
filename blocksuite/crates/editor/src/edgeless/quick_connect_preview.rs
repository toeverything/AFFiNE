//! Translucent `300ms` hover ghost preview for Edgeless Quick-Connect arrows (Shape & Note).

use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, Hsla, PathBuilder, Pixels, Point, canvas, div,
    point, prelude::*, px,
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessCamera, QuickConnectDirection, SpatialItemInfo, SpatialItemKind,
    WorldRect, cloned_shape_world_rect_avoiding, rotated_bounds,
};

/// Deterministic hover dwell delay (ms) before the quick-connect ghost preview appears.
pub const QUICK_CONNECT_GHOST_DELAY_MS: f64 = 300.0;

/// Hover state tracking which quick-connect arrow is under the pointer and when hover began
/// on the deterministic scheduler clock (`now_ms`, zero wall-clock calls).
#[derive(Clone, Debug, PartialEq)]
pub struct QuickConnectHoverState {
    pub source_id: String,
    pub direction: QuickConnectDirection,
    pub hovered_since_ms: f64,
}

impl QuickConnectHoverState {
    pub fn ghost_visible(&self, now_ms: f64) -> bool {
        now_ms - self.hovered_since_ms >= QUICK_CONNECT_GHOST_DELAY_MS
    }
}

/// Build the translucent ghost preview element (target shape/note outline + connecting dashed line)
/// once the pointer has dwelled on a quick-connect arrow for at least `300ms`.
#[allow(clippy::too_many_arguments)]
pub fn build_quick_connect_ghost_preview(
    single: &SpatialItemInfo,
    painted_items: &[SpatialItemInfo],
    dir: QuickConnectDirection,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    brand: Hsla,
    panel_bg: Hsla,
) -> Option<AnyElement> {
    let vp_origin = point(px(0.0), px(0.0));
    let target_world = cloned_shape_world_rect_avoiding(
        single.rect,
        dir,
        &single.id,
        single.rotate_deg,
        painted_items,
    );
    let tl = camera.world_to_screen(point(px(target_world.x), px(target_world.y)), vp_origin);
    let br = camera.world_to_screen(
        point(px(target_world.right()), px(target_world.bottom())),
        vp_origin,
    );
    let x = f32::from(tl.x).round();
    let y = f32::from(tl.y).round();
    let w = (f32::from(br.x) - f32::from(tl.x)).max(8.0).round();
    let h = (f32::from(br.y) - f32::from(tl.y)).max(8.0).round();
    let rotated = rotated_bounds(WorldRect::new(x, y, w, h), single.rotate_deg);
    if rotated.right() < 0.0
        || rotated.bottom() < 0.0
        || rotated.x > viewport_width
        || rotated.y > viewport_height
    {
        return None;
    }

    let (sx_w, sy_w) = dir.source_world_anchor(single.rect, single.rotate_deg);
    let (tx_w, ty_w) = dir
        .opposite()
        .source_world_anchor(target_world, single.rotate_deg);
    let s_pt: Point<Pixels> = camera.world_to_screen(point(px(sx_w), px(sy_w)), vp_origin);
    let t_pt: Point<Pixels> = camera.world_to_screen(point(px(tx_w), px(ty_w)), vp_origin);
    let is_note = single.kind == SpatialItemKind::Note;
    let radius = if is_note {
        8.0 * camera.zoom.clamp(0.4, 2.0)
    } else {
        6.0 * camera.zoom.clamp(0.4, 2.0)
    };
    let ghost_fill = if is_note {
        panel_bg.opacity(0.45)
    } else {
        brand.opacity(0.12)
    };
    let ghost_border = brand.opacity(0.65);

    let line_el = (!is_note).then(|| {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let mut pb = PathBuilder::stroke(px(1.5));
                pb.move_to(point(
                    px(ox + f32::from(s_pt.x)),
                    px(oy + f32::from(s_pt.y)),
                ));
                pb.line_to(point(
                    px(ox + f32::from(t_pt.x)),
                    px(oy + f32::from(t_pt.y)),
                ));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, ghost_border);
                }
            },
        )
        .absolute()
        .inset_0()
    });

    let rotation = single.rotate_deg;
    let ghost_card = div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .snapshot(
            ui::snap_id!("edgeless.auto_complete.ghost_preview"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let (cx, cy) = (f32::from(bounds.center().x), f32::from(bounds.center().y));
                    let transform = ui::TransformationMatrix::unit()
                        .translate(point(ui::ScaledPixels(cx), ui::ScaledPixels(cy)))
                        .rotate(ui::radians(rotation.to_radians()))
                        .translate(point(ui::ScaledPixels(-cx), ui::ScaledPixels(-cy)));
                    window.with_paint_transformation(transform, |window| {
                        window.paint_quad(ui::quad(
                            Bounds::new(bounds.origin, bounds.size),
                            Corners::all(px(radius)),
                            ghost_fill,
                            Edges::all(px(1.5)),
                            ghost_border,
                            BorderStyle::Dashed,
                        ));
                    });
                },
            )
            .size_full(),
        );

    Some(
        div()
            .absolute()
            .inset_0()
            .children(line_el)
            .child(ghost_card)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_ghost_is_visible_across_each_viewport_edge() {
        let mut shape = SpatialItemInfo {
            id: "source".into(),
            kind: SpatialItemKind::Shape,
            shape_type: None,
            surface_id: None,
            rect: WorldRect::default(),
            rotate_deg: 90.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        };
        let viewport = (320.0, 300.0);
        let direction = QuickConnectDirection::North;
        let cases = [
            (-50.0, 60.0, 40.0, 180.0, -100.0, 0.0),
            (330.0, 60.0, 40.0, 180.0, 100.0, 0.0),
            (70.0, -50.0, 180.0, 40.0, 0.0, -100.0),
            (70.0, 310.0, 180.0, 40.0, 0.0, 100.0),
        ];
        for (x, y, w, h, dx, dy) in cases {
            shape.rect = WorldRect::new(x - h - 100.0, y, w, h);
            let preview = |shape: &SpatialItemInfo| {
                build_quick_connect_ghost_preview(
                    shape,
                    &[],
                    direction,
                    EdgelessCamera::default(),
                    viewport.0,
                    viewport.1,
                    Hsla::white(),
                    Hsla::white(),
                )
            };
            assert!(preview(&shape).is_some(), "edge at ({x}, {y})");
            shape.rect.x += dx;
            shape.rect.y += dy;
            assert!(preview(&shape).is_none(), "offscreen at ({x}, {y})");
        }
    }
}

//! Remote collaborator presence overlay for the Edgeless canvas:
//! real-time mouse arrow cursor, colored name pill, and `3px` colored selection outlines.

use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, Hsla, PathBuilder, ScaledPixels, SharedString,
    TransformationMatrix, canvas, div, point, prelude::*, px,
};

use crate::i18n::{Key, Locale};
use crate::theme::presence_name_tag;

use super::{EDGELESS_VIEWPORT_ID, EdgelessCamera, SpatialItemInfo, WorldRect, rotated_bounds};

/// Snapshot of one remote collaborator's Edgeless canvas presence derived from awareness.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgelessRemotePeer {
    pub client_id: u64,
    pub name: String,
    pub color: Hsla,
    pub cursor_world: Option<(f32, f32)>,
    pub selected_ids: Vec<String>,
}

/// Build deterministic screen-space overlays for all remote peers in Edgeless mode.
/// Zero work and zero elements when `peers` is empty.
pub fn build_remote_presence_overlay(
    peers: &[EdgelessRemotePeer],
    painted_items: &[SpatialItemInfo],
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    locale: Locale,
) -> Vec<AnyElement> {
    build_remote_presence_overlay_with_lookup(
        peers,
        |id| painted_items.iter().find(|item| item.id == id),
        camera,
        viewport_width,
        viewport_height,
        locale,
    )
}

pub(super) fn build_remote_presence_overlay_with_lookup<'a>(
    peers: &[EdgelessRemotePeer],
    lookup: impl Fn(&str) -> Option<&'a SpatialItemInfo>,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    locale: Locale,
) -> Vec<AnyElement> {
    if peers.is_empty() {
        return Vec::new();
    }
    let vp_origin = point(px(0.0), px(0.0));
    let mut elements = Vec::new();

    for peer in peers {
        let mut items = peer.selected_ids.iter().filter_map(|id| lookup(id));
        if let Some(first) = items.next() {
            let mut rotate = if first.surface_id.is_some() {
                first.rotate_deg
            } else {
                0.0
            };
            let mut rect = first.rect;
            if let Some(second) = items.next() {
                rect = rotated_bounds(rect, rotate);
                rotate = 0.0;
                for item in std::iter::once(second).chain(items) {
                    let angle = if item.surface_id.is_some() {
                        item.rotate_deg
                    } else {
                        0.0
                    };
                    rect = rect.union(rotated_bounds(item.rect, angle));
                }
            }
            let tl = camera.world_to_screen(point(px(rect.x), px(rect.y)), vp_origin);
            let visual = WorldRect::new(
                f32::from(tl.x),
                f32::from(tl.y),
                rect.w * camera.zoom,
                rect.h * camera.zoom,
            );
            let viewport = WorldRect::new(0.0, 0.0, viewport_width, viewport_height);
            let cover = rotated_bounds(visual, rotate);
            if viewport.intersects(cover) {
                let peer_color = peer.color;
                let zoom = camera.zoom;
                let mut outline = div()
                    .absolute()
                    .left(px(visual.x))
                    .top(px(visual.y))
                    .w(px(visual.w))
                    .h(px(visual.h))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let center = bounds.center();
                                let x = f32::from(center.x);
                                let y = f32::from(center.y);
                                let transform = TransformationMatrix::unit()
                                    .translate(point(ScaledPixels(x), ScaledPixels(y)))
                                    .rotate(ui::radians(rotate.to_radians()))
                                    .translate(point(ScaledPixels(-x), ScaledPixels(-y)));
                                window.with_paint_transformation(transform, |window| {
                                    window.paint_quad(ui::quad(
                                        bounds,
                                        Corners::all(px(4.0 * zoom)),
                                        Hsla::transparent_black(),
                                        Edges::all(px(3.0 * zoom)),
                                        peer_color,
                                        BorderStyle::Solid,
                                    ));
                                });
                            },
                        )
                        .size_full(),
                    );
                if viewport.contains_rect(cover) {
                    outline = outline.snapshot(
                        ui::snap_id!("edgeless.remote_selection.{}.{}", peer.client_id, first.id),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    );
                }
                elements.push(outline.into_any_element());
            }
        }

        // 2. Real-time remote mouse arrow cursor + colored name pill.
        if let Some((wx, wy)) = peer.cursor_world {
            let sp = camera.world_to_screen(point(px(wx), px(wy)), vp_origin);
            let cx = f32::from(sp.x).round();
            let cy = f32::from(sp.y).round();
            if cx < -16.0 || cy < -16.0 || cx > viewport_width + 16.0 || cy > viewport_height + 16.0
            {
                continue;
            }
            let peer_color = peer.color;
            let name = SharedString::from(if peer.name.is_empty() {
                Key::EditorEdgelessRemoteCursorCollaborator.t(locale)
            } else {
                peer.name.as_str()
            });
            let snap_id = ui::snap_id!("edgeless.remote_cursor.{}", peer.client_id);
            let mut label = presence_name_tag(peer_color)
                .left(px(cx + 22.0))
                .top(px(cy + 22.0))
                .px(px(3.0))
                .h(px(20.0))
                .truncate()
                .line_height(px(18.0))
                .text_size(px(12.0))
                .text_color(Hsla::white())
                .child(name.clone());
            label.style().max_size.width = Some(px(168.0).into());
            let mut cursor_el = div().absolute().left(px(cx)).top(px(cy)).child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| paint_cursor_arrow(bounds, peer_color, window),
                )
                .w(px(24.0))
                .h(px(24.0)),
            );
            if cx >= 0.0 && cy >= 0.0 && cx + 24.0 <= viewport_width && cy + 24.0 <= viewport_height
            {
                cursor_el = cursor_el
                    .snapshot(snap_id, Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")))
                    .snapshot_text(name.clone());
            }
            if cx + 22.0 >= 0.0
                && cy + 22.0 >= 0.0
                && cx + 190.0 <= viewport_width
                && cy + 42.0 <= viewport_height
            {
                label = label
                    .snapshot(
                        ui::snap_id!("edgeless.remote_cursor.{}.label", peer.client_id),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    )
                    .snapshot_text(name);
            }
            elements.push(cursor_el.into_any_element());
            elements.push(label.into_any_element());
        }
    }

    elements
}

fn paint_cursor_arrow(bounds: Bounds<ui::Pixels>, color: Hsla, window: &mut ui::Window) {
    let at = |x, y| point(bounds.origin.x + px(x), bounds.origin.y + px(y));

    // The two paths of MultiCursorDuotoneIcon in @blocksuite/icons 2.2.17.
    let outer = |path: &mut PathBuilder| {
        path.move_to(at(3.03, 5.302));
        path.cubic_bezier_to(at(5.881, 3.232), at(2.752, 3.696), at(4.44, 2.47));
        path.line_to(at(19.399, 10.372));
        path.cubic_bezier_to(at(19.071, 13.981), at(20.941, 11.187), at(20.735, 13.458));
        path.line_to(at(13.545, 15.717));
        path.cubic_bezier_to(at(12.535, 16.451), at(13.132, 15.847), at(12.774, 16.107));
        path.line_to(at(9.17, 21.174));
        path.cubic_bezier_to(at(5.636, 20.37), at(8.158, 22.595), at(5.934, 22.089));
        path.close();
    };
    let inner = |path: &mut PathBuilder| {
        path.move_to(at(3.523, 5.217));
        path.cubic_bezier_to(at(5.648, 3.674), at(3.316, 4.02), at(4.574, 3.107));
        path.line_to(at(19.166, 10.814));
        path.cubic_bezier_to(at(18.921, 13.504), at(20.315, 11.422), at(20.161, 13.114));
        path.line_to(at(13.395, 15.24));
        path.cubic_bezier_to(at(12.127, 16.161), at(12.883, 15.401), at(12.438, 15.724));
        path.line_to(at(8.764, 20.884));
        path.cubic_bezier_to(at(6.13, 20.285), at(8.01, 21.943), at(6.352, 21.566));
        path.close();
    };
    for (draw, fill, stroke) in [
        (&outer as &dyn Fn(&mut PathBuilder), color, color),
        (&inner, color, ui::black().opacity(0.1)),
    ] {
        let mut path = PathBuilder::fill();
        draw(&mut path);
        if let Ok(path) = path.build() {
            window.paint_path(path, fill);
        }
        let mut path = PathBuilder::stroke(px(1.0));
        draw(&mut path);
        if let Ok(path) = path.build() {
            window.paint_path(path, stroke);
        }
    }
}

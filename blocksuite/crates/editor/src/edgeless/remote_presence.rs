//! Remote collaborator presence overlay for the Edgeless canvas:
//! real-time mouse arrow cursor, colored name pill, and `3px` colored selection outlines.

use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, FontWeight, Hsla, PathBuilder, canvas, div,
    point, prelude::*, px,
};

use crate::i18n::{Key, Locale};
use crate::theme::TYPOGRAPHY;

use super::{EDGELESS_VIEWPORT_ID, EdgelessCamera, SpatialItemInfo, rotated_bounds};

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
    if peers.is_empty() {
        return Vec::new();
    }
    let vp_origin = point(px(0.0), px(0.0));
    let mut elements = Vec::new();

    for peer in peers {
        // 1. 3px colored selection outlines around remotely selected spatial items.
        for sel_id in &peer.selected_ids {
            let Some(item) = painted_items.iter().find(|i| i.id == *sel_id) else {
                continue;
            };
            let aabb = rotated_bounds(item.rect, item.rotate_deg);
            let tl = camera.world_to_screen(point(px(aabb.x), px(aabb.y)), vp_origin);
            let br = camera.world_to_screen(point(px(aabb.right()), px(aabb.bottom())), vp_origin);
            let x = f32::from(tl.x);
            let y = f32::from(tl.y);
            let w = (f32::from(br.x) - x).max(2.0);
            let h = (f32::from(br.y) - y).max(2.0);
            if x + w < 0.0 || y + h < 0.0 || x > viewport_width || y > viewport_height {
                continue;
            }
            let peer_color = peer.color;
            let snap_id = ui::snap_id!("edgeless.remote_selection.{}.{}", peer.client_id, sel_id);
            let fully_inside =
                x >= 0.0 && y >= 0.0 && x + w <= viewport_width && y + h <= viewport_height;
            let mut outline = div()
                .absolute()
                .left(px(x.round()))
                .top(px(y.round()))
                .w(px(w.round()))
                .h(px(h.round()))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            window.paint_quad(ui::quad(
                                bounds,
                                Corners::all(px(3.0)),
                                Hsla::transparent_black(),
                                Edges::all(px(3.0)),
                                peer_color,
                                BorderStyle::Solid,
                            ));
                        },
                    )
                    .size_full(),
                );
            if fully_inside {
                outline = outline.snapshot(snap_id, Some(EDGELESS_VIEWPORT_ID));
            }
            elements.push(outline.into_any_element());

            // Small colored owner pill above the top-left corner of the selected item.
            if !peer.name.is_empty() && y >= 22.0 && x >= 0.0 && x + 80.0 <= viewport_width {
                let label = peer.name.clone();
                elements.push(
                    div()
                        .absolute()
                        .left(px(x.round()))
                        .top(px((y - 20.0).round()))
                        .px(px(6.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .bg(peer_color)
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::white())
                        .child(label)
                        .into_any_element(),
                );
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
            let name = if peer.name.is_empty() {
                Key::EditorEdgelessRemoteCursorCollaborator
                    .t(locale)
                    .to_string()
            } else {
                peer.name.clone()
            };
            let snap_id = ui::snap_id!("edgeless.remote_cursor.{}", peer.client_id);
            let fully_inside = cx >= 0.0
                && cy >= 0.0
                && cx + 96.0 <= viewport_width
                && cy + 36.0 <= viewport_height;
            let mut cursor_el = div()
                .absolute()
                .left(px(cx))
                .top(px(cy))
                .flex()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| paint_cursor_arrow(bounds, peer_color, window),
                    )
                    .w(px(16.0))
                    .h(px(18.0)),
                )
                .child(
                    div()
                        .mt(px(12.0))
                        .px(px(6.0))
                        .h(px(20.0))
                        .rounded(px(6.0))
                        .bg(peer_color)
                        .flex()
                        .items_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::white())
                        .child(name.clone()),
                );
            if fully_inside {
                cursor_el = cursor_el
                    .snapshot(snap_id, Some(EDGELESS_VIEWPORT_ID))
                    .snapshot_text(name);
            }
            elements.push(cursor_el.into_any_element());
        }
    }

    elements
}

fn paint_cursor_arrow(bounds: Bounds<ui::Pixels>, color: Hsla, window: &mut ui::Window) {
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let pts = [
        (ox + 1.0, oy + 1.0),
        (ox + 1.0, oy + 15.0),
        (ox + 5.0, oy + 11.5),
        (ox + 11.5, oy + 11.0),
    ];
    let mut fill_pb = PathBuilder::fill();
    fill_pb.move_to(point(px(pts[0].0), px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        fill_pb.line_to(point(px(x), px(y)));
    }
    fill_pb.close();
    if let Ok(path) = fill_pb.build() {
        window.paint_path(path, color);
    }
    let mut stroke_pb = PathBuilder::stroke(px(1.25));
    stroke_pb.move_to(point(px(pts[0].0), px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        stroke_pb.line_to(point(px(x), px(y)));
    }
    stroke_pb.close();
    if let Ok(path) = stroke_pb.build() {
        window.paint_path(path, Hsla::white());
    }
}

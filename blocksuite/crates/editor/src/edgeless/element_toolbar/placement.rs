//! Obstacle-aware placement for the floating Edgeless element toolbar when a connector
//! is selected, keeping the bar clear of adjacent node titles and neighboring Note cards.

use ui::{point, px};

use crate::{
    block_flow::FlowRect,
    overlays::{PlacedPopover, PopoverSide},
};

use super::{EdgelessAuthoringState, EdgelessCamera, SpatialItemKind, widgets::BAR_HEIGHT};

pub(super) fn rects_overlap(a: FlowRect, b: FlowRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn overlap_area(a: FlowRect, b: FlowRect) -> f32 {
    let w = (a.right().min(b.right()) - a.x.max(b.x)).max(0.0);
    let h = (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0.0);
    w * h
}

pub(super) fn is_connector_only_selection(authoring: &EdgelessAuthoringState) -> bool {
    let mut saw_any = false;
    for item in authoring
        .painted_items
        .iter()
        .filter(|item| authoring.selection.contains(&item.id))
    {
        if item.kind != SpatialItemKind::Connector {
            return false;
        }
        saw_any = true;
    }
    saw_any
}

fn connector_avoidance_obstacles(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport: FlowRect,
    extra_header: Option<FlowRect>,
) -> Vec<FlowRect> {
    let origin = point(px(0.0), px(0.0));
    let cull = FlowRect::new(-80.0, -80.0, viewport.w + 160.0, viewport.h + 160.0);
    let mut obstacles = Vec::new();
    for item in authoring.painted_items.iter() {
        if authoring.selection.contains(&item.id) {
            continue;
        }
        match item.kind {
            SpatialItemKind::Shape
            | SpatialItemKind::Note
            | SpatialItemKind::EdgelessText
            | SpatialItemKind::SurfaceText
            | SpatialItemKind::SurfaceBlock
            | SpatialItemKind::Brush
            | SpatialItemKind::Highlighter => {
                let tl = camera.world_to_screen(point(px(item.rect.x), px(item.rect.y)), origin);
                let br = camera
                    .world_to_screen(point(px(item.rect.right()), px(item.rect.bottom())), origin);
                let rect = FlowRect::new(
                    f32::from(tl.x),
                    f32::from(tl.y),
                    (f32::from(br.x) - f32::from(tl.x)).max(0.0),
                    (f32::from(br.y) - f32::from(tl.y)).max(0.0),
                );
                if rect.w > 0.0 && rect.h > 0.0 && rects_overlap(rect, cull) {
                    obstacles.push(rect);
                }
            }
            SpatialItemKind::Frame => {
                if let Some(pill) = item.title_pill_rect {
                    let tl = camera.world_to_screen(point(px(pill.x), px(pill.y)), origin);
                    let br =
                        camera.world_to_screen(point(px(pill.right()), px(pill.bottom())), origin);
                    let rect = FlowRect::new(
                        f32::from(tl.x) - 2.0,
                        f32::from(tl.y) - 2.0,
                        (f32::from(br.x) - f32::from(tl.x) + 4.0).max(0.0),
                        (f32::from(br.y) - f32::from(tl.y) + 4.0).max(0.0),
                    );
                    if rects_overlap(rect, cull) {
                        obstacles.push(rect);
                    }
                }
            }
            SpatialItemKind::Connector | SpatialItemKind::Group => {}
        }
    }
    if let Some(header) = extra_header
        && rects_overlap(header, cull)
    {
        obstacles.push(header);
    }
    obstacles
}

/// For a selected connector, avoid covering adjacent nodes (e.g. a node directly above the
/// connector's top port) or neighboring Note cards when a clear in-viewport slot exists.
pub(super) fn place_connector_toolbar_avoiding_obstacles(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    default_placed: PlacedPopover,
    anchor: FlowRect,
    viewport: FlowRect,
    width: f32,
    unselected_page_note_header: Option<FlowRect>,
) -> PlacedPopover {
    const GAP: f32 = 10.0;
    const EDGE: f32 = 10.0;
    const BOTTOM_CLEAR: f32 = 68.0;

    let obstacles =
        connector_avoidance_obstacles(authoring, camera, viewport, unselected_page_note_header);
    if obstacles.is_empty() {
        return default_placed;
    }
    let total_overlap =
        |r: FlowRect| -> f32 { obstacles.iter().map(|obs| overlap_area(r, *obs)).sum() };
    let safe_bottom = viewport.bottom() - BOTTOM_CLEAR;
    if total_overlap(default_placed.rect) == 0.0 && default_placed.rect.bottom() <= safe_bottom {
        return default_placed;
    }

    let min_x = viewport.x + EDGE;
    let max_x = (viewport.right() - EDGE - width).max(min_x);
    let min_y = viewport.y + EDGE;
    let abs_max_y = (viewport.bottom() - EDGE - BAR_HEIGHT).max(min_y);
    let safe_max_y = (safe_bottom - BAR_HEIGHT).clamp(min_y, abs_max_y);
    if min_x > max_x || min_y > abs_max_y {
        return default_placed;
    }

    let anchor_cx = anchor.x + anchor.w * 0.5;
    let anchor_cy = anchor.y + anchor.h * 0.5;
    let x_start = anchor.x.clamp(min_x, max_x).round();
    let x_center = (anchor_cx - width * 0.5).clamp(min_x, max_x).round();
    let above_y = (anchor.y - GAP - BAR_HEIGHT).round();
    let below_y = (anchor.bottom() + GAP).round();
    let side_y = (anchor_cy - BAR_HEIGHT * 0.5)
        .clamp(min_y, safe_max_y)
        .round();

    let mut candidates = Vec::with_capacity(16);
    candidates.push(default_placed);
    let mut push = |x: f32, y: f32, side: PopoverSide| {
        let rx = x.round();
        let ry = y.round();
        if rx >= min_x && rx <= max_x && ry >= min_y && ry <= abs_max_y {
            candidates.push(PlacedPopover {
                rect: FlowRect::new(rx, ry, width, BAR_HEIGHT),
                side,
                flipped: side == PopoverSide::Below,
            });
        }
    };

    push(x_center, above_y, PopoverSide::Above);
    push(x_start, below_y, PopoverSide::Below);
    push(x_center, below_y, PopoverSide::Below);
    push(anchor.right() + GAP, side_y, PopoverSide::Above);
    push(anchor.x - GAP - width, side_y, PopoverSide::Above);

    let default_rect = default_placed.rect;
    let below_probe = FlowRect::new(x_start, below_y, width, BAR_HEIGHT);
    let right_probe = FlowRect::new(anchor.right() + GAP, side_y, width, BAR_HEIGHT);
    // Use the outer edges of obstacles at each probe. Candidate count stays
    // bounded even when every item overlaps the connector.
    let edges = |probe: FlowRect| {
        obstacles
            .iter()
            .copied()
            .filter(|&obs| rects_overlap(probe, obs))
            .reduce(|a, b| {
                let x = a.x.min(b.x);
                let y = a.y.min(b.y);
                FlowRect::new(
                    x,
                    y,
                    a.right().max(b.right()) - x,
                    a.bottom().max(b.bottom()) - y,
                )
            })
    };
    if let Some(obs) = edges(default_rect) {
        let lift_y = obs.y - GAP - BAR_HEIGHT;
        push(x_start, lift_y, PopoverSide::Above);
        push(x_center, lift_y, PopoverSide::Above);
        push(obs.x - GAP - width, above_y, PopoverSide::Above);
        push(obs.right() + GAP, above_y, PopoverSide::Above);
    }
    if let Some(obs) = edges(below_probe) {
        let drop_y = obs.bottom() + GAP;
        push(x_center, drop_y, PopoverSide::Below);
        push(x_start, drop_y, PopoverSide::Below);
    }
    if let Some(obs) = edges(right_probe) {
        push(obs.right() + GAP, side_y, PopoverSide::Above);
    }
    push(x_start, min_y, PopoverSide::Above);
    push(x_start, safe_max_y, PopoverSide::Below);
    push(x_center, safe_max_y, PopoverSide::Below);

    candidates
        .into_iter()
        .min_by_key(|cand| {
            let bottom_pen = i64::from(cand.rect.bottom() > safe_bottom);
            let overlap = (total_overlap(cand.rect) * 10.0).round() as i64;
            let self_overlap = (overlap_area(cand.rect, anchor) * 10.0).round() as i64;
            let dx = (cand.rect.x + cand.rect.w * 0.5) - anchor_cx;
            let dy = (cand.rect.y + cand.rect.h * 0.5) - anchor_cy;
            let dist = ((dx * dx + dy * dy).sqrt() * 10.0).round() as i64;
            (bottom_pen, overlap, self_overlap, dist)
        })
        .unwrap_or(default_placed)
}

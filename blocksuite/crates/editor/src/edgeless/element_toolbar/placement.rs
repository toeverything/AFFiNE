//! Obstacle-aware placement for the floating Edgeless element toolbar when a connector
//! is selected, keeping the bar clear of adjacent node titles and neighboring Note cards.

use ui::{point, px};

use crate::{
    block_flow::FlowRect,
    overlays::{PlacedPopover, Placement, PopoverSide, place_popover},
};

use super::{EdgelessAuthoringState, EdgelessCamera, SpatialItemKind};

struct ProjectedFrame {
    top_band: FlowRect,
    clear_top: f32,
    pill: Option<FlowRect>,
}

fn project_frame_obstacles(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
) -> Vec<ProjectedFrame> {
    let mut frames = Vec::new();
    for item in authoring.painted_items.iter() {
        let has_external_title = item.kind == SpatialItemKind::Frame
            || (item.kind == SpatialItemKind::Group && authoring.is_group_title_visible(&item.id));
        if !has_external_title {
            continue;
        }
        let ftl = camera.world_to_screen(point(px(item.rect.x), px(item.rect.y)), vp_origin);
        let fbr = camera.world_to_screen(
            point(px(item.rect.right()), px(item.rect.bottom())),
            vp_origin,
        );
        let fx0 = f32::from(ftl.x);
        let fy0 = f32::from(ftl.y);
        let fx1 = f32::from(fbr.x);
        let top_band = FlowRect::new(fx0, fy0 - 4.0, (fx1 - fx0).max(0.0), 40.0);
        let mut clear_top = fy0;
        let pill = item.title_pill_rect.map(|pill| {
            let ptl = camera.world_to_screen(point(px(pill.x), px(pill.y)), vp_origin);
            let pbr = camera.world_to_screen(point(px(pill.right()), px(pill.bottom())), vp_origin);
            let pill_top = f32::from(ptl.y);
            clear_top = clear_top.min(pill_top);
            FlowRect::new(
                f32::from(ptl.x) - 2.0,
                pill_top - 2.0,
                (f32::from(pbr.x) - f32::from(ptl.x) + 4.0).max(0.0),
                (f32::from(pbr.y) - pill_top + 4.0).max(0.0),
            )
        });
        frames.push(ProjectedFrame {
            top_band,
            clear_top,
            pill,
        });
    }
    frames
}

fn frame_clear_top_in(frames: &[ProjectedFrame], rect: FlowRect) -> Option<f32> {
    let mut min_clear_y: Option<f32> = None;
    for frame in frames {
        let collides = rects_overlap(rect, frame.top_band)
            || frame.pill.is_some_and(|pill| rects_overlap(rect, pill));
        if collides {
            min_clear_y = Some(min_clear_y.map_or(frame.clear_top, |cur| cur.min(frame.clear_top)));
        }
    }
    min_clear_y
}

fn colliding_pill_in(frames: &[ProjectedFrame], rect: FlowRect) -> Option<FlowRect> {
    let mut merged: Option<FlowRect> = None;
    for frame in frames {
        let Some(pill) = frame.pill.filter(|pill| rects_overlap(rect, *pill)) else {
            continue;
        };
        merged = Some(match merged {
            None => pill,
            Some(cur) => {
                let x = cur.x.min(pill.x);
                let y = cur.y.min(pill.y);
                FlowRect::new(
                    x,
                    y,
                    cur.right().max(pill.right()) - x,
                    cur.bottom().max(pill.bottom()) - y,
                )
            }
        });
    }
    merged
}

/// Place the floating toolbar with `top-start` horizontal alignment (or centered when `centered`),
/// flipping below when near the top edge and clearing any colliding Frame title pills.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_toolbar_rect(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
    anchor: FlowRect,
    bar_size: (f32, f32),
    vp_rect: FlowRect,
    unselected_page_note_header: Option<FlowRect>,
    centered: bool,
) -> PlacedPopover {
    let place = |a: FlowRect| -> PlacedPopover {
        let mut p = place_popover(
            a,
            bar_size,
            vp_rect,
            Placement::Above,
            ui::Direction::Ltr,
            10.0,
            10.0,
        );
        if !centered {
            let max_x = (vp_rect.right() - bar_size.0 - 10.0).max(vp_rect.x + 10.0);
            p.rect.x = a.x.clamp(vp_rect.x + 10.0, max_x).round();
        }
        p
    };
    let mut placed = place(anchor);
    let frames = project_frame_obstacles(authoring, camera, vp_origin);
    if frames.is_empty() {
        return placed;
    }
    if let Some(clear_top) = frame_clear_top_in(&frames, placed.rect)
        && clear_top < anchor.y
    {
        let lift = anchor.y - clear_top;
        let lifted = FlowRect::new(anchor.x, clear_top, anchor.w, anchor.h + lift);
        placed = place(lifted);
    }
    let Some(initial_pill) = colliding_pill_in(&frames, placed.rect) else {
        return placed;
    };

    const EDGE: f32 = 10.0;
    const MAX_HORIZONTAL_STEPS: usize = 4;
    let min_x = vp_rect.x + EDGE;
    let max_x = (vp_rect.right() - EDGE - bar_size.0).max(min_x);
    let min_y = vp_rect.y + EDGE;
    let max_y = (vp_rect.bottom() - EDGE - bar_size.1).max(min_y);

    // Try stepping rightward, then leftward, across up to 4 side-by-side Frame title pills.
    for step_right in [true, false] {
        let mut pill = initial_pill;
        for _ in 0..MAX_HORIZONTAL_STEPS {
            let rx = if step_right {
                (pill.right() + EDGE).round()
            } else {
                (pill.x - EDGE - bar_size.0).round()
            };
            if rx < min_x || rx > max_x {
                break;
            }
            let candidate = FlowRect::new(rx, placed.rect.y, bar_size.0, bar_size.1);
            match colliding_pill_in(&frames, candidate) {
                None => {
                    placed.rect = candidate;
                    return placed;
                }
                Some(next_pill) => pill = next_pill,
            }
        }
    }

    // Narrow viewports where neither side fits: drop below the pill while avoiding Frame top
    // borders and any unselected Page Note header.
    let mut y_candidates = [None; 4];
    let mut count = 0;
    let mut push_y = |y: f32| {
        let ry = y.round();
        if ry >= min_y && ry <= max_y && !y_candidates[..count].contains(&Some(ry)) && count < 4 {
            y_candidates[count] = Some(ry);
            count += 1;
        }
    };
    let pill_below = initial_pill.bottom() + EDGE;
    push_y(pill_below);
    let probe = FlowRect::new(placed.rect.x, pill_below.round(), bar_size.0, bar_size.1);
    if let Some(top_band_bottom) = frames
        .iter()
        .filter(|f| rects_overlap(probe, f.top_band))
        .map(|f| f.top_band.bottom())
        .reduce(f32::max)
    {
        push_y(top_band_bottom + EDGE);
    }
    if let Some(note_hdr) = unselected_page_note_header {
        push_y(note_hdr.bottom() + EDGE);
    }

    let mut pill_only_fallback = None;
    for ry in y_candidates.into_iter().flatten() {
        let candidate = FlowRect::new(placed.rect.x, ry, bar_size.0, bar_size.1);
        if colliding_pill_in(&frames, candidate).is_some() {
            continue;
        }
        let clears_bands = frame_clear_top_in(&frames, candidate).is_none();
        let clears_note =
            unselected_page_note_header.is_none_or(|note_hdr| !rects_overlap(candidate, note_hdr));
        if clears_bands && clears_note {
            placed.rect = candidate;
            placed.side = PopoverSide::Below;
            placed.flipped = true;
            return placed;
        }
        if clears_note {
            pill_only_fallback.get_or_insert(candidate);
        }
    }
    if let Some(candidate) = pill_only_fallback {
        placed.rect = candidate;
        placed.side = PopoverSide::Below;
        placed.flipped = true;
    }
    placed
}

/// Return the top edge to clear when a toolbar overlaps a Frame title or its top border.
pub(super) fn frame_title_clear_top(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    vp_origin: ui::Point<ui::Pixels>,
    rect: FlowRect,
) -> Option<f32> {
    let frames = project_frame_obstacles(authoring, camera, vp_origin);
    frame_clear_top_in(&frames, rect)
}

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
            | SpatialItemKind::SurfaceCard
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
            SpatialItemKind::Frame | SpatialItemKind::Group => {
                let show_pill = item.kind == SpatialItemKind::Frame
                    || authoring.is_group_title_visible(&item.id);
                if show_pill && let Some(pill) = item.title_pill_rect {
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
            SpatialItemKind::Connector => {}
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
#[allow(clippy::too_many_arguments)]
pub(super) fn place_connector_toolbar_avoiding_obstacles(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    default_placed: PlacedPopover,
    anchor: FlowRect,
    viewport: FlowRect,
    width: f32,
    bar_height: f32,
    unselected_page_note_header: Option<FlowRect>,
) -> PlacedPopover {
    const GAP: f32 = 10.0;
    const EDGE: f32 = 10.0;

    let obstacles =
        connector_avoidance_obstacles(authoring, camera, viewport, unselected_page_note_header);
    if obstacles.is_empty() {
        return default_placed;
    }
    let total_overlap =
        |r: FlowRect| -> f32 { obstacles.iter().map(|obs| overlap_area(r, *obs)).sum() };
    let safe_bottom = viewport.bottom() - EDGE;
    if total_overlap(default_placed.rect) == 0.0 && default_placed.rect.bottom() <= safe_bottom {
        return default_placed;
    }

    let min_x = viewport.x + EDGE;
    let max_x = (viewport.right() - EDGE - width).max(min_x);
    let min_y = viewport.y + EDGE;
    let abs_max_y = (viewport.bottom() - EDGE - bar_height).max(min_y);
    let safe_max_y = (safe_bottom - bar_height).clamp(min_y, abs_max_y);
    if min_x > max_x || min_y > abs_max_y {
        return default_placed;
    }

    let anchor_cx = anchor.x + anchor.w * 0.5;
    let anchor_cy = anchor.y + anchor.h * 0.5;
    let x_start = anchor.x.clamp(min_x, max_x).round();
    let x_center = (anchor_cx - width * 0.5).clamp(min_x, max_x).round();
    let above_y = (anchor.y - GAP - bar_height).round();
    let below_y = (anchor.bottom() + GAP).round();
    let side_y = (anchor_cy - bar_height * 0.5)
        .clamp(min_y, safe_max_y)
        .round();

    let mut candidates = Vec::with_capacity(16);
    candidates.push(default_placed);
    let mut push = |x: f32, y: f32, side: PopoverSide| {
        let rx = x.round();
        let ry = y.round();
        if rx >= min_x && rx <= max_x && ry >= min_y && ry <= abs_max_y {
            candidates.push(PlacedPopover {
                rect: FlowRect::new(rx, ry, width, bar_height),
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
    let below_probe = FlowRect::new(x_start, below_y, width, bar_height);
    let right_probe = FlowRect::new(anchor.right() + GAP, side_y, width, bar_height);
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
        let lift_y = obs.y - GAP - bar_height;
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

#[allow(clippy::too_many_arguments)]
pub(super) fn place_element_toolbar_inner(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    anchor: FlowRect,
    header: Option<FlowRect>,
    unselected_page_note_header: Option<FlowRect>,
    viewport: FlowRect,
    width: f32,
    bar_height: f32,
    is_locked: bool,
) -> Option<PlacedPopover> {
    let vp_origin = point(px(0.0), px(0.0));
    let mut placed = place_toolbar_rect(
        authoring,
        camera,
        vp_origin,
        anchor,
        (width, bar_height),
        viewport,
        unselected_page_note_header,
        is_locked,
    );
    if is_connector_only_selection(authoring) {
        placed = place_connector_toolbar_avoiding_obstacles(
            authoring,
            camera,
            placed,
            anchor,
            viewport,
            width,
            bar_height,
            unselected_page_note_header,
        );
    }
    let Some(header) = header.filter(|header| rects_overlap(*header, placed.rect)) else {
        return Some(placed);
    };

    const EDGE_MARGIN: f32 = 10.0;
    let top = viewport.y + EDGE_MARGIN;
    let bottom = viewport.bottom() - EDGE_MARGIN - bar_height;
    if top > bottom {
        return is_locked.then_some(placed);
    }

    let visible_top = header.y.max(viewport.y);
    let visible_bottom = header.bottom().min(viewport.bottom());
    let side_y = ((visible_top + visible_bottom - bar_height) / 2.0)
        .clamp(top, bottom)
        .round();
    let beside =
        [header.right() + EDGE_MARGIN, header.x - EDGE_MARGIN - width].map(|x| PlacedPopover {
            rect: FlowRect::new(x.round(), side_y, width, bar_height),
            ..placed
        });

    let (positions, side) = match placed.side {
        PopoverSide::Above => ([Some(bottom), None], PopoverSide::Below),
        PopoverSide::Below => ([Some(top), None], PopoverSide::Above),
    };
    let opposite = positions.into_iter().flatten().map(|y| PlacedPopover {
        rect: FlowRect::new(placed.rect.x, y.round(), width, bar_height),
        side,
        flipped: side == PopoverSide::Below,
    });

    let mut fallback = None;
    for candidate in beside.into_iter().chain(opposite) {
        let rect = candidate.rect;
        if rect.x < viewport.x + EDGE_MARGIN
            || rect.right() > viewport.right() - EDGE_MARGIN
            || rect.y < top
            || rect.y > bottom
            || rects_overlap(header, rect)
        {
            continue;
        }
        if frame_title_clear_top(authoring, camera, vp_origin, rect).is_none() {
            return Some(candidate);
        }
        fallback.get_or_insert(candidate);
    }

    // Keep the unlock button available even when the header fills the viewport.
    fallback.or(is_locked.then_some(placed))
}

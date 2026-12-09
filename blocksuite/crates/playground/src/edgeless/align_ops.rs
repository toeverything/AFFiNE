//! Multi-select alignment, distribution, and automatic layout for Edgeless items (single undo step).

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceConnector, SurfaceElementKind, SurfaceStroke},
    schema::map_array_any,
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    AlignOp, DragItemInitial, SpatialItemInfo, SpatialItemKind, WorldRect, find_surface_element,
    gestures::write_item_delta, parse_xywh, rotated_bounds,
};

const ALIGN_HEIGHT: f32 = 200.0;
const ALIGN_PADDING: f32 = 20.0;
const ALIGN_COLUMNS: usize = 4;

fn scales_with_resize(item: &SpatialItemInfo, snapshot: &PageSnapshot) -> bool {
    matches!(
        item.kind,
        SpatialItemKind::Note | SpatialItemKind::EdgelessText
    ) || (item.kind == SpatialItemKind::SurfaceBlock
        && snapshot
            .block(&item.id)
            .is_some_and(|node| !matches!(node.content, BlockContent::Image { .. })))
}

fn free_connector<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<&'a SurfaceConnector> {
    let (_, element) = find_surface_element(snapshot, id)?;
    let SurfaceElementKind::Connector(connector) = &element.kind else {
        return None;
    };
    [&connector.source, &connector.target]
        .into_iter()
        .all(|end| end.id.as_deref().is_none_or(str::is_empty) && end.position.is_some())
        .then_some(connector)
}

fn stroke_element<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<&'a SurfaceStroke> {
    let (_, element) = find_surface_element(snapshot, id)?;
    match &element.kind {
        SurfaceElementKind::Brush(stroke) | SurfaceElementKind::Highlighter(stroke) => Some(stroke),
        _ => None,
    }
}

fn stroke_old_size(stroke: &SurfaceStroke, original: WorldRect) -> (f64, f64) {
    if stroke.xywh[2].is_finite()
        && stroke.xywh[2] > 0.0
        && stroke.xywh[3].is_finite()
        && stroke.xywh[3] > 0.0
    {
        (stroke.xywh[2], stroke.xywh[3])
    } else {
        (f64::from(original.w), f64::from(original.h))
    }
}

/// Scale stroke-local points into `new_size` while keeping the `line_width * 0.5` outer inset
/// constant, matching BlockSuite `transformPointsToNewBound` and guarding degenerate spans.
fn scale_stroke_points(
    stroke: &SurfaceStroke,
    old_size: (f64, f64),
    new_size: (f64, f64),
) -> Vec<[f64; 3]> {
    let half = if stroke.line_width.is_finite() && stroke.line_width > 0.0 {
        stroke.line_width * 0.5
    } else {
        0.0
    };
    let margin = half * 2.0;
    let old_w = (old_size.0 - margin).max(1.0);
    let old_h = (old_size.1 - margin).max(1.0);
    let new_w = (new_size.0 - margin).max(1.0);
    let new_h = (new_size.1 - margin).max(1.0);
    stroke
        .points
        .iter()
        .map(|&[px, py, pressure]| {
            [
                new_w * ((px - half) / old_w) + half,
                new_h * ((py - half) / old_h) + half,
                pressure,
            ]
        })
        .collect()
}

type AlignmentUpdate = (SpatialItemInfo, [f64; 4], WorldRect);

fn resize_and_arrange(
    items: &[SpatialItemInfo],
    snapshot: &PageSnapshot,
    updates: &mut Vec<AlignmentUpdate>,
) {
    let mut resized: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let mut rect = item.rect;
            let initial_bounds = rotated_bounds(rect, item.rotate_deg);
            if item.in_mindmap || !initial_bounds.h.is_finite() {
                return None;
            }
            if item.kind == SpatialItemKind::Connector {
                free_connector(snapshot, &item.id)?;
                return Some((index, initial_bounds, 1.0, rect.w, rect.h));
            }
            if initial_bounds.h <= 0.0 {
                return None;
            }
            let factor = ALIGN_HEIGHT / initial_bounds.h;
            let stored = if item.kind.is_block() {
                snapshot
                    .block(&item.id)
                    .and_then(|node| node.props.get("prop:xywh"))
                    .and_then(|xywh| xywh.as_str())
                    .and_then(parse_xywh)
                    .unwrap_or(rect)
            } else {
                rect
            };
            rect.w *= factor;
            rect.h *= factor;
            let width = stored.w * factor;
            let height = stored.h * factor;
            if [rect.w, rect.h, width, height, item.scale * factor]
                .into_iter()
                .any(|value| !value.is_finite())
            {
                return None;
            }
            Some((
                index,
                rotated_bounds(rect, item.rotate_deg),
                factor,
                width,
                height,
            ))
        })
        .collect();
    if resized.len() < 2 {
        return;
    }
    resized.sort_unstable_by(|a, b| {
        a.1.center()
            .1
            .total_cmp(&b.1.center().1)
            .then_with(|| a.0.cmp(&b.0))
    });
    for row in resized.chunks_mut(ALIGN_COLUMNS) {
        for index in 1..row.len() {
            let mut next = index;
            while next > 0
                && row[next]
                    .1
                    .center()
                    .0
                    .total_cmp(&row[next - 1].1.center().0)
                    .is_lt()
            {
                row.swap(next - 1, next);
                next -= 1;
            }
        }
    }
    let start = resized[0].1;
    let mut y = start.y;
    for row in resized.chunks(ALIGN_COLUMNS) {
        let mut x = start.x;
        let mut row_height = 0.0_f32;
        for &(index, bounds, factor, width, height) in row {
            let mut item = items[index].clone();
            let original = item.rect;
            item.rect.x += x - bounds.x;
            item.rect.y += y - bounds.y;
            item.rect.w *= factor;
            item.rect.h *= factor;
            if scales_with_resize(&item, snapshot) {
                item.scale *= factor;
            }
            let xywh = [item.rect.x, item.rect.y, width, height].map(f64::from);
            if matches!(
                item.kind,
                SpatialItemKind::Brush | SpatialItemKind::Highlighter
            ) && let Some(stroke) = stroke_element(snapshot, &item.id)
            {
                let scaled = scale_stroke_points(
                    stroke,
                    stroke_old_size(stroke, original),
                    (xywh[2], xywh[3]),
                );
                let [x, y, w, h] = xywh;
                let cx = x + w * 0.5;
                let cy = y + h * 0.5;
                let (sin, cos) = f64::from(item.rotate_deg).to_radians().sin_cos();
                item.polyline = scaled
                    .iter()
                    .map(|&[px, py, _]| {
                        let dx = (x + px) - cx;
                        let dy = (y + py) - cy;
                        (
                            (cx + dx * cos - dy * sin) as f32,
                            (cy + dx * sin + dy * cos) as f32,
                        )
                    })
                    .collect();
            } else {
                for (px, py) in &mut item.polyline {
                    *px = item.rect.x + (*px - original.x) * factor;
                    *py = item.rect.y + (*py - original.y) * factor;
                }
            }
            updates.push((item, xywh, original));
            x += bounds.w + ALIGN_PADDING;
            row_height = row_height.max(bounds.h);
        }
        y += row_height + ALIGN_PADDING;
    }
}

impl PlaygroundView {
    /// Align or distribute the currently selected unlocked Edgeless items in one atomic undo step.
    pub(crate) fn edgeless_align_selection(&mut self, op: AlignOp, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let mut items: Vec<SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| {
                self.edgeless.authoring.selection.contains(&i.id)
                    && !i.locked
                    && (op == AlignOp::AutoResize || i.kind != SpatialItemKind::Connector)
                    && i.kind != SpatialItemKind::Group
            })
            .cloned()
            .collect();
        let min_needed = match op {
            AlignOp::DistributeH | AlignOp::DistributeV => 3,
            _ => 2,
        };
        if items.len() < min_needed {
            return false;
        }

        let min_x = items.iter().map(|i| i.rect.x).fold(f32::INFINITY, f32::min);
        let max_r = items
            .iter()
            .map(|i| i.rect.right())
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = items.iter().map(|i| i.rect.y).fold(f32::INFINITY, f32::min);
        let max_b = items
            .iter()
            .map(|i| i.rect.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let mid_x = (min_x + max_r) * 0.5;
        let mid_y = (min_y + max_b) * 0.5;

        let snapshot = self.snapshot.clone();
        let mut updates = Vec::new();
        match op {
            AlignOp::Left
            | AlignOp::CenterH
            | AlignOp::Right
            | AlignOp::Top
            | AlignOp::CenterV
            | AlignOp::Bottom => {
                for item in &items {
                    let r = item.rect;
                    let (x, y) = match op {
                        AlignOp::Left => (min_x, r.y),
                        AlignOp::CenterH => (mid_x - r.w * 0.5, r.y),
                        AlignOp::Right => (max_r - r.w, r.y),
                        AlignOp::Top => (r.x, min_y),
                        AlignOp::CenterV => (r.x, mid_y - r.h * 0.5),
                        _ => (r.x, max_b - r.h),
                    };
                    updates.push((item.clone(), [x, y, r.w, r.h].map(f64::from), r));
                }
            }
            AlignOp::DistributeH | AlignOp::DistributeV => {
                let horizontal = op == AlignOp::DistributeH;
                let start = |r: WorldRect| if horizontal { r.x } else { r.y };
                let extent = |r: WorldRect| if horizontal { r.w } else { r.h };
                items.sort_by(|a, b| start(a.rect).total_cmp(&start(b.rect)));
                let (Some(first), Some(last)) = (items.first(), items.last()) else {
                    return false;
                };
                let total: f32 = items.iter().map(|item| extent(item.rect)).sum();
                let span = (start(last.rect) + extent(last.rect) - start(first.rect)).max(total);
                let gap = (span - total) / (items.len() - 1) as f32;
                let mut position = start(first.rect);
                for item in &items {
                    let r = item.rect;
                    let (x, y) = if horizontal {
                        (position, r.y)
                    } else {
                        (r.x, position)
                    };
                    updates.push((item.clone(), [x, y, r.w, r.h].map(f64::from), r));
                    position += extent(r) + gap;
                }
            }
            AlignOp::AutoResize => {
                let Some(snapshot) = &snapshot else {
                    return false;
                };
                resize_and_arrange(&items, snapshot, &mut updates);
                if updates.is_empty() {
                    return false;
                }
            }
            AlignOp::AutoArrange => {
                items.sort_by(|a, b| {
                    a.rect
                        .y
                        .total_cmp(&b.rect.y)
                        .then_with(|| a.rect.x.total_cmp(&b.rect.x))
                });
                let cols = (items.len() as f32).sqrt().ceil().max(1.0) as usize;
                let gap = 24.0_f32;
                let mut cur_y = min_y;
                for row_items in items.chunks(cols) {
                    let mut cur_x = min_x;
                    let mut row_h = 0.0_f32;
                    for it in row_items {
                        updates.push((
                            it.clone(),
                            [
                                cur_x as f64,
                                cur_y as f64,
                                it.rect.w as f64,
                                it.rect.h as f64,
                            ],
                            it.rect,
                        ));
                        cur_x += it.rect.w + gap;
                        row_h = row_h.max(it.rect.h);
                    }
                    cur_y += row_h + gap;
                }
            }
        }

        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            let updates_clone = updates.clone();
            page.structural_edit(now_ms, move |page| {
                for (item, xywh, original) in &updates_clone {
                    if item.kind.is_block() {
                        if op == AlignOp::AutoResize
                            && snapshot
                                .as_ref()
                                .is_some_and(|snap| scales_with_resize(item, snap))
                        {
                            let scale = SessionValue::Any(Any::from(f64::from(item.scale)));
                            if item.kind == SpatialItemKind::Note {
                                page.set_note_edgeless_prop(&item.id, &["scale"], scale, now_ms)?;
                            } else {
                                page.set_block_prop(&item.id, "prop:scale", scale, now_ms)?;
                            }
                        }
                        page.set_block_xywh(&item.id, *xywh, now_ms)?;
                    } else if let Some(sid) = &item.surface_id {
                        let mut xywh = *xywh;
                        if op == AlignOp::AutoResize
                            && let Some(snap) = &snapshot
                        {
                            if item.kind == SpatialItemKind::Connector
                                && let Some(connector) = free_connector(snap, &item.id)
                            {
                                let drag = DragItemInitial {
                                    id: item.id.clone(),
                                    kind: item.kind,
                                    surface_id: Some(sid.clone()),
                                    rect: *original,
                                    rotate_deg: item.rotate_deg,
                                    points: None,
                                    connector_source: Some((None, connector.source.position)),
                                    connector_target: Some((None, connector.target.position)),
                                    connector_label_xywh: connector.label_xywh,
                                };
                                let dx = xywh[0] - f64::from(original.x);
                                let dy = xywh[1] - f64::from(original.y);
                                write_item_delta(page, &drag, (dx, dy), now_ms)?;
                                if let Some((_, element)) = find_surface_element(snap, &item.id)
                                    && let Some(stored) = element
                                        .props
                                        .get("xywh")
                                        .and_then(|value| value.as_str())
                                        .and_then(parse_xywh)
                                {
                                    xywh = [
                                        f64::from(stored.x) + dx,
                                        f64::from(stored.y) + dy,
                                        f64::from(stored.w),
                                        f64::from(stored.h),
                                    ];
                                }
                            } else if matches!(
                                item.kind,
                                SpatialItemKind::Brush | SpatialItemKind::Highlighter
                            ) && let Some(stroke) = stroke_element(snap, &item.id)
                            {
                                let points = scale_stroke_points(
                                    stroke,
                                    stroke_old_size(stroke, *original),
                                    (xywh[2], xywh[3]),
                                )
                                .into_iter()
                                .map(|[x, y, pressure]| {
                                    let mut coords = vec![Any::from(x), Any::from(y)];
                                    if !stroke.simulated_pressure {
                                        coords.push(Any::from(pressure));
                                    }
                                    Any::Array(coords)
                                })
                                .collect();
                                page.set_surface_element_field(
                                    sid,
                                    &item.id,
                                    "points",
                                    SessionValue::Any(map_array_any(points)),
                                    now_ms,
                                )?;
                            }
                        }
                        page.set_surface_element_field(
                            sid,
                            &item.id,
                            "xywh",
                            SessionValue::Any(Any::String(PageDocSession::format_xywh(xywh))),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            // Keep `painted_items` rects in sync so chained align/distribute calls in the
            // same tick read fresh coordinates before the next paint pass.
            let mut next_painted: Vec<SpatialItemInfo> =
                self.edgeless.authoring.painted_items.to_vec();
            for (item, xywh, _) in &updates {
                if let Some(p) = next_painted.iter_mut().find(|p| p.id == item.id) {
                    p.scale = item.scale;
                    if op == AlignOp::AutoResize {
                        p.polyline.clone_from(&item.polyline);
                    }
                    p.rect = if op == AlignOp::AutoResize {
                        item.rect
                    } else {
                        WorldRect::new(
                            xywh[0] as f32,
                            xywh[1] as f32,
                            xywh[2] as f32,
                            xywh[3] as f32,
                        )
                    };
                }
            }
            self.edgeless.authoring.painted_items = next_painted.into();
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }
}

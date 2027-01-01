//! Multi-select alignment, distribution, and automatic layout for Edgeless items (single undo step).

use std::collections::HashSet;

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceConnector, SurfaceElementKind, SurfaceStroke},
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    AlignOp, CanvasCardScale, DragItemInitial, SpatialItemInfo, SpatialItemKind, WorldRect,
    find_surface_element, gestures::write_item_delta, parse_xywh, rotated_bounds,
};

/// One frame write: the surface of a canvas element (`None` for a block), its ID, and the frame.
pub(super) type XywhWrite<'a> = (Option<&'a str>, &'a str, [f64; 4]);

/// Collect the frames for `set_spatial_xywh_batch_undo_step`. Returns `None` when there is no
/// item, a target repeats, an element has no surface, or a frame is not finite.
pub(super) fn direct_xywh_writes<'a>(
    items: impl Iterator<Item = (SpatialItemKind, Option<&'a str>, &'a str, [f64; 4])>,
) -> Option<Vec<XywhWrite<'a>>> {
    let mut seen = HashSet::new();
    let writes = items
        .map(|(kind, surface_id, id, xywh)| {
            let surface_id = if kind.is_block() {
                None
            } else {
                Some(surface_id?)
            };
            (xywh.iter().all(|v| v.is_finite()) && seen.insert((surface_id, id)))
                .then_some((surface_id, id, xywh))
        })
        .collect::<Option<Vec<_>>>()?;
    (!writes.is_empty()).then_some(writes)
}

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

pub(crate) fn stroke_element<'a>(
    snapshot: &'a PageSnapshot,
    id: &str,
) -> Option<&'a SurfaceStroke> {
    let (_, element) = find_surface_element(snapshot, id)?;
    match &element.kind {
        SurfaceElementKind::Brush(stroke) | SurfaceElementKind::Highlighter(stroke) => Some(stroke),
        _ => None,
    }
}

/// Scale stroke-local points into `new_size` while keeping the `line_width * 0.5` outer inset
/// constant, matching BlockSuite `transformPointsToNewBound` and guarding degenerate spans.
pub(crate) fn scale_stroke_points(stroke: &SurfaceStroke, new_size: (f64, f64)) -> Vec<[f64; 3]> {
    let half = if stroke.line_width.is_finite() && stroke.line_width > 0.0 {
        stroke.line_width * 0.5
    } else {
        0.0
    };
    let margin = half * 2.0;
    let old_w = (stroke.xywh[2] - margin).max(1.0);
    let old_h = (stroke.xywh[3] - margin).max(1.0);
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

/// Encode scaled stroke-local points into the CRDT `points` array, preserving `simulated_pressure`.
pub(crate) fn stroke_points_to_any(points: Vec<[f64; 3]>, simulated_pressure: bool) -> Any {
    let encoded = points
        .into_iter()
        .map(|[x, y, pressure]| {
            let mut coords = vec![Any::from(x), Any::from(y)];
            if !simulated_pressure {
                coords.push(Any::from(pressure));
            }
            Any::Array(coords)
        })
        .collect();
    Any::Array(encoded)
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
                let scaled = scale_stroke_points(stroke, (xywh[2], xywh[3]));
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
        if items.iter().any(|i| {
            !i.rect.x.is_finite()
                || !i.rect.y.is_finite()
                || !i.rect.w.is_finite()
                || !i.rect.h.is_finite()
                || !i.rect.right().is_finite()
                || !i.rect.bottom().is_finite()
        }) {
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
                let Some(snapshot) = self.snapshot.as_deref() else {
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

        if updates
            .iter()
            .any(|(_, xywh, _)| !xywh.iter().all(|v| v.is_finite()))
        {
            return false;
        }
        let now_ms = self.now_ms(cx) as u64;
        let writes = (op != AlignOp::AutoResize)
            .then(|| {
                direct_xywh_writes(updates.iter().map(|(item, xywh, _)| {
                    (
                        item.kind,
                        item.surface_id.as_deref(),
                        item.id.as_str(),
                        *xywh,
                    )
                }))
            })
            .flatten();
        let commit = if let Some(writes) = writes {
            self.page_mut().ok().and_then(|page| {
                page.set_spatial_xywh_batch_undo_step(&writes, now_ms)
                    .ok()
                    .flatten()
            })
        } else {
            let snapshot = self.snapshot.clone();
            self.page_mut().ok().and_then(|page| {
                page.structural_edit(now_ms, |page| {
                    for (item, xywh, original) in &updates {
                        if item.kind.is_block() {
                            if op == AlignOp::AutoResize
                                && let Some(snap) = &snapshot
                                && scales_with_resize(item, snap)
                                && !matches!(
                                    snap.block(&item.id).and_then(CanvasCardScale::for_block),
                                    Some(CanvasCardScale::Style { .. })
                                )
                            {
                                let scale = SessionValue::Any(Any::from(f64::from(item.scale)));
                                if item.kind == SpatialItemKind::Note {
                                    page.set_note_edgeless_prop(
                                        &item.id,
                                        &["scale"],
                                        scale,
                                        now_ms,
                                    )?;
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
                                        scale: item.scale,
                                        flavour: None,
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
                                    let points = stroke_points_to_any(
                                        scale_stroke_points(stroke, (xywh[2], xywh[3])),
                                        stroke.simulated_pressure,
                                    );
                                    page.set_surface_element_field(
                                        sid,
                                        &item.id,
                                        "points",
                                        SessionValue::Any(points),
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
            })
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::edgeless_toolbar_tests::start_edgeless_toolbar_view;

    #[test]
    fn direct_xywh_writes_accepts_only_distinct_finite_targets() {
        use SpatialItemKind::{Note, Shape};
        let xywh = [1.0, 2.0, 3.0, 4.0];
        for (items, expected) in [
            (vec![], None),
            (
                vec![
                    (Note, Some("surf"), "a", xywh),
                    (Shape, Some("surf"), "a", xywh),
                ],
                Some(vec![(None, "a", xywh), (Some("surf"), "a", xywh)]),
            ),
            (
                vec![
                    (Shape, Some("surf"), "a", xywh),
                    (Shape, Some("surf"), "a", xywh),
                ],
                None,
            ),
            (vec![(Shape, None, "a", xywh)], None),
            (vec![(Note, None, "a", [1.0, f64::NAN, 3.0, 4.0])], None),
            (
                vec![(Note, None, "a", [1.0, 2.0, f64::INFINITY, 4.0])],
                None,
            ),
        ] {
            assert_eq!(direct_xywh_writes(items.into_iter()), expected);
        }
    }

    #[test]
    fn align_and_distribute_write_directly_and_match_the_structural_edit() {
        use AlignOp::{AutoResize, Bottom, CenterV, DistributeH, Left};

        type Frames = [(&'static str, [f64; 4]); 4];
        let (_, app, win, headless) = start_edgeless_toolbar_view();
        let (guid, base, base_state) = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    let page = view.page().unwrap();
                    (
                        page.guid().to_owned(),
                        page.encode_update_v1().unwrap(),
                        page.encode_state_vector_v1().unwrap(),
                    )
                })
            })
            .unwrap();
        let load = || {
            let mut page = PageDocSession::new(guid.as_str(), 42).unwrap();
            page.apply_remote_update_v1(&base).unwrap();
            page
        };
        let open = || {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    *view.page_mut().unwrap() = load();
                    view.refresh_document();
                    let ids = ["shape-a", "shape-b", "shape-c", "frame-empty"];
                    view.edgeless_set_selection(ids.map(str::to_owned), cx);
                })
            })
            .unwrap();
            headless.request_frame();
        };

        // The second command of each pair runs before the next frame.
        let chains: [[(AlignOp, Frames); 2]; 2] = [
            [
                (
                    Left,
                    [
                        ("shape-a", [420.0, 160.0, 150.0, 84.0]),
                        ("shape-b", [420.0, 180.0, 150.0, 84.0]),
                        ("shape-c", [420.0, 140.0, 140.0, 84.0]),
                        ("frame-empty", [420.0, 440.0, 220.0, 110.0]),
                    ],
                ),
                (
                    Bottom,
                    [
                        ("shape-a", [420.0, 466.0, 150.0, 84.0]),
                        ("shape-b", [420.0, 466.0, 150.0, 84.0]),
                        ("shape-c", [420.0, 466.0, 140.0, 84.0]),
                        ("frame-empty", [420.0, 440.0, 220.0, 110.0]),
                    ],
                ),
            ],
            [
                (
                    DistributeH,
                    [
                        ("shape-a", [420.0, 160.0, 150.0, 84.0]),
                        ("shape-b", [590.0, 180.0, 150.0, 84.0]),
                        ("shape-c", [760.0, 140.0, 140.0, 84.0]),
                        ("frame-empty", [920.0, 440.0, 220.0, 110.0]),
                    ],
                ),
                (
                    CenterV,
                    [
                        ("shape-a", [420.0, 303.0, 150.0, 84.0]),
                        ("shape-b", [590.0, 303.0, 150.0, 84.0]),
                        ("shape-c", [760.0, 303.0, 140.0, 84.0]),
                        ("frame-empty", [920.0, 290.0, 220.0, 110.0]),
                    ],
                ),
            ],
        ];
        for chain in chains {
            open();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let mut twin = load();
                    // Map values have no fixed key order in a full update, so this compares
                    // every byte that the edits added. The snapshots cover the full page.
                    let same = |page: &PageDocSession, twin: &PageDocSession, step: &str| {
                        assert_eq!(
                            page.encode_diff_v1(&base_state).unwrap(),
                            twin.encode_diff_v1(&base_state).unwrap(),
                            "{step}"
                        );
                        assert_eq!(
                            page.read_page_snapshot().unwrap(),
                            twin.read_page_snapshot().unwrap(),
                            "{step}"
                        );
                    };
                    for (op, frames) in chain {
                        assert!(view.edgeless_align_selection(op, cx));
                        twin.structural_edit(1_000, |page| {
                            for (id, xywh) in frames {
                                if id == "frame-empty" {
                                    page.set_block_xywh(id, xywh, 1_000)?;
                                } else {
                                    let xywh = Any::String(PageDocSession::format_xywh(xywh));
                                    let value = SessionValue::Any(xywh);
                                    page.set_surface_element_field(
                                        "surf", id, "xywh", value, 1_000,
                                    )?;
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                        let page = view.page().unwrap();
                        assert!(!page.has_validation_shadow(), "{op:?}");
                        same(page, &twin, &format!("{op:?}"));
                        assert_eq!(
                            view.page_snapshot().unwrap(),
                            &twin.read_page_snapshot().unwrap()
                        );
                    }
                    let page = view.page_mut().unwrap();
                    for step in ["undo", "undo", "redo", "redo"] {
                        let run = if step == "undo" {
                            PageDocSession::undo
                        } else {
                            PageDocSession::redo
                        };
                        assert_eq!(
                            run(page).unwrap().map(|commit| commit.update),
                            run(&mut twin).unwrap().map(|commit| commit.update)
                        );
                        same(page, &twin, step);
                    }
                })
            })
            .unwrap();
        }

        open();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert!(view.edgeless_align_selection(AutoResize, cx));
                assert!(view.page().unwrap().has_validation_shadow());
            })
        })
        .unwrap();
    }

    #[test]
    fn align_selection_rejects_non_finite_coordinates_without_mutation() {
        use blocksuite_editor::edgeless::WorldRect;
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, SurfaceElementSpec},
        };
        use ui::{AppContext, Application, HeadlessPlatform};

        let app =
            Application::with_platform(HeadlessPlatform::new(800, 600, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |v, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                let snap = page.read_page_snapshot().unwrap();
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                    .map(|n| n.id.clone())
                    .unwrap_or_else(|| {
                        page.add_block("surf-al", BlockSpec::Surface, Some(&root_id), None, 1)
                            .unwrap();
                        "surf-al".into()
                    });
                for (id, x) in [("a", 0), ("b", 200)] {
                    page.add_surface_element(
                        &surf_id,
                        id,
                        "a0",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: format!("[{x},10,100,80]"),
                            seed: 1,
                            filled: true,
                            text: None,
                        },
                        2,
                    )
                    .unwrap();
                }
                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(std::sync::Arc::new);
                let sv_before = v.page().unwrap().encode_state_vector_v1().unwrap();
                let make_item = |id: &str, x: f32| super::SpatialItemInfo {
                    id: id.into(),
                    kind: SpatialItemKind::Shape,
                    shape_type: None,
                    surface_id: Some(surf_id.clone()),
                    rect: WorldRect::new(x, 10.0, 100.0, 80.0),
                    rotate_deg: 0.0,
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
                v.edgeless.authoring.painted_items =
                    std::rc::Rc::from([make_item("a", f32::NAN), make_item("b", 200.0)]);
                v.edgeless.authoring.selection =
                    std::collections::BTreeSet::from(["a".to_string(), "b".to_string()]);
                for op in [AlignOp::Left, AlignOp::Top] {
                    assert!(
                        !v.edgeless_align_selection(op, cx),
                        "non-finite alignment ({op:?}) must be rejected without mutating CRDT"
                    );
                }
                assert_eq!(
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    sv_before
                );
            });
        });
    }
}

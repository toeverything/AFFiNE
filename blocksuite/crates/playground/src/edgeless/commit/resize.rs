use blocksuite_playground_doc::{
    read::BlockContent, schema::ConnectorEndpointSpec, session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    edgeless::{
        CanvasCardScale, DragItemInitial, EMBED_SYNCED_HEADER_HEIGHT, HandleKind, NOTE_MIN_WIDTH,
        SpatialItemKind, WorldRect,
        align_ops::{
            direct_xywh_writes, scale_stroke_points, stroke_element, stroke_points_to_any,
        },
        embed_synced_pre_fold_height, prop_f32, resized_rect_constrained, resolve_card_resize,
    },
};

impl PlaygroundView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_edgeless_resize(
        &mut self,
        handle: HandleKind,
        start_world: (f32, f32),
        current_world: (f32, f32),
        initial_box: WorldRect,
        initial: Vec<DragItemInitial>,
        shift: bool,
        rotate_deg: f32,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let min_w = if initial.len() == 1 && initial[0].kind == SpatialItemKind::Note {
            NOTE_MIN_WIDTH
        } else {
            24.0
        };
        let lock_ratio = shift
            || initial
                .iter()
                .any(|it| it.kind.locks_ratio_on_handle(handle));
        let new_box = resized_rect_constrained(
            initial_box,
            handle,
            start_world,
            current_world,
            min_w,
            24.0,
            lock_ratio,
            rotate_deg,
        );
        if self.is_edgeless_write_readonly() {
            cx.notify();
            return;
        }
        let sx = (new_box.w / initial_box.w.max(1.0)) as f64;
        let sy = (new_box.h / initial_box.h.max(1.0)) as f64;
        let horizontal_resize = matches!(
            handle,
            HandleKind::E
                | HandleKind::W
                | HandleKind::NE
                | HandleKind::NW
                | HandleKind::SE
                | HandleKind::SW
        );
        let single_item = initial.len() == 1;
        let single_rotated = single_item && rotate_deg.abs() > 1e-3;
        let snapshot = self.snapshot.as_deref();
        let surface_cards = &self.edgeless_runtime.surface_cards;
        // Each item with its new frame, optional `prop:preFoldHeight`, and optional `prop:scale`.
        let resized: Vec<(DragItemInitial, [f64; 4], Option<f64>, Option<f32>)> = initial
            .into_iter()
            .map(|item| {
                let [mut nx, mut ny, mut nw, mut nh] = if single_rotated {
                    [new_box.x, new_box.y, new_box.w, new_box.h].map(f64::from)
                } else {
                    let item_min_w = if item.kind == SpatialItemKind::Note {
                        NOTE_MIN_WIDTH as f64
                    } else {
                        16.0
                    };
                    [
                        new_box.x as f64 + (item.rect.x - initial_box.x) as f64 * sx,
                        new_box.y as f64 + (item.rect.y - initial_box.y) as f64 * sy,
                        (item.rect.w as f64 * sx).max(item_min_w),
                        (item.rect.h as f64 * sy).max(16.0),
                    ]
                };
                let mut pre_fold_height = None;
                let mut new_scale = None;
                if item.kind == SpatialItemKind::SurfaceCard
                    && let Some(flavour) = item.flavour.as_deref()
                {
                    let proposed = WorldRect::new(nx as f32, ny as f32, nw as f32, nh as f32);
                    let (resolved_rect, resolved_scale) = resolve_card_resize(
                        surface_cards,
                        &item.id,
                        flavour,
                        handle,
                        shift,
                        item.rect,
                        item.scale,
                        proposed,
                        if single_item { rotate_deg } else { 0.0 },
                        !single_item,
                    );
                    nx = f64::from(resolved_rect.x);
                    ny = f64::from(resolved_rect.y);
                    nw = f64::from(resolved_rect.w);
                    nh = f64::from(resolved_rect.h);
                    if let Some(scale) = resolved_scale
                        && (scale - item.scale).abs() > 1e-5
                    {
                        new_scale = Some(scale);
                    }
                } else if item.kind == SpatialItemKind::SurfaceBlock
                    && let Some(node) = snapshot.and_then(|snap| snap.block(&item.id))
                    && matches!(node.content, BlockContent::EmbedSyncedDoc { .. })
                {
                    let scale = CanvasCardScale::for_block(node)
                        .and_then(CanvasCardScale::stored_render_scale)
                        .unwrap_or_else(|| prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0));
                    let header_h = f64::from(EMBED_SYNCED_HEADER_HEIGHT * scale);
                    if nh < header_h {
                        if matches!(handle, HandleKind::N | HandleKind::NE | HandleKind::NW) {
                            ny -= header_h - nh;
                        }
                        nh = header_h;
                    }
                    let was_folded = embed_synced_pre_fold_height(node).is_some();
                    let folded = nh <= header_h;
                    if folded != was_folded {
                        pre_fold_height = Some(if folded { f64::from(item.rect.h) } else { 0.0 });
                    }
                }
                (item, [nx, ny, nw, nh], pre_fold_height, new_scale)
            })
            .collect();
        let unchanged = resized
            .iter()
            .all(|(item, [nx, ny, nw, nh], pre_fold, new_scale)| {
                pre_fold.is_none()
                    && new_scale.is_none()
                    && (*nx - f64::from(item.rect.x)).abs() < 0.5
                    && (*ny - f64::from(item.rect.y)).abs() < 0.5
                    && (*nw - f64::from(item.rect.w)).abs() < 0.5
                    && (*nh - f64::from(item.rect.h)).abs() < 0.5
            });
        if unchanged {
            cx.notify();
            return;
        }
        let only_xywh = resized.iter().all(|(item, _, pre_fold_height, new_scale)| {
            pre_fold_height.is_none()
                && new_scale.is_none()
                && match item.kind {
                    SpatialItemKind::Connector
                    | SpatialItemKind::Brush
                    | SpatialItemKind::Highlighter
                    | SpatialItemKind::Group => false,
                    SpatialItemKind::EdgelessText => !horizontal_resize,
                    _ => true,
                }
        });
        let writes = only_xywh
            .then(|| {
                direct_xywh_writes(resized.iter().map(|(item, xywh, _, _)| {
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
                page.structural_edit(now_ms, move |page| {
                    for (item, [nx, ny, nw, nh], pre_fold_height, new_scale) in resized {
                        if item.kind.is_block() {
                            if let Some(height) = pre_fold_height {
                                page.set_block_prop(
                                    &item.id,
                                    "prop:preFoldHeight",
                                    SessionValue::Any(Any::Float64(height.into())),
                                    now_ms,
                                )?;
                            }
                            if let Some(scale) = new_scale {
                                page.set_block_prop(
                                    &item.id,
                                    "prop:scale",
                                    SessionValue::Any(Any::Float64(f64::from(scale).into())),
                                    now_ms,
                                )?;
                            }
                            page.set_block_xywh(&item.id, [nx, ny, nw, nh], now_ms)?;
                            if item.kind == SpatialItemKind::EdgelessText && horizontal_resize {
                                page.set_block_prop(
                                    &item.id,
                                    "prop:hasMaxWidth",
                                    SessionValue::Any(Any::True),
                                    now_ms,
                                )?;
                            }
                        } else if item.kind == SpatialItemKind::Connector {
                            if let Some(surface_id) = &item.surface_id {
                                if let Some((None, Some([px_0, py_0]))) = &item.connector_source {
                                    let ex = new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                    let ey = new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
                                    page.set_surface_element_field(
                                        surface_id,
                                        &item.id,
                                        "source",
                                        SessionValue::Any(
                                            ConnectorEndpointSpec::point(ex, ey).to_any(),
                                        ),
                                        now_ms,
                                    )?;
                                }
                                if let Some((None, Some([px_0, py_0]))) = &item.connector_target {
                                    let ex = new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                    let ey = new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
                                    page.set_surface_element_field(
                                        surface_id,
                                        &item.id,
                                        "target",
                                        SessionValue::Any(
                                            ConnectorEndpointSpec::point(ex, ey).to_any(),
                                        ),
                                        now_ms,
                                    )?;
                                }
                            }
                        } else if item.kind == SpatialItemKind::Group {
                            // Groups derive bounds from their children; never write synthetic xywh.
                        } else if let Some(surface_id) = &item.surface_id {
                            page.set_surface_element_field(
                                surface_id,
                                &item.id,
                                "xywh",
                                SessionValue::Any(Any::String(PageDocSession::format_xywh([
                                    nx, ny, nw, nh,
                                ]))),
                                now_ms,
                            )?;
                            if matches!(
                                item.kind,
                                SpatialItemKind::Brush | SpatialItemKind::Highlighter
                            ) && let Some(stroke) = snapshot
                                .as_deref()
                                .and_then(|snap| stroke_element(snap, &item.id))
                            {
                                let scaled = scale_stroke_points(stroke, (nw, nh));
                                page.set_surface_element_field(
                                    surface_id,
                                    &item.id,
                                    "points",
                                    SessionValue::Any(stroke_points_to_any(
                                        scaled,
                                        stroke.simulated_pressure,
                                    )),
                                    now_ms,
                                )?;
                            }
                        }
                    }
                    Ok(())
                })
                .ok()
                .flatten()
            })
        };
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};

    use super::*;
    use crate::edgeless::edgeless_toolbar_tests::start_edgeless_toolbar_view;

    type Write = (&'static str, &'static str, SessionValue);

    fn item(kind: SpatialItemKind, id: &str, [x, y, w, h]: [f32; 4]) -> DragItemInitial {
        DragItemInitial {
            id: id.into(),
            kind,
            surface_id: (!kind.is_block()).then(|| "surf".into()),
            rect: WorldRect::new(x, y, w, h),
            rotate_deg: 0.0,
            scale: 1.0,
            flavour: None,
            connector_source: None,
            connector_target: None,
            connector_label_xywh: None,
        }
    }

    fn frame(id: &'static str, key: &'static str, xywh: [f64; 4]) -> Write {
        let xywh = Any::String(PageDocSession::format_xywh(xywh));
        (id, key, SessionValue::Any(xywh))
    }

    fn add_resize_targets(page: &mut PageDocSession) -> blocksuite_playground_doc::DocResult {
        page.add_block(
            "text",
            BlockSpec::EdgelessText {
                xywh: Some("[0,0,100,40]".into()),
            },
            Some("surf"),
            None,
            100,
        )?;
        for (id, xywh, pre_fold_height) in [
            ("open", "[0,1000,400,200]", 0.0),
            ("folded", "[500,1000,400,48]", 200.0),
        ] {
            let spec = BlockSpec::EmbedSyncedDoc {
                page_id: "linked-page".into(),
                caption: String::new(),
            };
            page.add_block(id, spec, Some("surf"), None, 100)?;
            for (key, value) in [
                ("prop:xywh", Any::String(xywh.into())),
                ("prop:preFoldHeight", Any::from(pre_fold_height)),
            ] {
                page.set_block_prop(id, key, SessionValue::Any(value), 100)?;
            }
        }
        page.add_surface_element(
            "surf",
            "brush",
            "b0",
            SurfaceElementSpec::Brush {
                seed: 11,
                points: vec![vec![6.0, 6.0, 0.25], vec![36.0, 66.0, 0.85]],
                xywh: "[160,300,42,72]".into(),
            },
            100,
        )?;
        page.add_surface_element(
            "surf",
            "connector",
            "b1",
            SurfaceElementSpec::Connector {
                mode: 1,
                seed: 12,
                source: ConnectorEndpointSpec::point(200.0, 200.0),
                target: ConnectorEndpointSpec::point(360.0, 260.0),
                text: None,
                label_xywh: None,
            },
            100,
        )?;
        Ok(())
    }

    #[test]
    fn resize_writes_plain_frames_directly_and_matches_the_structural_edit() {
        use HandleKind::{E, N, S, SE};
        use SpatialItemKind::{
            Brush, Connector, EdgelessText, Frame, Group, Note, Shape, SurfaceBlock,
        };

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let page = view.page_mut().unwrap();
                page.structural_edit(100, add_resize_targets).unwrap();
                let guid = page.guid().to_owned();
                let base = page.encode_update_v1().unwrap();
                let base_state = page.encode_state_vector_v1().unwrap();
                let load = || {
                    let mut page = PageDocSession::new(guid.as_str(), 42).unwrap();
                    page.apply_remote_update_v1(&base).unwrap();
                    page
                };
                let shape_rect = [420.0, 160.0, 150.0, 84.0];
                let shape = item(Shape, "shape-a", shape_rect);
                let grown_shape = || frame("shape-a", "xywh", [420.0, 160.0, 200.0, 104.0]);
                let mut connector = item(Connector, "connector", [200.0, 200.0, 160.0, 60.0]);
                connector.connector_source = Some((None, Some([200.0, 200.0])));
                connector.connector_target = Some((None, Some([360.0, 260.0])));
                let point =
                    |x, y| SessionValue::Any(ConnectorEndpointSpec::point(x, y).to_any());
                let snapshot = load().read_page_snapshot().unwrap();
                let stroke = stroke_element(&snapshot, "brush").unwrap();
                let points = stroke_points_to_any(
                    scale_stroke_points(stroke, (84.0, 144.0)),
                    stroke.simulated_pressure,
                );

                // Label, items, selection box, handle, pointer movement, rotation, direct write,
                // and the writes of the structural edit.
                #[rustfmt::skip]
                let cases: Vec<(
                    &str, Vec<DragItemInitial>, [f32; 4], HandleKind, (f32, f32), f32, bool, Vec<Write>,
                )> = vec![
                    ("one shape", vec![shape.clone()], shape_rect, SE, (50.0, 20.0), 0.0, true,
                        vec![grown_shape()]),
                    ("rotated shape", vec![shape.clone()], shape_rect, E, (0.0, 50.0), 90.0, true,
                        vec![frame("shape-a", "xywh", [395.0, 185.0, 200.0, 84.0])]),
                    ("text height", vec![item(EdgelessText, "text", [0.0, 0.0, 100.0, 40.0])],
                        [0.0, 0.0, 100.0, 40.0], S, (0.0, 20.0), 0.0, true,
                        vec![frame("text", "prop:xywh", [0.0, 0.0, 100.0, 60.0])]),
                    ("folded card stops at its header",
                        vec![item(SurfaceBlock, "folded", [500.0, 1000.0, 400.0, 48.0])],
                        [500.0, 1000.0, 400.0, 48.0], N, (0.0, 24.0), 0.0, true,
                        vec![frame("folded", "prop:xywh", [600.0, 1000.0, 200.0, 48.0])]),
                    ("shapes, note, frame, and card",
                        vec![
                            item(Shape, "shape-a", [100.0, 100.0, 50.0, 6.0]),
                            item(Note, "note-main", [200.0, 200.0, 100.0, 100.0]),
                            item(Shape, "shape-b", [300.0, 100.0, 50.0, 50.0]),
                            item(Frame, "frame-empty", [400.0, 400.0, 100.0, 100.0]),
                            item(SurfaceBlock, "open", [600.0, 600.0, 200.0, 300.0]),
                        ],
                        [0.0, 0.0, 1000.0, 1000.0], SE, (1000.0, 1000.0), 0.0, true,
                        vec![
                            frame("shape-a", "xywh", [200.0, 200.0, 100.0, 16.0]),
                            frame("note-main", "prop:xywh", [400.0, 400.0, NOTE_MIN_WIDTH.into(), 200.0]),
                            frame("shape-b", "xywh", [600.0, 200.0, 100.0, 100.0]),
                            frame("frame-empty", "prop:xywh", [800.0, 800.0, 200.0, 200.0]),
                            frame("open", "prop:xywh", [1200.0, 1200.0, 400.0, 600.0]),
                        ]),
                    ("card folds", vec![item(SurfaceBlock, "open", [0.0, 1000.0, 400.0, 200.0])],
                        [0.0, 1000.0, 400.0, 200.0], S, (0.0, -190.0), 0.0, false,
                        vec![
                            ("open", "prop:preFoldHeight", SessionValue::Any(Any::Float64(200.0.into()))),
                            frame("open", "prop:xywh", [176.0, 1000.0, 48.0, 48.0]),
                        ]),
                    ("card unfolds", vec![item(SurfaceBlock, "folded", [500.0, 1000.0, 48.0, 48.0])],
                        [500.0, 1000.0, 48.0, 48.0], S, (0.0, 48.0), 0.0, false,
                        vec![
                            ("folded", "prop:preFoldHeight", SessionValue::Any(Any::Float64(0.0.into()))),
                            frame("folded", "prop:xywh", [476.0, 1000.0, 96.0, 96.0]),
                        ]),
                    ("text width", vec![item(EdgelessText, "text", [0.0, 0.0, 100.0, 40.0])],
                        [0.0, 0.0, 100.0, 40.0], E, (50.0, 0.0), 0.0, false,
                        vec![
                            frame("text", "prop:xywh", [0.0, 0.0, 150.0, 40.0]),
                            ("text", "prop:hasMaxWidth", SessionValue::Any(Any::True)),
                        ]),
                    ("connector", vec![connector], [200.0, 200.0, 160.0, 60.0], SE, (160.0, 60.0), 0.0,
                        false,
                        vec![
                            ("connector", "source", point(200.0, 200.0)),
                            ("connector", "target", point(520.0, 320.0)),
                        ]),
                    ("brush", vec![item(Brush, "brush", [160.0, 300.0, 42.0, 72.0])],
                        [160.0, 300.0, 42.0, 72.0], SE, (42.0, 72.0), 0.0, false,
                        vec![
                            frame("brush", "xywh", [160.0, 300.0, 84.0, 144.0]),
                            ("brush", "points", SessionValue::Any(points)),
                        ]),
                    ("repeated shape", vec![shape.clone(), shape.clone()], shape_rect, SE, (50.0, 20.0),
                        0.0, false, vec![grown_shape(), grown_shape()]),
                    ("group", vec![item(Group, "group", shape_rect)], shape_rect, SE, (150.0, 84.0), 0.0,
                        false, vec![]),
                ];
                for (label, items, [x, y, w, h], handle, end, rotate_deg, direct, writes) in cases {
                    *view.page_mut().unwrap() = load();
                    view.refresh_document();
                    view.commit_edgeless_resize(
                        handle,
                        (0.0, 0.0),
                        end,
                        WorldRect::new(x, y, w, h),
                        items,
                        false,
                        rotate_deg,
                        1_000,
                        cx,
                    );
                    let mut twin = load();
                    twin.structural_edit(1_000, |page| {
                        for (id, key, value) in &writes {
                            if key.starts_with("prop:") {
                                page.set_block_prop(id, *key, value.clone(), 1_000)?;
                            } else {
                                let value = value.clone();
                                page.set_surface_element_field("surf", id, *key, value, 1_000)?;
                            }
                        }
                        Ok(())
                    })
                    .unwrap();
                    assert_eq!(
                        view.page_snapshot().unwrap(),
                        &twin.read_page_snapshot().unwrap(),
                        "{label}"
                    );
                    let page = view.page_mut().unwrap();
                    assert_eq!(page.has_validation_shadow(), !direct, "{label}");
                    // Map values have no fixed key order in a full update, so this compares
                    // every byte that the edit added. The snapshots cover the full page.
                    let same = |page: &PageDocSession, twin: &PageDocSession, step: &str| {
                        assert_eq!(
                            page.encode_diff_v1(&base_state).unwrap(),
                            twin.encode_diff_v1(&base_state).unwrap(),
                            "{label}: {step}"
                        );
                        assert_eq!(
                            page.read_page_snapshot().unwrap(),
                            twin.read_page_snapshot().unwrap(),
                            "{label}: {step}"
                        );
                    };
                    same(page, &twin, "commit");
                    assert_eq!(page.can_undo(), !writes.is_empty(), "{label}");
                    assert_eq!(
                        page.undo().unwrap().map(|commit| commit.update),
                        twin.undo().unwrap().map(|commit| commit.update),
                        "{label}"
                    );
                    same(page, &twin, "undo");
                    assert!(!page.can_undo(), "{label}");
                    assert_eq!(
                        page.redo().unwrap().map(|commit| commit.update),
                        twin.redo().unwrap().map(|commit| commit.update),
                        "{label}"
                    );
                    same(page, &twin, "redo");
                }

                *view.page_mut().unwrap() = load();
                view.refresh_document();
                view.set_edgeless_readonly(true, window, cx);
                view.commit_edgeless_resize(
                    SE,
                    (0.0, 0.0),
                    (50.0, 20.0),
                    shape.rect,
                    vec![shape],
                    false,
                    0.0,
                    1_000,
                    cx,
                );
                let page = view.page().unwrap();
                assert!(!page.can_undo() && !page.has_validation_shadow());
                assert_eq!(
                    page.read_page_snapshot().unwrap(),
                    load().read_page_snapshot().unwrap()
                );
            })
        })
        .unwrap();
    }
}

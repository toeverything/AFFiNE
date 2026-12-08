//! Pointer-up gesture commit to `PageDocSession` (shapes, connectors, brushes, notes, frames, transforms).

use std::collections::BTreeSet;

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, SurfaceElementKind},
    schema::{ConnectorEndpointSpec, SurfaceElementSpec, map_array_any},
    session::PageDocSession,
};
use ui::{Context, MouseUpEvent, Window};
use y_octo::{Any, SessionValue};

use crate::{
    MindmapDrag, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

use super::{
    EMBED_SYNCED_HEADER_HEIGHT, EdgelessGesture, EdgelessInlineEdit, EdgelessPropsKey,
    EdgelessTool, HandleKind, NOTE_MIN_WIDTH, SpatialItemKind, WorldRect,
    compute_frame_membership_updates, constrain_shift_drag, constrain_shift_square,
    creation_style::{style_block, style_surface_element},
    embed_synced_pre_fold_height,
    mindmap_ops::{eligible_mindmap_drag_nodes, page_group_parents},
    next_index_after, next_spatial_index, normalized_rect, prop_f32, resized_rect_constrained,
    rotated_bounds,
};

fn mindmap_drag_exclusions<'a>(
    page: &PageDocSession,
    drags: &'a [MindmapDrag],
) -> DocResult<BTreeSet<&'a str>> {
    let mut excluded = BTreeSet::new();
    if drags.is_empty() {
        return Ok(excluded);
    }
    let live = page.read_page_snapshot()?;
    let group_parents = page_group_parents(&live);
    for drag in drags {
        let eligible = eligible_mindmap_drag_nodes(&live, &group_parents, drag).unwrap_or_default();
        excluded.extend(
            drag.members
                .keys()
                .map(String::as_str)
                .filter(|id| !eligible.contains(id)),
        );
    }
    Ok(excluded)
}

impl PlaygroundView {
    pub(crate) fn on_edgeless_left_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gesture) = self.edgeless.authoring.gesture.take() else {
            return;
        };
        self.edgeless.authoring.hover_cursor = None;
        let mindmap_drags = std::mem::take(&mut self.mindmap_drags);
        let stationary = std::mem::take(&mut self.edgeless.authoring.stationary_mindmap_nodes);
        let now_ms = self.now_ms(cx) as u64;
        match gesture {
            EdgelessGesture::Pan { moved, .. } => {
                if self.edgeless_readonly && !moved {
                    let (vp_origin, _) = self.canvas_rect(window);
                    let wp = self
                        .edgeless
                        .camera
                        .screen_to_world(event.position, vp_origin);
                    self.try_open_edgeless_readonly_link_or_ref(
                        f32::from(wp.x),
                        f32::from(wp.y),
                        window,
                        cx,
                    );
                }
                cx.notify();
            }
            EdgelessGesture::Marquee { .. } | EdgelessGesture::SelectLabelText { .. } => {
                cx.notify();
            }
            EdgelessGesture::Erase { targets, .. } => self.edgeless_commit_erase(targets, cx),
            EdgelessGesture::DragSelection {
                start_world,
                current_world,
                mut initial,
                shift,
                alt_clone,
                pending_dblclick,
            } => {
                let (dx_f32, dy_f32) = if shift {
                    constrain_shift_drag(start_world, current_world)
                } else {
                    (
                        current_world.0 - start_world.0,
                        current_world.1 - start_world.1,
                    )
                };
                let dx = dx_f32 as f64;
                let dy = dy_f32 as f64;
                if let Some((item_id, world_pos)) = pending_dblclick {
                    let (origin, _) = self.canvas_rect(window);
                    let press = self.edgeless.camera.world_to_screen(
                        ui::point(ui::px(world_pos.0), ui::px(world_pos.1)),
                        origin,
                    );
                    if f32::from(event.position.x - press.x)
                        .hypot(f32::from(event.position.y - press.y))
                        <= 3.0
                    {
                        self.edgeless_begin_inline_edit_at(&item_id, Some(world_pos), window, cx);
                        return;
                    }
                }
                if dx.hypot(dy) < 0.5 {
                    cx.notify();
                    return;
                }
                if alt_clone {
                    self.edgeless_clone_items_by_delta(&initial, dx, dy, cx);
                    return;
                }
                let constrained_world = (start_world.0 + dx_f32, start_world.1 + dy_f32);
                let painted = self.edgeless.authoring.painted_items.clone();
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        let excluded = mindmap_drag_exclusions(page, &mindmap_drags)?;
                        initial.retain(|item| !excluded.contains(item.id.as_str()));
                        let frame_updates =
                            compute_frame_membership_updates(&painted, &initial, constrained_world);
                        for (surface, id, r, original) in &stationary {
                            if excluded.contains(id.as_str()) {
                                continue;
                            }
                            page.materialize_shape_position(
                                surface,
                                id,
                                original.as_ref(),
                                [r.x.into(), r.y.into(), r.w.into(), r.h.into()],
                                now_ms,
                            )?;
                        }
                        for item in &initial {
                            super::gestures::write_item_delta(page, item, (dx, dy), now_ms)?;
                        }
                        for (frame_id, add_ids, remove_ids) in &frame_updates {
                            page.update_frame_child_element_ids(
                                frame_id, add_ids, remove_ids, now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
            }
            EdgelessGesture::ResizeSelection {
                handle,
                start_world,
                current_world,
                initial_box,
                initial,
                shift,
                rotate_deg,
            } => {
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
                if (new_box.x - initial_box.x).abs() < 0.5
                    && (new_box.y - initial_box.y).abs() < 0.5
                    && (new_box.w - initial_box.w).abs() < 0.5
                    && (new_box.h - initial_box.h).abs() < 0.5
                {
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
                let single_rotated = initial.len() == 1 && rotate_deg.abs() > 1e-3;
                let snapshot = self.snapshot.clone();
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for item in &initial {
                            let (nx, ny, nw, nh) = if single_rotated {
                                (
                                    new_box.x as f64,
                                    new_box.y as f64,
                                    new_box.w as f64,
                                    new_box.h as f64,
                                )
                            } else {
                                let nx =
                                    new_box.x as f64 + (item.rect.x - initial_box.x) as f64 * sx;
                                let ny =
                                    new_box.y as f64 + (item.rect.y - initial_box.y) as f64 * sy;
                                let item_min_w = if item.kind == SpatialItemKind::Note {
                                    NOTE_MIN_WIDTH as f64
                                } else {
                                    16.0
                                };
                                let nw = (item.rect.w as f64 * sx).max(item_min_w);
                                let nh = (item.rect.h as f64 * sy).max(16.0);
                                (nx, ny, nw, nh)
                            };
                            if item.kind.is_block() {
                                let mut nh = nh;
                                if item.kind == SpatialItemKind::SurfaceBlock
                                    && let Some(node) =
                                        snapshot.as_deref().and_then(|snap| snap.block(&item.id))
                                    && matches!(node.content, BlockContent::EmbedSyncedDoc { .. })
                                {
                                    let scale = prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0);
                                    let header_h = f64::from(EMBED_SYNCED_HEADER_HEIGHT * scale);
                                    nh = nh.max(header_h);
                                    let was_folded = embed_synced_pre_fold_height(node).is_some();
                                    let folded = nh <= header_h;
                                    if folded != was_folded {
                                        let saved =
                                            if folded { f64::from(item.rect.h) } else { 0.0 };
                                        page.set_block_prop(
                                            &item.id,
                                            "prop:preFoldHeight",
                                            SessionValue::Any(Any::Float64(saved.into())),
                                            now_ms,
                                        )?;
                                    }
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
                                    if let Some((None, Some([px_0, py_0]))) = &item.connector_source
                                    {
                                        let ex =
                                            new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                        let ey =
                                            new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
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
                                    if let Some((None, Some([px_0, py_0]))) = &item.connector_target
                                    {
                                        let ex =
                                            new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                        let ey =
                                            new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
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
                                if let Some(points) = &item.points {
                                    let scaled: Vec<Any> = points
                                        .iter()
                                        .map(|p| {
                                            if p.len() >= 3 {
                                                Any::Array(vec![
                                                    Any::Float64((p[0] * sx).into()),
                                                    Any::Float64((p[1] * sy).into()),
                                                    Any::Float64(p[2].into()),
                                                ])
                                            } else {
                                                Any::Array(vec![
                                                    Any::Float64((p[0] * sx).into()),
                                                    Any::Float64((p[1] * sy).into()),
                                                ])
                                            }
                                        })
                                        .collect();
                                    page.set_surface_element_field(
                                        surface_id,
                                        &item.id,
                                        "points",
                                        SessionValue::Any(map_array_any(scaled)),
                                        now_ms,
                                    )?;
                                }
                            }
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
            }
            EdgelessGesture::RotateSelection {
                id,
                surface_id,
                is_block,
                initial_rotate,
                current_rotate,
                ..
            } => {
                if (current_rotate - initial_rotate).abs() < 0.1 {
                    cx.notify();
                    return;
                }
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        if is_block {
                            page.set_block_rotate(&id, current_rotate, now_ms)?;
                        } else if let Some(sid) = &surface_id {
                            page.set_surface_element_field(
                                sid,
                                &id,
                                "rotate",
                                SessionValue::Any(Any::Float64(current_rotate.into())),
                                now_ms,
                            )?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
            }
            EdgelessGesture::CreateShape {
                shape_type,
                start_world,
                current_world,
                shift,
            } => {
                let mut r = if shift {
                    constrain_shift_square(start_world, current_world)
                } else {
                    normalized_rect(start_world, current_world)
                };
                if r.w < 12.0 && r.h < 12.0 {
                    r = WorldRect::new(start_world.0 - 80.0, start_world.1 - 50.0, 160.0, 100.0);
                } else if shift {
                    let side = r.w.max(r.h).max(40.0);
                    r.w = side;
                    r.h = side;
                } else {
                    r.w = r.w.max(40.0);
                    r.h = r.h.max(32.0);
                }
                let Ok(next_idx) = self
                    .snapshot
                    .as_deref()
                    .map(next_spatial_index)
                    .unwrap_or_else(|| next_index_after(None))
                else {
                    return;
                };
                let shape_str = shape_type.as_spec_str();
                let seed = (self.edgeless.authoring.next_id_seq as i32 + 17) * 97;
                let cid = self.page().map(|p| p.client_id());
                let id_opt = cid.map(|c| self.edgeless.authoring.next_id("shape", c));
                if let Some(elem_id) = id_opt {
                    let elem_id_clone = elem_id.clone();
                    let defaults = self.edgeless.authoring.props.resolved().clone();
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            let surface_id = page.ensure_surface_block(now_ms)?;
                            page.add_surface_element(
                                &surface_id,
                                elem_id_clone.clone(),
                                &next_idx,
                                SurfaceElementSpec::Shape {
                                    shape_type: shape_str.to_string(),
                                    xywh: PageDocSession::format_xywh([
                                        r.x as f64, r.y as f64, r.w as f64, r.h as f64,
                                    ]),
                                    seed,
                                    filled: true,
                                    text: None,
                                },
                                now_ms,
                            )?;
                            style_surface_element(
                                page,
                                &defaults,
                                EdgelessPropsKey::Shape(shape_type),
                                &["radius"],
                                (&surface_id, &elem_id_clone),
                                now_ms,
                            )
                        })
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        self.edgeless.authoring.selection.clear();
                        self.edgeless.authoring.selection.insert(elem_id);
                        self.set_edgeless_authoring_tool(EdgelessTool::Select);
                        self.edgeless.authoring.shape_picker_open = false;
                        let close_ms = self.now_ms(cx);
                        if let Some(p) = self.edgeless_shape_picker_presence.as_mut() {
                            p.close(close_ms);
                        }
                    }
                }
            }
            EdgelessGesture::CreateFrame {
                start_world,
                current_world,
            } => {
                let mut r = normalized_rect(start_world, current_world);
                if r.w < 20.0 && r.h < 20.0 {
                    r = WorldRect::new(start_world.0 - 160.0, start_world.1 - 120.0, 320.0, 240.0);
                } else {
                    r.w = r.w.max(120.0);
                    r.h = r.h.max(80.0);
                }
                let Ok(next_idx) = self
                    .snapshot
                    .as_deref()
                    .map(next_spatial_index)
                    .unwrap_or_else(|| next_index_after(None))
                else {
                    return;
                };
                let mut grouped_ids = std::collections::HashSet::<&str>::new();
                if let Some(root) = self.snapshot.as_ref().and_then(|s| s.root.as_ref()) {
                    for node in root.walk() {
                        if let BlockContent::Surface { elements, .. } = &node.content {
                            for el in elements {
                                if let SurfaceElementKind::Group { children, .. } = &el.kind {
                                    for cid in children {
                                        grouped_ids.insert(cid.as_str());
                                    }
                                }
                            }
                        }
                    }
                }
                let enclosed: Vec<String> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|item| {
                        item.kind != SpatialItemKind::Frame
                            && !grouped_ids.contains(item.id.as_str())
                            && r.contains_rect(rotated_bounds(item.rect, item.rotate_deg))
                    })
                    .map(|item| item.id.clone())
                    .collect();
                let cid = self.page().map(|p| p.client_id());
                let id_opt = cid.map(|c| self.edgeless.authoring.next_id("frame", c));
                if let Some(frame_id) = id_opt {
                    let frame_id_clone = frame_id.clone();
                    let defaults = self.edgeless.authoring.props.resolved().clone();
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            let enclosed_refs: Vec<&str> =
                                enclosed.iter().map(String::as_str).collect();
                            page.add_frame_with_children(
                                None,
                                &frame_id_clone,
                                "Frame",
                                &next_idx,
                                [r.x as f64, r.y as f64, r.w as f64, r.h as f64],
                                &enclosed_refs,
                                now_ms,
                            )?;
                            style_block(
                                page,
                                &defaults,
                                EdgelessPropsKey::Frame,
                                &frame_id_clone,
                                now_ms,
                            )
                        })
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        self.edgeless.authoring.selection.clear();
                        self.edgeless.authoring.selection.insert(frame_id);
                        self.set_edgeless_authoring_tool(EdgelessTool::Select);
                    }
                }
            }
            EdgelessGesture::CreateNote {
                start_world,
                current_world,
            } => {
                let mut r = normalized_rect(start_world, current_world);
                if r.w < 40.0 {
                    r = WorldRect::new(start_world.0 - 200.0, start_world.1 - 60.0, 440.0, 140.0);
                } else {
                    r.w = r.w.max(240.0);
                    r.h = r.h.max(92.0);
                }
                let Ok(next_idx) = self
                    .snapshot
                    .as_deref()
                    .map(next_spatial_index)
                    .unwrap_or_else(|| next_index_after(None))
                else {
                    return;
                };
                let root_id = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.root.as_ref())
                    .map(|r| r.id.clone());
                let cid = self.page().map(|p| p.client_id());
                let ids = cid.map(|c| {
                    (
                        self.edgeless.authoring.next_id("note", c),
                        self.edgeless.authoring.next_id("para", c),
                    )
                });
                if let (Some(root_id), Some((note_id, para_id))) = (root_id, ids) {
                    let note_id_clone = note_id.clone();
                    let para_id_clone = para_id.clone();
                    let defaults = self.edgeless.authoring.props.resolved().clone();
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            page.add_edgeless_note(
                                &root_id,
                                &note_id_clone,
                                &para_id_clone,
                                &next_idx,
                                [r.x as f64, r.y as f64, r.w as f64, r.h as f64],
                                "",
                                now_ms,
                            )?;
                            style_block(
                                page,
                                &defaults,
                                EdgelessPropsKey::Note,
                                &note_id_clone,
                                now_ms,
                            )
                        })
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        self.edgeless.authoring.selection.clear();
                        self.edgeless.authoring.selection.insert(note_id.clone());
                        self.set_edgeless_authoring_tool(EdgelessTool::Select);
                        self.edgeless.authoring.inline_edit =
                            Some(EdgelessInlineEdit::SpatialBlock {
                                block_id: note_id,
                                is_note: true,
                                created_new: false,
                            });
                        let pt = DocPoint::new(&para_id, 0);
                        self.editor.selection = Some(DocumentSelection {
                            anchor: pt.clone(),
                            focus: pt,
                        });
                        window.notify_text_input_changed(&self.editor_focus);
                    }
                }
            }
            EdgelessGesture::CreateConnector {
                mode,
                source_id,
                source_port,
                source_world,
                current_world,
                target_id,
                target_port,
                target_world,
            } => {
                self.commit_create_connector(
                    mode,
                    source_id,
                    source_port,
                    source_world,
                    current_world,
                    target_id,
                    target_port,
                    target_world,
                    now_ms,
                    cx,
                );
            }
            EdgelessGesture::DragConnectorEndpoint {
                id,
                surface_id,
                is_start,
                current_world,
                snap_id,
                snap_port,
                ..
            } => {
                self.commit_connector_endpoint_drag(
                    id,
                    surface_id,
                    is_start,
                    current_world,
                    snap_id,
                    snap_port,
                    now_ms,
                    cx,
                );
            }
            EdgelessGesture::QuickConnect {
                source_id,
                source_surface_id,
                direction,
                current_world,
                target_id,
                target_port,
                dragged,
                ..
            } => {
                self.edgeless_commit_quick_connect(
                    &source_id,
                    &source_surface_id,
                    direction,
                    current_world,
                    target_id,
                    target_port,
                    dragged,
                    window,
                    cx,
                );
            }
            EdgelessGesture::DrawStroke {
                highlighter,
                points_world,
            } => {
                if points_world.len() < 2 {
                    cx.notify();
                    return;
                }
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for &(x, y) in &points_world {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let defaults = self.edgeless.authoring.props.resolved().clone();
                let (_, line_width) = self.edgeless.authoring.props.pen(highlighter);
                let half = line_width * 0.5;
                let bx = min_x - half;
                let by = min_y - half;
                let bw = (max_x - min_x + line_width).max(line_width);
                let bh = (max_y - min_y + line_width).max(line_width);
                let local_points: Vec<Vec<f64>> = points_world
                    .iter()
                    .map(|&(x, y)| vec![x - bx, y - by])
                    .collect();
                let Ok(next_idx) = self
                    .snapshot
                    .as_deref()
                    .map(next_spatial_index)
                    .unwrap_or_else(|| next_index_after(None))
                else {
                    return;
                };
                let seed = (self.edgeless.authoring.next_id_seq as i32 + 53) * 61;
                let prefix = if highlighter { "hl" } else { "brush" };
                let cid = self.page().map(|p| p.client_id());
                let id_opt = cid.map(|c| self.edgeless.authoring.next_id(prefix, c));
                if let Some(stroke_id) = id_opt {
                    let stroke_id_clone = stroke_id.clone();
                    let xywh = PageDocSession::format_xywh([bx, by, bw, bh]);
                    let spec = if highlighter {
                        SurfaceElementSpec::Highlighter {
                            seed,
                            points: local_points,
                            xywh,
                        }
                    } else {
                        SurfaceElementSpec::Brush {
                            seed,
                            points: local_points,
                            xywh,
                        }
                    };
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            let surface_id = page.ensure_surface_block(now_ms)?;
                            page.add_surface_element(
                                &surface_id,
                                stroke_id_clone.clone(),
                                &next_idx,
                                spec.clone(),
                                now_ms,
                            )?;
                            let key = if highlighter {
                                EdgelessPropsKey::Highlighter
                            } else {
                                EdgelessPropsKey::Brush
                            };
                            style_surface_element(
                                page,
                                &defaults,
                                key,
                                &[],
                                (&surface_id, &stroke_id_clone),
                                now_ms,
                            )
                        })
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        // Align with Web `brush-tool.ts`: stay in Brush/Highlighter mode with
                        // empty selection so the user can keep drawing continuously.
                        self.edgeless.authoring.selection.clear();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::{
        canvas_interaction_tests::{pointer, press, release},
        edgeless_toolbar_tests::start_edgeless_toolbar_view,
        find_surface_element,
        group_ops::add_surface_group,
    };
    use blocksuite_playground_doc::{
        read::PageSnapshot,
        schema::{BlockSpec, MindmapNodeSpec},
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PeerEdit {
        LockChild,
        RemoveChild,
        LockOuterGroup,
        GroupMindmap,
        GroupRoot,
        GroupChild,
        GroupMindmapDuringBranchDrag,
        CrossSurfaceGroup { locked: bool },
    }

    const NODES: [&str; 4] = ["mm-root", "mm-c1", "mm-c2", "mm-leaf"];

    fn positions(snapshot: &PageSnapshot) -> [serde_json::Value; 4] {
        NODES.map(|id| find_surface_element(snapshot, id).unwrap().1.props["xywh"].clone())
    }

    #[test]
    fn mindmap_drag_commit_respects_live_membership_and_locks() {
        use PeerEdit::*;
        for (edit, moved) in [
            (LockChild, [true, false, true, false]),
            (RemoveChild, [true, false, true, false]),
            (LockOuterGroup, [false; 4]),
            (GroupMindmap, [false; 4]),
            (GroupRoot, [false; 4]),
            (GroupChild, [true, false, true, false]),
            (GroupMindmapDuringBranchDrag, [false; 4]),
            (CrossSurfaceGroup { locked: true }, [false; 4]),
            (CrossSurfaceGroup { locked: false }, [true; 4]),
        ] {
            let branch_drag = edit == GroupMindmapDuringBranchDrag;
            let start_id = if branch_drag { "mm-c1" } else { "mm-root" };
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let commit = v
                        .page_mut()
                        .unwrap()
                        .structural_edit(200, |page| {
                            page.add_surface_element(
                                "surf",
                                "mm-leaf",
                                "aA",
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: "[890,475,140,48]".into(),
                                    seed: 25,
                                    filled: true,
                                    text: Some("Leaf".into()),
                                },
                                200,
                            )?;
                            page.update_mindmap_children(
                                "surf",
                                "mm-1",
                                &[
                                    (
                                        "mm-root".into(),
                                        MindmapNodeSpec {
                                            index: "a0".into(),
                                            parent: None,
                                            collapsed: !branch_drag,
                                        },
                                    ),
                                    (
                                        "mm-c1".into(),
                                        MindmapNodeSpec {
                                            index: "a1".into(),
                                            parent: Some("mm-root".into()),
                                            collapsed: branch_drag,
                                        },
                                    ),
                                    (
                                        "mm-leaf".into(),
                                        MindmapNodeSpec {
                                            index: "a3".into(),
                                            parent: Some("mm-c1".into()),
                                            collapsed: false,
                                        },
                                    ),
                                ],
                                &[],
                                200,
                            )?;
                            if branch_drag {
                                for id in NODES {
                                    page.set_surface_element_field(
                                        "surf",
                                        id,
                                        "xywh",
                                        SessionValue::Any(Any::String("[430,520,140,48]".into())),
                                        200,
                                    )?;
                                }
                            }
                            if edit == LockOuterGroup {
                                for (id, index, child) in
                                    [("inner", "aB", "mm-1"), ("outer", "aC", "inner")]
                                {
                                    add_surface_group(
                                        page,
                                        id.into(),
                                        index,
                                        26,
                                        id.into(),
                                        vec![child.into()],
                                        false,
                                        200,
                                    )?;
                                }
                            }
                            if matches!(edit, CrossSurfaceGroup { .. }) {
                                page.add_block(
                                    "surface-a",
                                    BlockSpec::Surface,
                                    Some("root"),
                                    Some(0),
                                    200,
                                )?;
                                let surface = add_surface_group(
                                    page,
                                    "outer".into(),
                                    "aB",
                                    28,
                                    "Outer".into(),
                                    vec!["mm-1".into()],
                                    false,
                                    200,
                                )?;
                                assert_eq!(surface, "surface-a");
                            }
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                })
            })
            .unwrap();
            hw.request_frame();

            let (before, end, mut peer) = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        let before = positions(v.page_snapshot().unwrap());
                        let painted = &v.edgeless.authoring.painted_items;
                        assert!(painted.iter().all(|item| item.id != "mm-leaf"), "{edit:?}");
                        let (x, y) = painted
                            .iter()
                            .find(|i| i.id == start_id)
                            .unwrap()
                            .rect
                            .center();
                        let start = pointer(v, w, (x, y));
                        let end = pointer(v, w, (x + 63., y + 37.));
                        v.on_edgeless_left_down(&press(start, 1), w, cx);
                        assert!(
                            matches!(
                                &v.edgeless.authoring.gesture,
                                Some(EdgelessGesture::DragSelection { initial, .. })
                                    if initial.iter().any(|item| item.id == "mm-leaf")
                            ),
                            "{edit:?}"
                        );
                        if branch_drag {
                            assert!(
                                v.edgeless
                                    .authoring
                                    .stationary_mindmap_nodes
                                    .iter()
                                    .any(|(_, id, _, _)| id == "mm-c2")
                            );
                        }
                        v.on_edgeless_pointer_move(
                            &ui::MouseMoveEvent {
                                position: end,
                                pressed_button: Some(ui::MouseButton::Left),
                                modifiers: Default::default(),
                            },
                            w,
                            cx,
                        );
                        let page = v.page_mut().unwrap();
                        let mut peer = PageDocSession::new(page.guid(), 33105).unwrap();
                        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                            .unwrap();
                        let remote = peer
                            .structural_edit(300, |page| {
                                match edit {
                                    LockChild
                                    | LockOuterGroup
                                    | CrossSurfaceGroup { locked: true } => {
                                        let surface = if matches!(edit, CrossSurfaceGroup { .. }) {
                                            "surface-a"
                                        } else {
                                            "surf"
                                        };
                                        let id = if edit == LockChild { "mm-c1" } else { "outer" };
                                        page.set_surface_element_field(
                                            surface,
                                            id,
                                            "lockedBySelf",
                                            SessionValue::Any(Any::True),
                                            300,
                                        )?;
                                    }
                                    CrossSurfaceGroup { locked: false } => {}
                                    RemoveChild => {
                                        page.update_mindmap_children(
                                            "surf",
                                            "mm-1",
                                            &[],
                                            &["mm-c1".into()],
                                            300,
                                        )?;
                                    }
                                    GroupMindmap
                                    | GroupRoot
                                    | GroupChild
                                    | GroupMindmapDuringBranchDrag => {
                                        let child = match edit {
                                            GroupRoot => "mm-root",
                                            GroupChild => "mm-c1",
                                            _ => "mm-1",
                                        };
                                        add_surface_group(
                                            page,
                                            "peer-group".into(),
                                            "aB",
                                            27,
                                            "Group".into(),
                                            vec![child.into()],
                                            true,
                                            300,
                                        )?;
                                    }
                                }
                                Ok(())
                            })
                            .unwrap();
                        if let Some(remote) = remote {
                            page.apply_remote_update_v1(&remote.update).unwrap();
                        }
                        v.refresh_document();
                        (before, end, peer)
                    })
                })
                .unwrap();
            hw.request_frame();
            let after = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        if let CrossSurfaceGroup { locked } = edit {
                            let root = v
                                .edgeless
                                .authoring
                                .painted_items
                                .iter()
                                .find(|item| item.id == start_id)
                                .unwrap();
                            assert_eq!(root.surface_id.as_deref(), Some("surf"));
                            assert_eq!(root.locked, locked, "{edit:?}");
                        }
                        v.on_edgeless_left_up(&release(end), w, cx);
                        peer.apply_remote_update_v1(&v.page().unwrap().encode_update_v1().unwrap())
                            .unwrap();
                        positions(v.page_snapshot().unwrap())
                    })
                })
                .unwrap();
            assert_eq!(
                after,
                positions(&peer.read_page_snapshot().unwrap()),
                "{edit:?}"
            );
            for (index, id) in NODES.into_iter().enumerate() {
                assert_eq!(
                    after[index] != before[index],
                    moved[index],
                    "{edit:?}: {id}"
                );
            }
        }
    }
}

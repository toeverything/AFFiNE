//! Pointer-up gesture commit to `PageDocSession` (shapes, connectors, brushes, notes, frames, transforms).

mod drag;
mod resize;

use blocksuite_playground_doc::{
    read::{BlockContent, SurfaceElementKind},
    schema::{DEFAULT_NOTE_HEIGHT, DEFAULT_NOTE_WIDTH, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{Context, MouseUpEvent, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

use super::{
    DEFAULT_NOTE_OFFSET_X, DEFAULT_NOTE_OFFSET_Y, DragItemInitial, EdgelessGesture,
    EdgelessInlineEdit, EdgelessPropsKey, EdgelessTool, NOTE_MIN_HEIGHT, SpatialItemInfo,
    SpatialItemKind, WorldRect, compute_frame_membership_updates, constrain_shift_drag,
    constrain_shift_square,
    creation_style::{style_block, style_surface_element},
    gestures::write_item_delta,
    mindmap_ops::{eligible_mindmap_drag_nodes, page_group_parents},
    next_index_after, next_spatial_index, normalized_rect, prop_bool, rotated_bounds,
};

impl PlaygroundView {
    pub(crate) fn on_edgeless_left_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finish_region_pointer_up(ui::MouseButton::Left, event, window, cx) {
            return;
        }
        if matches!(
            self.edgeless.authoring.gesture,
            Some(EdgelessGesture::RegionSelect {
                button: ui::MouseButton::Right,
                ..
            })
        ) {
            return;
        }
        if self.edgeless.authoring.auto_complete_panel.is_some()
            && self.release_quick_connect_panel(event.position, window, cx)
        {
            return;
        }
        let Some(gesture) = self.edgeless.authoring.gesture.take() else {
            return;
        };
        self.edgeless.authoring.hover_cursor = None;
        let mindmap_drags = std::mem::take(&mut self.mindmap_drags);
        let stationary = std::mem::take(&mut self.edgeless.authoring.stationary_mindmap_nodes);
        let now_ms = self.now_ms(cx) as u64;
        if self.is_edgeless_write_readonly()
            && !matches!(
                gesture,
                EdgelessGesture::Pan { .. }
                    | EdgelessGesture::Marquee { .. }
                    | EdgelessGesture::SelectLabelText { .. }
            )
        {
            cx.notify();
            return;
        }
        match gesture {
            EdgelessGesture::DragMindmapBranch(mut drag) => {
                let (origin, _) = self.canvas_rect(window);
                let point = self.edgeless.camera.screen_to_world(event.position, origin);
                drag.update((point.x.into(), point.y.into()), self.edgeless.camera.zoom);
                self.finish_mindmap_branch_drag(*drag, cx);
            }
            EdgelessGesture::DragConnectorLabel(drag) => {
                let (origin, _) = self.canvas_rect(window);
                let point = self.edgeless.camera.screen_to_world(event.position, origin);
                self.edgeless_finish_connector_label_drag(
                    drag,
                    (point.x.into(), point.y.into()),
                    cx,
                );
            }
            EdgelessGesture::Pan { moved, .. } => {
                if self.edgeless_readonly && !moved {
                    let (vp_origin, _) = self.canvas_rect(window);
                    let wp = self
                        .edgeless
                        .camera
                        .screen_to_world(event.position, vp_origin);
                    let card_hit = (event.click_count >= 2)
                        .then(|| {
                            self.edgeless
                                .authoring
                                .hit_test_world(
                                    f32::from(wp.x),
                                    f32::from(wp.y),
                                    self.edgeless.camera.zoom,
                                )
                                .filter(|item| item.kind == SpatialItemKind::SurfaceCard)
                                .map(|item| item.id.clone())
                        })
                        .flatten();
                    if let Some(card_id) = card_hit
                        && self.try_dispatch_surface_card_dblclick(&card_id, window, cx)
                    {
                        cx.notify();
                        return;
                    }
                    self.try_open_edgeless_readonly_link_or_ref(
                        f32::from(wp.x),
                        f32::from(wp.y),
                        window,
                        cx,
                    );
                }
                cx.notify();
            }
            EdgelessGesture::Marquee { .. }
            | EdgelessGesture::SelectLabelText { .. }
            | EdgelessGesture::RegionSelect { .. } => {
                cx.notify();
            }
            EdgelessGesture::Erase { targets, .. } => self.edgeless_commit_erase(targets, cx),
            EdgelessGesture::DragSelection {
                start_world,
                current_world,
                initial,
                shift,
                alt_clone,
                pending_dblclick,
            } => {
                self.commit_edgeless_drag_selection(
                    start_world,
                    current_world,
                    initial,
                    shift,
                    alt_clone,
                    pending_dblclick,
                    mindmap_drags,
                    stationary,
                    now_ms,
                    event,
                    window,
                    cx,
                );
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
                self.commit_edgeless_resize(
                    handle,
                    start_world,
                    current_world,
                    initial_box,
                    initial,
                    shift,
                    rotate_deg,
                    now_ms,
                    cx,
                );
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
                    if is_block {
                        page.set_block_rotate_undo_step(&id, current_rotate, now_ms)
                            .ok()
                            .flatten()
                    } else if let Some(sid) = &surface_id {
                        page.set_surface_element_field_undo_step(
                            sid,
                            &id,
                            "rotate",
                            SessionValue::Any(Any::Float64(current_rotate.into())),
                            now_ms,
                        )
                        .ok()
                        .flatten()
                    } else {
                        None
                    }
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
                    .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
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
                    .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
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
                    let frame_title =
                        super::group_ops::next_default_frame_title(self.snapshot.as_deref());
                    let defaults = self.edgeless.authoring.props.resolved().clone();
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            let enclosed_refs: Vec<&str> =
                                enclosed.iter().map(String::as_str).collect();
                            page.add_frame_with_children(
                                None,
                                &frame_id_clone,
                                &frame_title,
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
                // BlockSuite `0.27.5` `NoteTool`: a click and a drag both place the top-left
                // corner at the pointer (the drag's top-left) minus the default offset, with at least
                // the default size; a drag taller than the minimum height stores a collapsed Note.
                let drag = normalized_rect(start_world, current_world);
                let r = WorldRect::new(
                    drag.x - DEFAULT_NOTE_OFFSET_X,
                    drag.y - DEFAULT_NOTE_OFFSET_Y,
                    drag.w.max(DEFAULT_NOTE_WIDTH as f32),
                    drag.h.max(DEFAULT_NOTE_HEIGHT as f32),
                );
                let collapsed_height = (drag.h > NOTE_MIN_HEIGHT).then_some(f64::from(r.h));
                let Ok(next_idx) = self
                    .snapshot
                    .as_deref()
                    .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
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
                            )?;
                            if let Some(height) = collapsed_height {
                                page.set_note_edgeless_prop(
                                    &note_id_clone,
                                    &["collapse"],
                                    SessionValue::Any(Any::True),
                                    now_ms,
                                )?;
                                page.set_note_edgeless_prop(
                                    &note_id_clone,
                                    &["collapsedHeight"],
                                    SessionValue::Any(Any::Float64(height.into())),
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
                mut points_world,
            } => {
                let (vp_origin, _) = self.canvas_rect(window);
                let end_world = self
                    .edgeless
                    .camera
                    .screen_to_world(event.position, vp_origin);
                let (wx, wy) = (f32::from(end_world.x) as f64, f32::from(end_world.y) as f64);
                if points_world
                    .last()
                    .is_some_and(|&(lx, ly)| (wx - lx).hypot(wy - ly) > 1e-3)
                {
                    points_world.push((wx, wy));
                }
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
                    .map(|s| next_spatial_index(s, &self.edgeless_runtime.surface_cards))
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
                        if branch_drag {
                            assert!(matches!(&v.edgeless.authoring.gesture,
                                Some(EdgelessGesture::DragMindmapBranch(drag)) if drag.moving.contains("mm-leaf")));
                        } else {
                            assert!(matches!(&v.edgeless.authoring.gesture,
                                Some(EdgelessGesture::DragSelection { initial, .. }) if initial.iter().any(|item| item.id == "mm-leaf")), "{edit:?}");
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

    #[test]
    fn single_drag_and_rotate_avoid_validation_shadow_while_connector_keeps_structural_edit() {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let page = v.page_mut().unwrap();
                page.add_surface_element(
                    "surf",
                    "free-conn",
                    "aZ",
                    SurfaceElementSpec::Connector {
                        mode: 1,
                        seed: 91,
                        source: blocksuite_playground_doc::schema::ConnectorEndpointSpec::point(
                            200.0, 200.0,
                        ),
                        target: blocksuite_playground_doc::schema::ConnectorEndpointSpec::point(
                            360.0, 260.0,
                        ),
                        text: None,
                        label_xywh: None,
                    },
                    100,
                )
                .unwrap();
                // Reload the session so validation_shadow starts cold (None).
                let bytes = page.encode_update_v1().unwrap();
                let mut cold = PageDocSession::new(page.guid(), 42).unwrap();
                cold.apply_remote_update_v1(&bytes).unwrap();
                assert!(!cold.has_validation_shadow());
                *v.page_mut().unwrap() = cold;
                v.refresh_document();
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(!v.page().unwrap().has_validation_shadow());

                // 1. Single shape DragSelection keeps validation_shadow == None.
                let shape = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| {
                        item.surface_id.is_some()
                            && !item.kind.is_block()
                            && !matches!(
                                item.kind,
                                SpatialItemKind::Group | SpatialItemKind::Connector
                            )
                    })
                    .unwrap()
                    .clone();
                let before_shape_xywh = find_surface_element(v.page_snapshot().unwrap(), &shape.id)
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                let (sx0, sy0) = shape.rect.center();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (sx0, sy0),
                    current_world: (sx0 + 20.0, sy0 + 15.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: shape.id.clone(),
                        kind: shape.kind,
                        surface_id: shape.surface_id.clone(),
                        rect: shape.rect,
                        rotate_deg: shape.rotate_deg,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (sx0 + 20.0, sy0 + 15.0))), w, cx);
                assert!(!v.page().unwrap().has_validation_shadow());
                let after_shape_xywh = find_surface_element(v.page_snapshot().unwrap(), &shape.id)
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                assert_ne!(after_shape_xywh, before_shape_xywh);

                // 2. Single shape RotateSelection keeps validation_shadow == None.
                v.edgeless.authoring.gesture = Some(EdgelessGesture::RotateSelection {
                    id: shape.id.clone(),
                    surface_id: shape.surface_id.clone(),
                    is_block: false,
                    center_world: shape.rect.center(),
                    start_angle: 0.0,
                    initial_rotate: 0.0,
                    current_rotate: 35.0,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (40.0, 25.0))), w, cx);
                assert!(!v.page().unwrap().has_validation_shadow());
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), &shape.id)
                        .unwrap()
                        .1
                        .props["rotate"]
                        .as_f64(),
                    Some(35.0)
                );

                // 3. Single block DragSelection + RotateSelection keep validation_shadow == None.
                let block = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.kind.is_block())
                    .unwrap()
                    .clone();
                let (bx0, by0) = block.rect.center();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (bx0, by0),
                    current_world: (bx0 + 20.0, by0 + 15.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: block.id.clone(),
                        kind: block.kind,
                        surface_id: block.surface_id.clone(),
                        rect: block.rect,
                        rotate_deg: block.rotate_deg,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (bx0 + 20.0, by0 + 15.0))), w, cx);
                assert!(!v.page().unwrap().has_validation_shadow());

                v.edgeless.authoring.gesture = Some(EdgelessGesture::RotateSelection {
                    id: block.id.clone(),
                    surface_id: None,
                    is_block: true,
                    center_world: block.rect.center(),
                    start_angle: 0.0,
                    initial_rotate: 0.0,
                    current_rotate: 22.5,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (20.0, 15.0))), w, cx);
                assert!(!v.page().unwrap().has_validation_shadow());

                // 4. Single Connector drag still runs structural_edit (one undo step for both ends).
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (30.0, 40.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: "free-conn".into(),
                        kind: SpatialItemKind::Connector,
                        surface_id: Some("surf".into()),
                        rect: WorldRect::new(200.0, 200.0, 160.0, 60.0),
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: Some((None, Some([200.0, 200.0]))),
                        connector_target: Some((None, Some([360.0, 260.0]))),
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (30.0, 40.0))), w, cx);
                assert!(v.page().unwrap().has_validation_shadow());
                let moved_conn = find_surface_element(v.page_snapshot().unwrap(), "free-conn")
                    .unwrap()
                    .1
                    .props
                    .clone();
                assert_eq!(
                    moved_conn["source"]["position"],
                    serde_json::json!([230, 240])
                );
                assert_eq!(
                    moved_conn["target"]["position"],
                    serde_json::json!([390, 300])
                );

                // One undo reverts both connector endpoints together.
                assert!(v.page_mut().unwrap().undo().unwrap().is_some());
                v.refresh_document();
                let undone_conn = find_surface_element(v.page_snapshot().unwrap(), "free-conn")
                    .unwrap()
                    .1
                    .props
                    .clone();
                assert_eq!(
                    undone_conn["source"]["position"],
                    serde_json::json!([200, 200])
                );
                assert_eq!(
                    undone_conn["target"]["position"],
                    serde_json::json!([360, 260])
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn on_edgeless_left_up_surface_geom_patch_token_guards() {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let root_id = v.page_snapshot().unwrap().root.as_ref().unwrap().id.clone();
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(300, |page| {
                        let sid = page.ensure_surface_block(300)?;
                        page.add_block(
                            "patch-frame",
                            BlockSpec::Frame {
                                title: "F".into(),
                                xywh: Some("[1200,1200,300,240]".into()),
                                presentation_index: Some("z0".into()),
                            },
                            Some(&root_id),
                            None,
                            300,
                        )?;
                        page.add_surface_element(
                            &sid,
                            "patch-shape".to_string(),
                            "z1",
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: "[900,1260,100,60]".into(),
                                seed: 31,
                                filled: true,
                                text: None,
                            },
                            300,
                        )?;
                        page.add_surface_element(
                            &sid,
                            "patch-locked".to_string(),
                            "z2",
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: "[900,1400,100,60]".into(),
                                seed: 32,
                                filled: true,
                                text: None,
                            },
                            300,
                        )?;
                        page.set_surface_element_field_undo_step(
                            &sid,
                            "patch-locked",
                            "lockedBySelf",
                            SessionValue::Any(Any::True),
                            300,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
                v.edgeless_set_selection(["patch-shape".into()], cx);
            })
        })
        .unwrap();
        hw.request_frame();

        // 1. Single-selected unlocked unrotated Shape outside Frame emits token & hits 0-CoW.
        let mut ptr_before = 0usize;
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                ptr_before =
                    std::rc::Rc::as_ptr(&v.edgeless.authoring.painted_items) as *const () as usize;
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "patch-shape")
                    .unwrap()
                    .clone();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (950.0, 1290.0),
                    current_world: (990.0, 1310.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: item.id,
                        kind: item.kind,
                        surface_id: item.surface_id,
                        rect: item.rect,
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (990.0, 1310.0))), w, cx);
                assert!(
                    v.edgeless.pending_surface_geom_patch.is_some(),
                    "single unlocked shape move must emit PendingSurfaceGeomPatch"
                );
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(
                    std::rc::Rc::as_ptr(&v.edgeless.authoring.painted_items) as *const () as usize,
                    ptr_before,
                    "committed single shape frame must reuse painted_items with 0 CoW"
                );
                let moved = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "patch-shape")
                    .unwrap();
                assert_eq!(moved.rect, WorldRect::new(940.0, 1280.0, 100.0, 60.0));
            })
        })
        .unwrap();

        // 2. Multi-selection (unlocked shape + locked element, initial.len() == 1) must NOT emit token.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_set_selection(["patch-shape".into(), "patch-locked".into()], cx);
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "patch-shape")
                    .unwrap()
                    .clone();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (990.0, 1310.0),
                    current_world: (1020.0, 1320.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: item.id,
                        kind: item.kind,
                        surface_id: item.surface_id,
                        rect: item.rect,
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1020.0, 1320.0))), w, cx);
                assert!(
                    v.edgeless.pending_surface_geom_patch.is_none(),
                    "multi-selection with locked item must not emit PendingSurfaceGeomPatch"
                );
            })
        })
        .unwrap();
        hw.request_frame();

        // 3. Dragging across Frame boundary must NOT emit token and must update frame membership.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_set_selection(["patch-shape".into()], cx);
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "patch-shape")
                    .unwrap()
                    .clone();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1020.0, 1320.0),
                    current_world: (1320.0, 1320.0),
                    initial: vec![crate::edgeless::DragItemInitial {
                        id: item.id,
                        kind: item.kind,
                        surface_id: item.surface_id,
                        rect: item.rect,
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1320.0, 1320.0))), w, cx);
                assert!(
                    v.edgeless.pending_surface_geom_patch.is_none(),
                    "frame membership change must not emit PendingSurfaceGeomPatch"
                );
                let frame_children = crate::edgeless::collect_frame_children(
                    v.page_snapshot().unwrap().block("patch-frame").unwrap(),
                );
                assert!(
                    frame_children.iter().any(|id| id == "patch-shape"),
                    "shape moved into frame must join frame childElementIds"
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn multi_shape_and_frame_children_drag_avoid_validation_shadow_and_respect_fallbacks() {
        use blocksuite_playground_doc::schema::ConnectorEndpointSpec;

        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let page = v.page_mut().unwrap();
                page.structural_edit(100, |page| {
                    let mut frame_children = Vec::new();
                    for i in 0..70 {
                        let id = format!("ms-{i}");
                        let col = (i % 10) as f64;
                        let row = (i / 10) as f64;
                        page.add_surface_element(
                            "surf",
                            id.clone(),
                            &format!("m{i:02}"),
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: PageDocSession::format_xywh([
                                    1000.0 + col * 60.0,
                                    1000.0 + row * 60.0,
                                    40.0,
                                    30.0,
                                ]),
                                seed: i + 100,
                                filled: true,
                                text: None,
                            },
                            100,
                        )?;
                        if i < 20 {
                            frame_children.push(id);
                        }
                    }
                    let child_refs: Vec<&str> = frame_children.iter().map(String::as_str).collect();
                    page.add_frame_with_children(
                        Some("surf"),
                        "drag-frame",
                        "DragFrame",
                        "m0",
                        [980.0, 980.0, 660.0, 160.0],
                        &child_refs,
                        100,
                    )?;
                    page.add_frame_with_children(
                        Some("surf"),
                        "drop-frame",
                        "DropFrame",
                        "m1",
                        [2400.0, 2400.0, 400.0, 300.0],
                        &[],
                        100,
                    )?;
                    // Bound connector between two moved shapes, and one bound to one moved shape.
                    page.add_surface_element(
                        "surf",
                        "bound-both",
                        "m90",
                        SurfaceElementSpec::Connector {
                            mode: 1,
                            seed: 201,
                            source: ConnectorEndpointSpec::element("ms-20", Some([1.0, 0.5])),
                            target: ConnectorEndpointSpec::element("ms-21", Some([0.0, 0.5])),
                            text: None,
                            label_xywh: None,
                        },
                        100,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "bound-one",
                        "m91",
                        SurfaceElementSpec::Connector {
                            mode: 1,
                            seed: 202,
                            source: ConnectorEndpointSpec::element("ms-20", Some([0.5, 1.0])),
                            target: ConnectorEndpointSpec::element("ms-69", Some([0.5, 0.0])),
                            text: None,
                            label_xywh: None,
                        },
                        100,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "ms-locked",
                        "m92",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[2000,1000,40,30]".into(),
                            seed: 203,
                            filled: true,
                            text: None,
                        },
                        100,
                    )?;
                    page.set_surface_element_field(
                        "surf",
                        "ms-locked",
                        "lockedBySelf",
                        SessionValue::Any(Any::True),
                        100,
                    )?;
                    Ok(())
                })
                .unwrap();
                let bytes = page.encode_update_v1().unwrap();
                let mut cold = PageDocSession::new(page.guid(), 42).unwrap();
                cold.apply_remote_update_v1(&bytes).unwrap();
                *v.page_mut().unwrap() = cold;
                v.refresh_document();
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();

        let next_client_id = std::cell::Cell::new(100u64);
        let reload_cold = |v: &mut PlaygroundView| {
            let cid = next_client_id.get();
            next_client_id.set(cid + 1);
            let bytes = v.page().unwrap().encode_update_v1().unwrap();
            let mut cold = PageDocSession::new(v.page().unwrap().guid(), cid).unwrap();
            cold.apply_remote_update_v1(&bytes).unwrap();
            *v.page_mut().unwrap() = cold;
            v.refresh_document();
        };

        // 1. Multi-select 10 Shapes (with both-ends & single-end bound connectors) and 50 Shapes
        //    outside frames avoid validation_shadow, emit PendingSurfaceGeomPatch when warmed,
        //    consume it on the next frame with 0-CoW, keep connectors intact, and undo in 1 step.
        for count in [10usize, 50usize] {
            let ids: Vec<String> = (20..20 + count).map(|i| format!("ms-{i}")).collect();
            let mut before_xywh = Vec::new();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    reload_cold(v);
                    assert!(!v.page().unwrap().has_validation_shadow());
                    v.edgeless_set_selection(ids.clone(), cx);
                    before_xywh = ids
                        .iter()
                        .map(|id| {
                            find_surface_element(v.page_snapshot().unwrap(), id)
                                .unwrap()
                                .1
                                .props["xywh"]
                                .clone()
                        })
                        .collect();
                })
            })
            .unwrap();
            hw.request_frame();

            // Record base `painted_items` pointer before live drag, then run a real `DRAG_MID` frame.
            let mut ptr_before = 0usize;
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    ptr_before = std::rc::Rc::as_ptr(&v.edgeless.authoring.painted_items)
                        as *const () as usize;
                    let initial = v.collect_move_initials();
                    assert_eq!(initial.len(), count);
                    v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                        start_world: (1020.0, 1135.0),
                        current_world: (1060.0, 1165.0),
                        initial,
                        shift: false,
                        alt_clone: false,
                        pending_dblclick: None,
                    });
                    cx.notify();
                })
            })
            .unwrap();
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.on_edgeless_left_up(&release(pointer(v, w, (1060.0, 1165.0))), w, cx);
                    assert!(
                        !v.page().unwrap().has_validation_shadow(),
                        "multi-shape ({count}) drag must not build validation_shadow"
                    );
                    let patch = v
                        .edgeless
                        .pending_surface_geom_patch
                        .as_ref()
                        .expect("warmed multi-shape drag must emit PendingSurfaceGeomPatch");
                    assert_eq!(patch.surface_id, "surf");
                    let got_ids: std::collections::BTreeSet<&str> =
                        patch.element_ids.iter().map(String::as_str).collect();
                    let want_ids: std::collections::BTreeSet<&str> =
                        ids.iter().map(String::as_str).collect();
                    assert_eq!(patch.element_ids.len(), count);
                    assert_eq!(got_ids, want_ids);
                })
            })
            .unwrap();
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    assert!(
                        v.edgeless.pending_surface_geom_patch.is_none(),
                        "PendingSurfaceGeomPatch must be consumed on next frame"
                    );
                    assert_eq!(
                        std::rc::Rc::as_ptr(&v.edgeless.authoring.painted_items) as *const ()
                            as usize,
                        ptr_before,
                        "multi-shape ({count}) committed frame must reuse painted_items with 0 CoW"
                    );
                    for (id, prev) in ids.iter().zip(&before_xywh) {
                        let cur = &find_surface_element(v.page_snapshot().unwrap(), id)
                            .unwrap()
                            .1
                            .props["xywh"];
                        assert_ne!(cur, prev, "{id}");
                    }
                    // Bound connectors stay attached to their endpoint IDs after multi-shape drag.
                    let snap = v.page_snapshot().unwrap();
                    let both_conn = find_surface_element(snap, "bound-both").unwrap().1;
                    assert_eq!(both_conn.props["source"]["id"], "ms-20");
                    assert_eq!(both_conn.props["target"]["id"], "ms-21");
                    let one_conn = find_surface_element(snap, "bound-one").unwrap().1;
                    assert_eq!(one_conn.props["source"]["id"], "ms-20");
                    assert_eq!(one_conn.props["target"]["id"], "ms-69");
                    assert!(v.page_mut().unwrap().undo().unwrap().is_some());
                    v.refresh_document();
                    for (id, prev) in ids.iter().zip(&before_xywh) {
                        let cur = &find_surface_element(v.page_snapshot().unwrap(), id)
                            .unwrap()
                            .1
                            .props["xywh"];
                        assert_eq!(cur, prev, "undo {id}");
                    }
                })
            })
            .unwrap();
            hw.request_frame();
        }

        // 1b. Unwarmed reload (doc_rev not yet rendered) must NOT emit PendingSurfaceGeomPatch.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                reload_cold(v);
                v.edgeless_set_selection(["ms-20".into(), "ms-21".into()], cx);
                let initial = v.collect_move_initials();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1020.0, 1135.0),
                    current_world: (1040.0, 1155.0),
                    initial,
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1040.0, 1155.0))), w, cx);
                assert!(
                    v.edgeless.pending_surface_geom_patch.is_none(),
                    "unwarmed multi-shape drag must not emit PendingSurfaceGeomPatch"
                );
                assert!(v.page_mut().unwrap().undo().unwrap().is_some());
                v.refresh_document();
            })
        })
        .unwrap();
        hw.request_frame();

        // 2. Single Frame + 20 Shape children drag avoids validation_shadow, never emits
        //    PendingSurfaceGeomPatch even when warmed, and undoes in 1 step.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                reload_cold(v);
                assert!(!v.page().unwrap().has_validation_shadow());
                v.edgeless_set_selection(["drag-frame".into()], cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let initial = v.collect_move_initials();
                assert_eq!(initial.len(), 21);
                let frame_before = v
                    .page_snapshot()
                    .unwrap()
                    .block("drag-frame")
                    .unwrap()
                    .props["prop:xywh"]
                    .clone();
                let child0_before = find_surface_element(v.page_snapshot().unwrap(), "ms-0")
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1000.0, 1000.0),
                    current_world: (1045.0, 1025.0),
                    initial,
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1045.0, 1025.0))), w, cx);
                assert!(
                    !v.page().unwrap().has_validation_shadow(),
                    "frame + 20 shape children drag must not build validation_shadow"
                );
                assert!(
                    v.edgeless.pending_surface_geom_patch.is_none(),
                    "frame + children drag must never emit PendingSurfaceGeomPatch"
                );
                assert_ne!(
                    v.page_snapshot()
                        .unwrap()
                        .block("drag-frame")
                        .unwrap()
                        .props["prop:xywh"],
                    frame_before
                );
                assert_ne!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-0")
                        .unwrap()
                        .1
                        .props["xywh"],
                    child0_before
                );
                assert!(v.page_mut().unwrap().undo().unwrap().is_some());
                v.refresh_document();
                assert_eq!(
                    v.page_snapshot()
                        .unwrap()
                        .block("drag-frame")
                        .unwrap()
                        .props["prop:xywh"],
                    frame_before
                );
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-0")
                        .unwrap()
                        .1
                        .props["xywh"],
                    child0_before
                );
            })
        })
        .unwrap();
        hw.request_frame();

        // 3. Fallback cases: locked multi-selection and cross-Frame membership change must run
        //    structural_edit (validation_shadow == Some).
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                reload_cold(v);
                v.edgeless_set_selection(["ms-20".into(), "ms-21".into(), "ms-locked".into()], cx);
                let initial = v.collect_move_initials();
                assert_eq!(initial.len(), 2);
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1020.0, 1135.0),
                    current_world: (1040.0, 1155.0),
                    initial,
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1040.0, 1155.0))), w, cx);
                assert!(
                    v.page().unwrap().has_validation_shadow(),
                    "selection containing locked item must fall back to structural_edit"
                );
                assert!(v.edgeless.pending_surface_geom_patch.is_none());

                reload_cold(v);
                v.edgeless_set_selection(["ms-22".into(), "ms-23".into()], cx);
                let initial = v.collect_move_initials();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1140.0, 1135.0),
                    current_world: (2500.0, 2500.0),
                    initial,
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (2500.0, 2500.0))), w, cx);
                assert!(
                    v.page().unwrap().has_validation_shadow(),
                    "cross-frame drop must fall back to structural_edit"
                );
                assert!(v.edgeless.pending_surface_geom_patch.is_none());
                let drop_children = crate::edgeless::collect_frame_children(
                    v.page_snapshot().unwrap().block("drop-frame").unwrap(),
                );
                assert!(drop_children.iter().any(|id| id == "ms-22"));
                assert!(drop_children.iter().any(|id| id == "ms-23"));
            })
        })
        .unwrap();
        hw.request_frame();

        // 4. Mixed Any::String + Any::Array([x, y, w, h]) xywh multi-shape drag falls back cleanly
        //    to structural_edit, translates both items, restores original array on Undo, and Redo
        //    matches post-drag coordinates.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.page_mut()
                    .unwrap()
                    .structural_edit(200, |p| {
                        p.set_surface_element_field(
                            "surf",
                            "ms-25",
                            "xywh",
                            SessionValue::Any(Any::Array(vec![
                                Any::Float64(1300.0.into()),
                                Any::Float64(1120.0.into()),
                                Any::Float64(40.0.into()),
                                Any::Float64(30.0.into()),
                            ])),
                            200,
                        )
                        .map(drop)
                    })
                    .unwrap();
                reload_cold(v);
                assert!(!v.page().unwrap().has_validation_shadow());
                let str_before = find_surface_element(v.page_snapshot().unwrap(), "ms-24")
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                let arr_before = find_surface_element(v.page_snapshot().unwrap(), "ms-25")
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                assert!(
                    arr_before.is_array(),
                    "expected array xywh, got {arr_before}"
                );

                v.edgeless_set_selection(["ms-24".into(), "ms-25".into()], cx);
                let initial = v.collect_move_initials();
                assert_eq!(initial.len(), 2);
                v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (1260.0, 1135.0),
                    current_world: (1290.0, 1155.0),
                    initial,
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                v.on_edgeless_left_up(&release(pointer(v, w, (1290.0, 1155.0))), w, cx);
                assert!(v.page().unwrap().has_validation_shadow());
                let str_after = find_surface_element(v.page_snapshot().unwrap(), "ms-24")
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                let arr_after = find_surface_element(v.page_snapshot().unwrap(), "ms-25")
                    .unwrap()
                    .1
                    .props["xywh"]
                    .clone();
                assert_eq!(str_after, serde_json::json!("[1270,1140,40,30]"));
                assert_eq!(arr_after, serde_json::json!("[1330,1140,40,30]"));
                assert_ne!(str_after, str_before);

                assert!(v.page_mut().unwrap().undo().unwrap().is_some());
                v.refresh_document();
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-24")
                        .unwrap()
                        .1
                        .props["xywh"],
                    str_before
                );
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-25")
                        .unwrap()
                        .1
                        .props["xywh"],
                    arr_before
                );
                assert!(v.page_mut().unwrap().redo().unwrap().is_some());
                v.refresh_document();
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-24")
                        .unwrap()
                        .1
                        .props["xywh"],
                    str_after
                );
                assert_eq!(
                    find_surface_element(v.page_snapshot().unwrap(), "ms-25")
                        .unwrap()
                        .1
                        .props["xywh"],
                    arr_after
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn surface_xywh_commit_validator_accepts_reordered_bijection_and_rejects_mismatches() {
        use y_octo::{
            Id, PathSegment, SessionChangedType, SessionCommit, SessionOriginKind, TypeIdentity,
            TypePath,
        };

        let make_change = |clock: u64, sid: &str, eid: &str, keys: &[&str]| SessionChangedType {
            identity: TypeIdentity::Item(Id::new(1, clock)),
            path: Some(TypePath {
                root: "blocks".into(),
                segments: vec![
                    PathSegment::Key(sid.into()),
                    PathSegment::Key("prop:elements".into()),
                    PathSegment::Key("value".into()),
                    PathSegment::Key(eid.into()),
                ],
            }),
            keys: keys.iter().map(|k| (*k).into()).collect(),
        };
        let make_commit = |changed: Vec<SessionChangedType>,
                           is_local: bool,
                           origin_kind: SessionOriginKind,
                           update: Vec<u8>,
                           subdocs_added: Vec<String>| SessionCommit {
            revision: 2,
            update,
            is_local,
            origin_kind,
            changed,
            subdocs_added,
            subdocs_removed: Vec::new(),
            can_undo: true,
            can_redo: false,
            selection_meta: None,
        };

        let ids2 = vec!["s1".to_string(), "s2".to_string()];
        let cases = [
            (
                "reordered bijection passes",
                make_commit(
                    vec![
                        make_change(2, "surf", "s2", &["xywh"]),
                        make_change(1, "surf", "s1", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                true,
            ),
            (
                "extra key rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh", "rotate"]),
                        make_change(2, "surf", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "missing element rejected",
                make_commit(
                    vec![make_change(1, "surf", "s1", &["xywh"])],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "cross surface rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(2, "surf-other", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "duplicate identity rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(1, "surf", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "undo origin rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(2, "surf", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::Undo { stack_id: 0 },
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "remote update rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(2, "surf", "s2", &["xywh"]),
                    ],
                    false,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "empty update rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(2, "surf", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![],
                    vec![],
                ),
                ids2.as_slice(),
                false,
            ),
            (
                "subdoc added rejected",
                make_commit(
                    vec![
                        make_change(1, "surf", "s1", &["xywh"]),
                        make_change(2, "surf", "s2", &["xywh"]),
                    ],
                    true,
                    SessionOriginKind::LocalTransact,
                    vec![1],
                    vec!["sub-1".into()],
                ),
                ids2.as_slice(),
                false,
            ),
        ];

        for (label, commit, expected_ids, want) in cases {
            assert_eq!(
                drag::is_surface_xywh_commit(&commit, "surf", expected_ids),
                want,
                "{label}"
            );
        }
    }
}

//! Pointer move handling for Edgeless gestures, drag snapping, and hover states.

use std::collections::BTreeSet;

use ui::{Bounds, Context, MouseButton, MouseMoveEvent, Window};

use blocksuite_editor::surface::snap_connector_endpoint;

use crate::{PlaygroundView, editor_session::DocumentSelection};

use super::{
    ERASER_TRAIL_POINTS, EdgelessGesture, EdgelessTool, NOTE_CARD_PADDING, SpatialItemKind,
    compute_drag_selection_snap_delta, constrain_shift_drag, eraser_step_hits,
    hit_test_note_slice_gap, normalized_rect, rotate_point_around,
};

impl PlaygroundView {
    pub(crate) fn on_edgeless_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sample_edgeless_awareness_cursor(event.position, window, cx);
        if (event.pressed_button.is_some() || self.edgeless.authoring.inline_edit.is_some())
            && self.edgeless.authoring.hovered_item.take().is_some()
        {
            cx.notify();
        }
        // Middle-button pan continues to work as before; release if pointer press was lost or
        // while a region-selection drag holds the camera lock.
        if self.is_region_drag_active() {
            self.edgeless.drag_pan_anchor = None;
        }
        if self.edgeless.drag_pan_anchor.is_some() && event.pressed_button.is_none() {
            self.edgeless.drag_pan_anchor = None;
            cx.notify();
        }
        if let Some(prev) = self.edgeless.drag_pan_anchor {
            let dx = f32::from(event.position.x) - f32::from(prev.x);
            let dy = f32::from(event.position.y) - f32::from(prev.y);
            self.pending_edgeless_focus = None;
            self.edgeless.camera.pan_by_screen_delta(dx, dy);
            self.edgeless.drag_pan_anchor = Some(event.position);
            self.edgeless.camera_initialized = true;
            self.clear_database_hover_fields();
            cx.notify();
            return;
        }

        if self.update_region_pointer_move(event, window, cx) {
            return;
        }

        // If the primary button was cancelled/released outside the canvas without a MouseUp,
        // unwind any active left-button gesture without committing partial CRDT state.
        if event.pressed_button != Some(MouseButton::Left)
            && self.edgeless.authoring.gesture.take().is_some()
        {
            cx.notify();
        }

        // Drag-selecting text inside an inline-edited Edgeless Note or EdgelessText block.
        if self.editor.dragging
            && let Some((editing_id, is_note)) = self.edgeless.authoring.editing_spatial_block()
        {
            let editing_id = editing_id.to_string();
            if let Some(info) = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == editing_id)
                .cloned()
                && let Some(layout) = self.edgeless.cached_block_layout(&editing_id, is_note)
            {
                let (vp_origin, _) = self.canvas_rect(window);
                let world_pt = self
                    .edgeless
                    .camera
                    .screen_to_world(event.position, vp_origin);
                let (cx_w, cy_w) = info.rect.center();
                let (lx, ly) = rotate_point_around(
                    f32::from(world_pt.x),
                    f32::from(world_pt.y),
                    cx_w,
                    cy_w,
                    -info.rotate_deg,
                );
                let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
                let flow_x = (lx - info.rect.x) / info.scale - pad;
                let flow_y = (ly - info.rect.y) / info.scale - pad;
                if let Some(pt) = self.hit_edgeless_text(&layout, flow_x, flow_y)
                    && let Some(old) = self.editor.selection.clone()
                    && layout
                        .block(&old.anchor.block_id)
                        .map(|block| block.is_title_block)
                        == layout.block(&pt.block_id).map(|block| block.is_title_block)
                {
                    let next = DocumentSelection {
                        anchor: old.anchor,
                        focus: pt,
                    };
                    self.change_selection(next, window, cx);
                }
            }
            return;
        }

        // Drag-selecting text inside an active EdgelessLabelEditor (Shape / Connector / Frame / SurfaceText).
        if let Some(EdgelessGesture::SelectLabelText { anchor_utf16 }) =
            self.edgeless.authoring.gesture
        {
            if let Some((off, _)) = self.hit_label_editor_at(
                f32::from(event.position.x),
                f32::from(event.position.y),
                window,
            ) && let Some(ed_mut) = self.edgeless.authoring.label_editor_mut()
            {
                ed_mut.select_directional(anchor_utf16, off);
                self.edgeless_update_label_anchors();
                window.notify_text_input_changed(&self.editor_focus);
                cx.notify();
            }
            return;
        }

        let (vp_origin, vp_size) = self.canvas_rect(window);
        if self.hover_quick_connect_panel(event.position, vp_origin, vp_size, cx) {
            return;
        }
        let world_pt = self
            .edgeless
            .camera
            .screen_to_world(event.position, vp_origin);
        let wx = f32::from(world_pt.x);
        let wy = f32::from(world_pt.y);
        let shift = event.modifiers.shift;
        let zoom = self.edgeless.camera.zoom;

        let conn_snap = match &self.edgeless.authoring.gesture {
            Some(EdgelessGesture::CreateConnector { source_id, .. }) if !shift => self
                .edgeless
                .authoring
                .snap_connector_port(wx, wy, zoom, source_id.as_deref()),
            Some(EdgelessGesture::DragConnectorEndpoint { fixed_id, .. }) if !shift => self
                .edgeless
                .authoring
                .snap_connector_port(wx, wy, zoom, fixed_id.as_deref()),
            Some(EdgelessGesture::QuickConnect { source_id, .. }) => self
                .edgeless
                .authoring
                .snap_connector_port(wx, wy, zoom, Some(source_id.as_str())),
            _ => None,
        };

        let floating_connector_end = match &self.edgeless.authoring.gesture {
            Some(EdgelessGesture::DragConnectorEndpoint {
                fixed_id: Some(id),
                fixed_port: None,
                ..
            }) if shift => self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == *id),
            _ => None,
        };

        let drag_snap = if let Some(EdgelessGesture::DragSelection {
            start_world,
            initial,
            ..
        }) = &self.edgeless.authoring.gesture
        {
            let (raw_dx, raw_dy) = if shift {
                constrain_shift_drag(*start_world, (wx, wy))
            } else {
                (wx - start_world.0, wy - start_world.1)
            };
            Some(compute_drag_selection_snap_delta(
                &self.edgeless.authoring.painted_items,
                initial,
                raw_dx,
                raw_dy,
                zoom,
            ))
        } else {
            None
        };

        let connector_label_preview = match &self.edgeless.authoring.gesture {
            Some(EdgelessGesture::DragConnectorLabel(drag)) => self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == drag.id)
                .and_then(|item| drag.placement(&item.polyline, (wx, wy), zoom)),
            _ => None,
        };
        match self.edgeless.authoring.gesture.as_mut() {
            Some(EdgelessGesture::DragMindmapBranch(drag)) => {
                drag.update((wx, wy), zoom);
                cx.notify();
            }
            Some(EdgelessGesture::DragConnectorLabel(drag)) => {
                drag.preview = connector_label_preview;
                cx.notify();
            }
            Some(EdgelessGesture::RegionSelect { .. }) => {}
            Some(EdgelessGesture::QuickConnect {
                start_screen,
                current_world,
                target_id,
                target_port,
                target_world,
                dragged,
                ..
            }) => {
                let dx = f32::from(event.position.x) - f32::from(start_screen.x);
                let dy = f32::from(event.position.y) - f32::from(start_screen.y);
                if dx.hypot(dy) > 8.0 * zoom {
                    *dragged = true;
                }
                *current_world = (wx, wy);
                if let Some((tid, tport, tw)) = conn_snap {
                    *target_id = Some(tid);
                    *target_port = Some(tport);
                    *target_world = Some(tw);
                } else {
                    *target_id = None;
                    *target_port = None;
                    *target_world = None;
                }
                cx.notify();
            }
            Some(EdgelessGesture::Pan {
                start_screen,
                last_screen,
                moved,
            }) => {
                let dx = f32::from(event.position.x) - f32::from(last_screen.x);
                let dy = f32::from(event.position.y) - f32::from(last_screen.y);
                let total_dx = f32::from(event.position.x) - f32::from(start_screen.x);
                let total_dy = f32::from(event.position.y) - f32::from(start_screen.y);
                if total_dx.hypot(total_dy) > 4.0 {
                    *moved = true;
                }
                self.pending_edgeless_focus = None;
                self.edgeless.camera.pan_by_screen_delta(dx, dy);
                *last_screen = event.position;
                self.edgeless.camera_initialized = true;
                cx.notify();
            }
            Some(EdgelessGesture::Marquee {
                start_world,
                current_world,
            }) => {
                *current_world = (wx, wy);
                let marquee = normalized_rect(*start_world, *current_world);
                let items = &self.edgeless.authoring.painted_items;
                let hits: BTreeSet<String> = items
                    .iter()
                    .filter(|item| {
                        if item.locked {
                            return false;
                        }
                        if item.kind == SpatialItemKind::Frame && !item.frame_children.is_empty() {
                            marquee.contains_rect(item.rect)
                        } else if item.kind == SpatialItemKind::Group {
                            false
                        } else {
                            item.rect.intersects(marquee)
                        }
                    })
                    .filter_map(|item| {
                        let mut cur = item;
                        let mut depth = 0usize;
                        while let Some(gid) = cur.parent_group_id.as_deref() {
                            depth += 1;
                            if depth > items.len() {
                                return None;
                            }
                            let parent = items.iter().find(|p| p.id == gid)?;
                            if parent.locked {
                                return None;
                            }
                            cur = parent;
                        }
                        Some(cur.id.clone())
                    })
                    .collect();
                self.edgeless.authoring.selection = hits;
                cx.notify();
            }
            Some(EdgelessGesture::DragSelection {
                current_world,
                shift: g_shift,
                start_world,
                pending_dblclick,
                ..
            }) => {
                if pending_dblclick.is_some()
                    && (wx - start_world.0).hypot(wy - start_world.1) * zoom > 3.0
                {
                    *pending_dblclick = None;
                }
                let (sdx, sdy) = drag_snap.unwrap_or((0.0, 0.0));
                *current_world = (wx + sdx, wy + sdy);
                *g_shift = shift;
                cx.notify();
            }
            Some(EdgelessGesture::ResizeSelection {
                current_world,
                shift: g_shift,
                ..
            })
            | Some(EdgelessGesture::CreateShape {
                current_world,
                shift: g_shift,
                ..
            }) => {
                *current_world = (wx, wy);
                *g_shift = shift;
                cx.notify();
            }
            Some(EdgelessGesture::CreateFrame { current_world, .. })
            | Some(EdgelessGesture::CreateNote { current_world, .. }) => {
                *current_world = (wx, wy);
                cx.notify();
            }
            Some(EdgelessGesture::RotateSelection {
                center_world,
                start_angle,
                initial_rotate,
                current_rotate,
                ..
            }) => {
                let angle = ((wy - center_world.1) as f64)
                    .atan2((wx - center_world.0) as f64)
                    .to_degrees();
                let mut next = (*initial_rotate + (angle - *start_angle)).rem_euclid(360.0);
                if shift {
                    next = (next / 15.0).round() * 15.0;
                }
                *current_rotate = next;
                cx.notify();
            }
            Some(EdgelessGesture::CreateConnector {
                current_world,
                source_world,
                target_id,
                target_port,
                target_world,
                ..
            }) => {
                *current_world = if shift {
                    snap_connector_endpoint(*source_world, (wx, wy), None)
                } else {
                    (wx, wy)
                };
                if let Some((tid, port, pt)) = conn_snap {
                    *target_id = Some(tid);
                    *target_port = Some(port);
                    *target_world = Some(pt);
                } else {
                    *target_id = None;
                    *target_port = None;
                    *target_world = None;
                }
                cx.notify();
            }
            Some(EdgelessGesture::DragConnectorEndpoint {
                current_world,
                fixed_world,
                snap_id,
                snap_port,
                snap_world,
                ..
            }) => {
                *current_world = if shift {
                    snap_connector_endpoint(*fixed_world, (wx, wy), floating_connector_end)
                } else {
                    (wx, wy)
                };
                if let Some((tid, port, pt)) = conn_snap {
                    *snap_id = Some(tid);
                    *snap_port = Some(port);
                    *snap_world = Some(pt);
                } else {
                    *snap_id = None;
                    *snap_port = None;
                    *snap_world = None;
                }
                cx.notify();
            }
            Some(EdgelessGesture::DrawStroke { points_world, .. }) => {
                let should_push = points_world
                    .last()
                    .is_none_or(|&(lx, ly)| ((wx as f64 - lx).hypot(wy as f64 - ly)) >= 2.0);
                if should_push {
                    points_world.push((wx as f64, wy as f64));
                    cx.notify();
                }
            }
            Some(EdgelessGesture::Erase {
                trail_world,
                targets,
            }) => {
                let prev = trail_world.last().copied().unwrap_or((wx, wy));
                for item in self.edgeless.authoring.painted_items.iter() {
                    if !targets.contains(&item.id) && eraser_step_hits(item, prev, (wx, wy)) {
                        targets.push(item.id.clone());
                    }
                }
                trail_world.push((wx, wy));
                let excess = trail_world.len().saturating_sub(ERASER_TRAIL_POINTS);
                trail_world.drain(..excess);
                cx.notify();
            }
            Some(EdgelessGesture::SelectLabelText { .. }) | None => {}
        }

        let vp_w = f32::from(vp_size.width).max(1.0);
        let vp_h = f32::from(vp_size.height).max(1.0);
        let over_toolbar = self.edgeless.authoring.gesture.is_none()
            && self
                .edgeless
                .authoring
                .point_in_toolbar(event.position, vp_origin);
        let authoring = &self.edgeless.authoring;
        let hovered = (!over_toolbar
            && !self.is_edgeless_write_readonly()
            && !self.is_touch_host()
            && event.pressed_button.is_none()
            && authoring.gesture.is_none()
            && authoring.inline_edit.is_none()
            && authoring.tool == EdgelessTool::Select
            && !authoring.space_pan
            && Bounds::new(vp_origin, vp_size).contains(&event.position))
        .then(|| authoring.pick_hover_item(wx, wy, zoom))
        .flatten();
        if self.edgeless.authoring.hovered_item.as_deref() != hovered {
            self.edgeless.authoring.hovered_item = hovered.map(str::to_owned);
            cx.notify();
        }
        self.update_quick_connect_hover(over_toolbar, event.position, vp_origin, cx);

        let next_slice_hover = if !over_toolbar
            && !self.is_edgeless_write_readonly()
            && self.edgeless.authoring.gesture.is_none()
            && self.edgeless.authoring.inline_edit.is_none()
            && let Some(snap) = self.snapshot.as_deref()
            && let Some(single) = self.edgeless.authoring.single_selected()
            && single.kind == SpatialItemKind::Note
            && !single.locked
            && self.edgeless.authoring.note_slicer.as_deref() == Some(single.id.as_str())
            && let Some(layout) = self.edgeless.cached_block_layout(&single.id, true)
        {
            hit_test_note_slice_gap(
                snap,
                single,
                &layout,
                event.position,
                vp_origin,
                self.edgeless.camera,
                vp_w,
            )
            .map(|idx| (single.id.clone(), idx))
        } else {
            None
        };
        if self.edgeless.authoring.hovered_note_slice != next_slice_hover {
            self.edgeless.authoring.hovered_note_slice = next_slice_hover;
            cx.notify();
        }

        let next_cursor = self.edgeless.authoring.cursor_for_pointer(
            event.position,
            vp_origin,
            vp_w,
            vp_h,
            self.edgeless.camera,
            self.edgeless_readonly,
        );
        if self.edgeless.authoring.hover_cursor != next_cursor {
            self.edgeless.authoring.hover_cursor = next_cursor;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::snap_connector_endpoint;

    #[test]
    fn connector_endpoint_rounds_to_fifteen_degree_steps_about_its_anchor() {
        let anchor = (85.0, -40.0);
        for (input, expected) in [(7.0_f32, 0.0), (19.0, 15.0), (-31.0, -30.0), (139.0, 135.0)] {
            let (sin, cos) = input.to_radians().sin_cos();
            let point = snap_connector_endpoint(
                anchor,
                (anchor.0 + cos * 100.0, anchor.1 + sin * 100.0),
                None,
            );
            let (dx, dy) = (point.0 - anchor.0, point.1 - anchor.1);
            assert!((dy.atan2(dx).to_degrees() - expected).abs() < 0.03);
            assert!((dx.hypot(dy) - 100.0).abs() < 0.05);
        }
        assert_eq!(snap_connector_endpoint(anchor, anchor, None), anchor);
    }

    #[test]
    fn connector_flip_swaps_endpoint_bindings_and_undo_restores_them() {
        use blocksuite_playground_doc::read::SurfaceElementKind;

        use crate::edgeless::{
            EdgelessElementAction, edgeless_toolbar_tests::start_edgeless_toolbar_view,
            find_surface_element,
        };

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless_set_selection(["conn-1".into()], cx);
                let endpoints = |view: &crate::PlaygroundView| {
                    let (_, element) =
                        find_surface_element(view.page_snapshot().unwrap(), "conn-1").unwrap();
                    let SurfaceElementKind::Connector(connector) = &element.kind else {
                        panic!("expected connector");
                    };
                    (connector.source.clone(), connector.target.clone())
                };
                let (source, target) = endpoints(view);
                view.apply_edgeless_element_action(
                    EdgelessElementAction::FlipConnectorDirection,
                    cx,
                );
                assert_eq!(endpoints(view), (target.clone(), source.clone()));
                view.history(false, window, cx).unwrap();
                assert_eq!(endpoints(view), (source, target));
            })
        })
        .unwrap();
    }

    #[test]
    fn draw_stroke_mouseup_commits_short_tail_at_high_zoom_and_skips_zero_delta_click() {
        use blocksuite_playground_doc::read::{BlockContent, SurfaceElementKind};
        use ui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

        use crate::edgeless::{EdgelessTool, edgeless_toolbar_tests::start_edgeless_toolbar_view};

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless.authoring.tool = EdgelessTool::Brush;
                view.edgeless.camera.zoom = 4.0;
                let brush_count = |view: &crate::PlaygroundView| -> usize {
                    view.page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .filter_map(|c| match &c.content {
                            BlockContent::Surface { elements, .. } => Some(
                                elements
                                    .iter()
                                    .filter(|e| matches!(e.kind, SurfaceElementKind::Brush(_)))
                                    .count(),
                            ),
                            _ => None,
                        })
                        .sum()
                };
                let before = brush_count(view);

                // (a) Zero-delta in-place click must not commit a brush dot.
                let start = point(px(300.0), px(300.0));
                view.on_edgeless_left_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: start,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                view.on_edgeless_left_up(
                    &MouseUpEvent {
                        button: MouseButton::Left,
                        position: start,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                    },
                    window,
                    cx,
                );
                assert_eq!(
                    brush_count(view),
                    before,
                    "zero-delta click must not create a Brush element"
                );

                // (b) At zoom=4.0, a 6px screen move (1.5 world units < 2.0 threshold)
                // followed by MouseUp must push the release endpoint and commit the stroke.
                let end = point(px(306.0), px(300.0));
                let (vp_origin, _) = view.canvas_rect(window);
                let expected_end = view.edgeless.camera.screen_to_world(end, vp_origin);
                view.on_edgeless_left_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: start,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                view.on_edgeless_pointer_move(
                    &MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::none(),
                    },
                    window,
                    cx,
                );
                view.on_edgeless_left_up(
                    &MouseUpEvent {
                        button: MouseButton::Left,
                        position: end,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                    },
                    window,
                    cx,
                );
                assert_eq!(
                    brush_count(view),
                    before + 1,
                    "short sub-2.0-world-unit stroke must commit on MouseUp"
                );
                let snap = view.page_snapshot().unwrap();
                let brush = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find_map(|c| match &c.content {
                        BlockContent::Surface { elements, .. } => elements
                            .iter()
                            .rev()
                            .find(|e| matches!(e.kind, SurfaceElementKind::Brush(_))),
                        _ => None,
                    })
                    .expect("committed brush");
                let SurfaceElementKind::Brush(data) = &brush.kind else {
                    unreachable!();
                };
                let last_pt = data.points.last().expect("last point");
                let actual_end_x = data.xywh[0] + last_pt[0];
                let actual_end_y = data.xywh[1] + last_pt[1];
                assert!(
                    (actual_end_x - f32::from(expected_end.x) as f64).abs() < 1e-3
                        && (actual_end_y - f32::from(expected_end.y) as f64).abs() < 1e-3,
                    "committed brush tail ({actual_end_x}, {actual_end_y}) must match MouseUp world ({}, {})",
                    f32::from(expected_end.x),
                    f32::from(expected_end.y)
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn draw_stroke_lost_pressed_button_aborts_gesture_without_committing_or_trailing() {
        use blocksuite_playground_doc::read::{BlockContent, SurfaceElementKind};
        use ui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, point, px};

        use crate::edgeless::{EdgelessTool, edgeless_toolbar_tests::start_edgeless_toolbar_view};

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless.authoring.tool = EdgelessTool::Brush;
                let brush_count = |view: &crate::PlaygroundView| -> usize {
                    view.page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .filter_map(|c| match &c.content {
                            BlockContent::Surface { elements, .. } => Some(
                                elements
                                    .iter()
                                    .filter(|e| matches!(e.kind, SurfaceElementKind::Brush(_)))
                                    .count(),
                            ),
                            _ => None,
                        })
                        .sum()
                };
                let before = brush_count(view);

                view.on_edgeless_left_down(
                    &MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(260.0), px(260.0)),
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                view.on_edgeless_pointer_move(
                    &MouseMoveEvent {
                        position: point(px(300.0), px(260.0)),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::none(),
                    },
                    window,
                    cx,
                );
                assert!(view.edgeless.authoring.gesture.is_some());

                // Simulated pointercancel / lost button: pressed_button == None.
                view.on_edgeless_pointer_move(
                    &MouseMoveEvent {
                        position: point(px(320.0), px(260.0)),
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    },
                    window,
                    cx,
                );
                assert!(
                    view.edgeless.authoring.gesture.is_none(),
                    "lost pressed_button must immediately abort active DrawStroke gesture"
                );
                assert_eq!(
                    brush_count(view),
                    before,
                    "aborted gesture must not commit any Brush element"
                );

                // Subsequent unpressed hover must not start or extend any stroke.
                view.on_edgeless_pointer_move(
                    &MouseMoveEvent {
                        position: point(px(380.0), px(280.0)),
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    },
                    window,
                    cx,
                );
                assert!(view.edgeless.authoring.gesture.is_none());
                assert_eq!(brush_count(view), before);
            })
        })
        .unwrap();
    }
}

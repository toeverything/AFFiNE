//! Four-way `auto-complete` quick-connect execution:
//! click clones the selected Shape in the arrow direction and connects them;
//! drag connects to an existing hovered item or creates a cloned Shape at the drop point.

use blocksuite_playground_doc::{
    read::{ConnectorMode, ShapeType, SurfaceElementKind},
    schema::{ConnectorEndpointSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    EdgelessPropsKey, QuickConnectDirection, WorldRect, cloned_shape_world_rect_avoiding,
    creation_style::style_surface_element, find_surface_element, next_index_after,
    next_spatial_index, paste_convert::json_to_any,
};

fn shape_type_wire(st: ShapeType) -> &'static str {
    match st {
        ShapeType::Rect => "rect",
        ShapeType::Ellipse => "ellipse",
        ShapeType::Diamond => "diamond",
        ShapeType::Triangle => "triangle",
    }
}

impl PlaygroundView {
    /// Update quick-connect arrow hover state and schedule the deterministic `300ms` ghost preview wakeup.
    pub(super) fn update_quick_connect_hover(
        &mut self,
        over_toolbar: bool,
        position: ui::Point<ui::Pixels>,
        vp_origin: ui::Point<ui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let next_qc_hover = if !over_toolbar
            && !self.is_edgeless_write_readonly()
            && self.edgeless.authoring.gesture.is_none()
            && self.edgeless.authoring.inline_edit.is_none()
            && self.edgeless.authoring.tool == super::EdgelessTool::Select
            && let Some(single) = self.edgeless.authoring.single_selected()
        {
            super::hit_test_auto_complete_arrow(single, position, vp_origin, self.edgeless.camera)
                .map(|dir| (single.id.clone(), dir))
        } else {
            None
        };
        let qc_changed = match (&self.edgeless.authoring.quick_connect_hover, next_qc_hover) {
            (Some(cur), Some((ref id, dir))) if cur.source_id == *id && cur.direction == dir => {
                false
            }
            (_, Some((source_id, direction))) => {
                let now_ms = self.now_ms(cx);
                self.edgeless.authoring.last_frame_now_ms = now_ms;
                self.edgeless.authoring.quick_connect_hover = Some(super::QuickConnectHoverState {
                    source_id: source_id.clone(),
                    direction,
                    hovered_since_ms: now_ms,
                });
                self.edgeless_runtime.quick_connect_hover_gen = self
                    .edgeless_runtime
                    .quick_connect_hover_gen
                    .wrapping_add(1);
                let hover_gen = self.edgeless_runtime.quick_connect_hover_gen;
                let delay =
                    std::time::Duration::from_millis(super::QUICK_CONNECT_GHOST_DELAY_MS as u64);
                self.edgeless_runtime.quick_connect_hover_timer =
                    Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update(cx, |view, cx| {
                            if view.edgeless_runtime.quick_connect_hover_gen == hover_gen
                                && view
                                    .edgeless
                                    .authoring
                                    .quick_connect_hover
                                    .as_ref()
                                    .is_some_and(|h| {
                                        h.source_id == source_id && h.direction == direction
                                    })
                            {
                                view.edgeless.authoring.last_frame_now_ms = view.now_ms(cx);
                                cx.notify();
                            }
                        });
                    }));
                true
            }
            (Some(_), None) => {
                self.edgeless_runtime.quick_connect_hover_gen = self
                    .edgeless_runtime
                    .quick_connect_hover_gen
                    .wrapping_add(1);
                self.edgeless_runtime.quick_connect_hover_timer = None;
                self.edgeless.authoring.quick_connect_hover = None;
                true
            }
            (None, None) => false,
        };
        if qc_changed {
            cx.notify();
        }
    }

    pub(super) fn collect_drag_initials(&self) -> Vec<super::DragItemInitial> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let ids = self.expand_selection_with_containers(&self.edgeless.authoring.selection);
        let mut out = Vec::new();
        for item in self.edgeless.authoring.painted_items.iter() {
            if !ids.contains(&item.id) || item.locked {
                continue;
            }
            let mut points = None;
            let mut connector_source = None;
            let mut connector_target = None;
            let mut connector_label_xywh = None;
            if let Some((_, el)) = find_surface_element(snapshot, &item.id) {
                match &el.kind {
                    SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
                        points = Some(
                            s.points
                                .iter()
                                .map(|p| {
                                    if s.simulated_pressure {
                                        vec![p[0], p[1]]
                                    } else {
                                        vec![p[0], p[1], p[2]]
                                    }
                                })
                                .collect(),
                        );
                    }
                    SurfaceElementKind::Connector(c) => {
                        connector_source = Some((c.source.id.clone(), c.source.position));
                        connector_target = Some((c.target.id.clone(), c.target.position));
                        connector_label_xywh = c.label_xywh;
                    }
                    _ => {}
                }
            }
            out.push(super::DragItemInitial {
                id: item.id.clone(),
                kind: item.kind,
                surface_id: item.surface_id.clone(),
                rect: item.rect,
                rotate_deg: item.rotate_deg,
                points,
                connector_source,
                connector_target,
                connector_label_xywh,
            });
        }
        out
    }

    /// Click a left/right `+` arrow on a selected Note: creates an adjacent Note at `MAIN_GAP`
    /// in one atomic undo step and selects it.
    pub fn edgeless_quick_connect_note_click(
        &mut self,
        source_id: &str,
        direction: QuickConnectDirection,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_edgeless_write_readonly() {
            return None;
        }
        let source_item = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == source_id && i.kind == super::SpatialItemKind::Note)?
            .clone();
        if source_item.locked {
            return None;
        }
        let target_rect = cloned_shape_world_rect_avoiding(
            source_item.rect,
            direction,
            source_id,
            source_item.rotate_deg,
            &self.edgeless.authoring.painted_items,
        );
        let snapshot = self.snapshot.clone()?;
        let root_id = snapshot.root.as_ref()?.id.clone();
        let next_idx = next_spatial_index(&snapshot).ok()?;
        let cid = self.page()?.client_id();
        let note_id = self.edgeless.authoring.next_id("note", cid);
        let para_id = self.edgeless.authoring.next_id("para", cid);
        let xywh = [
            target_rect.x as f64,
            target_rect.y as f64,
            target_rect.w as f64,
            target_rect.h as f64,
        ];
        let note_id_clone = note_id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_block(
                    &note_id_clone,
                    blocksuite_playground_doc::schema::BlockSpec::Note {
                        xywh: Some(PageDocSession::format_xywh(xywh)),
                    },
                    Some(&root_id),
                    None,
                    now_ms,
                )?;
                page.set_block_index(&note_id_clone, &next_idx, now_ms)?;
                page.add_block(
                    &para_id,
                    blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                        text: String::new(),
                        paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                    },
                    Some(&note_id_clone),
                    None,
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        })?;
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless.authoring.selection.clear();
        self.edgeless.authoring.selection.insert(note_id.clone());
        Some(note_id)
    }

    /// Click an `auto-complete` arrow on `source_id` in `direction`:
    /// clones the shape in that direction and attaches a Connector in one atomic undo step.
    pub fn edgeless_quick_connect_click(
        &mut self,
        source_id: &str,
        direction: QuickConnectDirection,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        if self.is_edgeless_write_readonly() {
            return None;
        }
        let source_item = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == source_id)?
            .clone();
        if source_item.locked || source_item.in_mindmap {
            return None;
        }
        let target_rect = cloned_shape_world_rect_avoiding(
            source_item.rect,
            direction,
            source_id,
            source_item.rotate_deg,
            &self.edgeless.authoring.painted_items,
        );
        let mode = if source_item.rotate_deg != 0.0 {
            ConnectorMode::Curve
        } else {
            ConnectorMode::Orthogonal
        };
        self.edgeless_quick_connect_clone_at(
            source_id,
            source_item.surface_id.as_deref()?,
            direction,
            target_rect,
            mode,
            cx,
        )
    }

    /// Commit a `QuickConnect` drag release:
    /// - if `target_id` is `Some`, connects `source_id` to `target_id`;
    /// - otherwise clones `source_id` centered at `drop_world` and connects them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn edgeless_commit_quick_connect(
        &mut self,
        source_id: &str,
        source_surface_id: &str,
        direction: QuickConnectDirection,
        drop_world: (f32, f32),
        target_id: Option<String>,
        target_port: Option<[f64; 2]>,
        dragged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        let Some(source_item) = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == source_id)
            .cloned()
        else {
            return;
        };
        if source_item.locked || source_item.in_mindmap {
            return;
        }
        if !dragged {
            if let Some((id, _)) = self.edgeless_quick_connect_click(source_id, direction, cx) {
                self.edgeless_edit_quick_connect_label(&id, window, cx);
            }
            return;
        }
        if let Some(tid) = target_id
            && tid != source_id
        {
            let Some(snapshot) = self.snapshot.clone() else {
                return;
            };
            let Ok(next_idx) = next_spatial_index(&snapshot) else {
                return;
            };
            let Some(cid) = self.page().map(|p| p.client_id()) else {
                return;
            };
            let conn_id = self.edgeless.authoring.next_id("conn", cid);
            let seed = ((cid as i32).wrapping_mul(29)
                ^ (self.edgeless.authoring.next_id_seq as i32 + 29).wrapping_mul(41))
                | 1;
            let mode = ConnectorMode::Orthogonal as i32;
            let sid = source_surface_id.to_string();
            let src_id = source_id.to_string();
            let source_port = find_surface_element(&snapshot, source_id)
                .filter(|(_, source)| source.rotate != 0.0)
                .map(|_| direction.source_port());
            let conn_id_clone = conn_id.clone();
            let now_ms = self.now_ms(cx) as u64;
            let defaults = self.edgeless.authoring.props.resolved().clone();
            let commit = self.page_mut().ok().and_then(|page| {
                page.structural_edit(now_ms, move |page| {
                    page.add_surface_element(
                        &sid,
                        conn_id_clone.clone(),
                        &next_idx,
                        SurfaceElementSpec::Connector {
                            mode,
                            seed,
                            source: ConnectorEndpointSpec::element(src_id.clone(), source_port),
                            target: ConnectorEndpointSpec::element(tid.clone(), target_port),
                            text: None,
                            label_xywh: None,
                        },
                        now_ms,
                    )?;
                    style_surface_element(
                        page,
                        &defaults,
                        EdgelessPropsKey::Connector,
                        &["mode"],
                        (&sid, &conn_id_clone),
                        now_ms,
                    )
                })
                .ok()
                .flatten()
            });
            if let Some(commit) = commit {
                self.did_edgeless_doc_commit(commit, cx);
                self.edgeless.authoring.selection.clear();
                self.edgeless.authoring.selection.insert(conn_id);
            }
            return;
        }
        let target_rect = WorldRect::new(
            drop_world.0 - source_item.rect.w * 0.5,
            drop_world.1 - source_item.rect.h * 0.5,
            source_item.rect.w,
            source_item.rect.h,
        );
        let _ = self.edgeless_quick_connect_clone_at(
            source_id,
            source_surface_id,
            direction,
            target_rect,
            ConnectorMode::Orthogonal,
            cx,
        );
    }

    fn edgeless_quick_connect_clone_at(
        &mut self,
        source_id: &str,
        surface_id: &str,
        direction: QuickConnectDirection,
        target_rect: WorldRect,
        mode: ConnectorMode,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let snapshot = self.snapshot.clone()?;
        let (_, el) = find_surface_element(&snapshot, source_id)?;
        let SurfaceElementKind::Shape(src_shape) = &el.kind else {
            return None;
        };
        let shape_type = shape_type_wire(src_shape.shape_type).to_string();
        let filled = src_shape.filled;
        let rotated = el.rotate != 0.0;
        let mut style = [
            "rotate",
            "fillColor",
            "strokeColor",
            "strokeWidth",
            "strokeStyle",
            "shapeStyle",
            "roughness",
            "shadow",
            "color",
            "fontFamily",
            "fontSize",
            "fontWeight",
            "fontStyle",
            "textAlign",
            "textHorizontalAlign",
            "textVerticalAlign",
            "padding",
            "textResizing",
            "maxWidth",
        ]
        .into_iter()
        .filter_map(|key| el.props.get(key).map(|value| (key, json_to_any(value))))
        .collect::<Vec<_>>();
        if src_shape.radius != 0.0 {
            style.push(("radius", Any::Float64(src_shape.radius.into())));
        }
        let shape_idx = next_spatial_index(&snapshot).ok()?;
        let conn_idx = next_index_after(Some(&shape_idx)).ok()?;
        let cid = self.page()?.client_id();
        let new_shape_id = self.edgeless.authoring.next_id("shape", cid);
        let new_conn_id = self.edgeless.authoring.next_id("conn", cid);
        let shape_seed = ((cid as i32).wrapping_mul(19)
            ^ (self.edgeless.authoring.next_id_seq as i32 + 19).wrapping_mul(31))
            | 1;
        let conn_seed = shape_seed.wrapping_add(7) | 1;
        let sid = surface_id.to_string();
        let src_id = source_id.to_string();
        let new_shape_clone = new_shape_id.clone();
        let new_conn_clone = new_conn_id.clone();
        let xywh = PageDocSession::format_xywh([
            target_rect.x as f64,
            target_rect.y as f64,
            target_rect.w as f64,
            target_rect.h as f64,
        ]);
        let now_ms = self.now_ms(cx) as u64;
        let defaults = self.edgeless.authoring.props.resolved().clone();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_surface_element(
                    &sid,
                    new_shape_clone.clone(),
                    &shape_idx,
                    SurfaceElementSpec::Shape {
                        shape_type: shape_type.clone(),
                        xywh: xywh.clone(),
                        seed: shape_seed,
                        filled,
                        text: None,
                    },
                    now_ms,
                )?;
                for (key, value) in style {
                    page.set_surface_element_field(
                        &sid,
                        &new_shape_clone,
                        key,
                        SessionValue::Any(value),
                        now_ms,
                    )?;
                }
                page.add_surface_element(
                    &sid,
                    new_conn_clone.clone(),
                    &conn_idx,
                    SurfaceElementSpec::Connector {
                        mode: mode as i32,
                        seed: conn_seed,
                        source: ConnectorEndpointSpec::element(
                            src_id.clone(),
                            rotated.then(|| direction.source_port()),
                        ),
                        target: ConnectorEndpointSpec::element(
                            new_shape_clone.clone(),
                            rotated.then(|| direction.target_port()),
                        ),
                        text: None,
                        label_xywh: None,
                    },
                    now_ms,
                )?;
                style_surface_element(
                    page,
                    &defaults,
                    EdgelessPropsKey::Connector,
                    &["mode"],
                    (&sid, &new_conn_clone),
                    now_ms,
                )
            })
            .ok()
            .flatten()
        })?;
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless.authoring.selection.clear();
        self.edgeless
            .authoring
            .selection
            .insert(new_shape_id.clone());
        Some((new_shape_id, new_conn_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::{
        edgeless_canvas_media_tests::frame, edgeless_toolbar_tests::start_edgeless_toolbar_view,
    };

    #[test]
    fn quick_connect_drag_keeps_rotated_source_on_its_original_port_after_target_moves() {
        let direction = QuickConnectDirection::East;
        for rotation in [0, 90] {
            let (_, app, win, hw) = start_edgeless_toolbar_view();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .set_surface_element_field(
                            "surf",
                            "shape-a",
                            "rotate",
                            SessionValue::Any(Any::Integer(rotation)),
                            200,
                        )
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                })
            })
            .unwrap();
            frame(&app, win, &hw);

            let (connector_id, expected_anchor) = app
                .update(|cx| {
                    win.update(cx, |view, window, cx| {
                        let other_focus = cx.focus_handle();
                        other_focus.focus(window, cx);
                        let source = view
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|item| item.id == "shape-a")
                            .unwrap();
                        let anchor = direction.source_world_anchor(source.rect, source.rotate_deg);
                        view.edgeless_commit_quick_connect(
                            "shape-a",
                            "surf",
                            direction,
                            (660.0, 220.0),
                            Some("shape-b".into()),
                            Some([0.0, 0.5]),
                            true,
                            window,
                            cx,
                        );
                        assert!(other_focus.is_focused(window));
                        assert!(view.edgeless.authoring.label_editor().is_none());
                        let id = view
                            .edgeless
                            .authoring
                            .selection
                            .iter()
                            .next()
                            .unwrap()
                            .clone();
                        let snapshot = view.page_snapshot().unwrap();
                        let (_, element) = find_surface_element(snapshot, &id).unwrap();
                        let SurfaceElementKind::Connector(connector) = &element.kind else {
                            panic!("expected a connector");
                        };
                        assert_eq!(
                            connector.source.position,
                            (rotation != 0).then(|| direction.source_port())
                        );
                        (id, anchor)
                    })
                })
                .unwrap();
            frame(&app, win, &hw);

            if rotation != 0 {
                let route_source = |view: &PlaygroundView| {
                    view.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == connector_id)
                        .unwrap()
                        .polyline[0]
                };
                let assert_source = |(x, y): (f32, f32)| {
                    assert!(
                        (x - expected_anchor.0).abs() < 0.001
                            && (y - expected_anchor.1).abs() < 0.001
                    );
                };
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        assert_source(route_source(view));
                        let commit = view
                            .page_mut()
                            .unwrap()
                            .set_surface_element_field(
                                "surf",
                                "shape-b",
                                "xywh",
                                SessionValue::Any(Any::String("[300,0,150,84]".into())),
                                300,
                            )
                            .unwrap()
                            .unwrap();
                        view.did_edgeless_doc_commit(commit, cx);
                    })
                })
                .unwrap();
                frame(&app, win, &hw);
                app.update(|cx| win.update(cx, |view, _, _| assert_source(route_source(view))))
                    .unwrap();
            }
        }
    }

    #[test]
    fn quick_connect_click_focuses_the_new_label_and_undo_removes_shape_and_connector() {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let other_focus = cx.focus_handle();
                other_focus.focus(window, cx);
                let before = view.page().unwrap().export_doc_json().unwrap();
                view.edgeless_commit_quick_connect(
                    "shape-a",
                    "surf",
                    QuickConnectDirection::East,
                    (0.0, 0.0),
                    None,
                    None,
                    false,
                    window,
                    cx,
                );
                assert!(view.editor_focus.is_focused(window));
                assert!(view.edgeless.authoring.label_editor().is_some());
                assert_ne!(view.page().unwrap().export_doc_json().unwrap(), before);
                let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
                view.did_edgeless_doc_commit(undo, cx);
                assert_eq!(view.page().unwrap().export_doc_json().unwrap(), before);
            })
        })
        .unwrap();
        frame(&app, win, &hw);
    }
}

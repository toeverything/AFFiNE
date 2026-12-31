//! Complete a free quick-connect endpoint with a new canvas object.

use blocksuite_editor::surface::preview_connector_polyline;
use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, ShapeStyle, ShapeType, SurfaceElementKind},
    schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec},
};
use ui::{Context, Pixels, Point, Size, Window};
use y_octo::SessionValue;

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
};

use super::{
    AutoCompleteChoice, AutoCompletePanel, AutoCompleteTarget, EdgelessInlineEdit,
    EdgelessPropsKey, QuickConnectDirection, ShapePreset, SpatialItemInfo,
    creation_style::{style_block, style_surface_element},
    find_surface_element,
    mindmap_layout::{page_group_parents, surface_element_unlocked},
    next_index_after, next_spatial_index,
};

fn panel_direction(path: &[(f32, f32)], fallback: QuickConnectDirection) -> QuickConnectDirection {
    use QuickConnectDirection::*;
    let [.., a, b] = path else {
        return fallback;
    };
    let angle = (b.1 - a.1).atan2(b.0 - a.0).to_degrees().rem_euclid(360.0);
    if (45.0..=135.0).contains(&angle) {
        South
    } else if (135.0..=225.0).contains(&angle) {
        West
    } else if (225.0..=315.0).contains(&angle) {
        North
    } else {
        East
    }
}

impl PlaygroundView {
    pub(super) fn open_quick_connect_panel(
        &mut self,
        source: &SpatialItemInfo,
        surface_id: &str,
        direction: QuickConnectDirection,
        drop: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let snapshot = self.snapshot.clone()?;
        let (_, element) = find_surface_element(&snapshot, &source.id)?;
        let SurfaceElementKind::Shape(shape) = &element.kind else {
            return None;
        };
        let source_shape = match shape.shape_type {
            ShapeType::Rect if shape.radius > 0.0 => ShapePreset::RoundedRect,
            ShapeType::Rect => ShapePreset::Rect,
            ShapeType::Ellipse => ShapePreset::Ellipse,
            ShapeType::Diamond => ShapePreset::Diamond,
            ShapeType::Triangle => ShapePreset::Triangle,
        };
        let index = next_spatial_index(&snapshot, &self.edgeless_runtime.surface_cards).ok()?;
        let client = self.page()?.client_id();
        let connector_id = self.edgeless.authoring.next_id("conn", client);
        let seed = (self.edgeless.authoring.next_id_seq as i32)
            .wrapping_mul(89)
            .wrapping_add(1);
        let defaults = self.edgeless.authoring.props.resolved().clone();
        let mode = defaults.connector.mode;
        let port = direction.source_port();
        let path = preview_connector_polyline(
            mode,
            Some(&source.id),
            Some(port),
            direction.source_world_anchor(source.rect, source.rotate_deg),
            None,
            None,
            drop,
            &self.edgeless.authoring.painted_items,
        );
        let now_ms = self.now_ms(cx) as u64;
        let commit = self
            .page_mut()
            .ok()?
            .structural_edit(now_ms, |page| {
                page.add_surface_element(
                    surface_id,
                    connector_id.clone(),
                    &index,
                    SurfaceElementSpec::Connector {
                        mode: mode as i32,
                        seed,
                        source: ConnectorEndpointSpec::element(source.id.clone(), Some(port)),
                        target: ConnectorEndpointSpec::point(drop.0.into(), drop.1.into()),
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
                    (surface_id, &connector_id),
                    now_ms,
                )
            })
            .ok()
            .flatten()?;
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless.authoring.auto_complete_panel = Some(AutoCompletePanel {
            source_id: source.id.clone(),
            surface_id: surface_id.into(),
            connector_id,
            source_shape,
            source_scribbled: shape.shape_style == ShapeStyle::Scribbled,
            source_size: (shape.xywh[2] as f32, shape.xywh[3] as f32),
            drop,
            direction: panel_direction(&path, direction),
            hover: None,
            pressed: None,
        });
        self.edgeless_set_selection([], cx);
        cx.notify();
        Some(())
    }

    fn quick_connect_panel_hit(
        &self,
        position: Point<Pixels>,
        origin: Point<Pixels>,
        viewport: Size<Pixels>,
    ) -> (bool, Option<AutoCompleteChoice>) {
        self.edgeless
            .authoring
            .auto_complete_panel
            .as_ref()
            .map_or((false, None), |panel| {
                panel.hit(
                    (
                        (position.x - origin.x).into(),
                        (position.y - origin.y).into(),
                    ),
                    self.edgeless.camera,
                    (viewport.width.into(), viewport.height.into()),
                )
            })
    }

    pub(in crate::edgeless) fn press_quick_connect_panel(
        &mut self,
        position: Point<Pixels>,
        origin: Point<Pixels>,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (inside, choice) = self.quick_connect_panel_hit(position, origin, viewport);
        if self.is_edgeless_write_readonly() || !inside {
            if self.edgeless.authoring.auto_complete_panel.take().is_some() {
                cx.notify();
            }
            return false;
        }
        if let Some(panel) = self.edgeless.authoring.auto_complete_panel.as_mut() {
            panel.pressed = choice;
        }
        true
    }

    pub(in crate::edgeless) fn hover_quick_connect_panel(
        &mut self,
        position: Point<Pixels>,
        origin: Point<Pixels>,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (inside, choice) = self.quick_connect_panel_hit(position, origin, viewport);
        if let Some(panel) = self.edgeless.authoring.auto_complete_panel.as_mut()
            && panel.hover != choice
        {
            panel.hover = choice;
            cx.notify();
        }
        inside
    }

    pub(in crate::edgeless) fn release_quick_connect_panel(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (origin, viewport) = self.canvas_rect(window);
        let (_, choice) = self.quick_connect_panel_hit(position, origin, viewport);
        let pressed = self
            .edgeless
            .authoring
            .auto_complete_panel
            .as_mut()
            .and_then(|panel| panel.pressed.take());
        if let Some(pressed) = pressed {
            if choice == Some(pressed) {
                self.choose_quick_connect_panel(pressed, window, cx);
            }
            return true;
        }
        false
    }

    fn choose_quick_connect_panel(
        &mut self,
        choice: AutoCompleteChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let panel = self.edgeless.authoring.auto_complete_panel.take()?;
        cx.notify();
        if self.is_edgeless_write_readonly() {
            return None;
        }
        let snapshot = self.snapshot.clone()?;
        let (surface_id, element) = find_surface_element(&snapshot, &panel.connector_id)?;
        let SurfaceElementKind::Connector(connector) = &element.kind else {
            return None;
        };
        if surface_id != panel.surface_id
            || connector.source.id.as_deref() != Some(panel.source_id.as_str())
            || connector.target.id.is_some()
            || connector.target.position != Some([panel.drop.0.into(), panel.drop.1.into()])
        {
            return None;
        }
        let (source_surface, source) = find_surface_element(&snapshot, &panel.source_id)?;
        if source_surface != surface_id || !matches!(source.kind, SurfaceElementKind::Shape(_)) {
            return None;
        }
        let root = snapshot.root.as_ref()?;
        let group_parents = page_group_parents(&snapshot);
        let BlockContent::Surface { elements, .. } = &snapshot.block(surface_id)?.content else {
            return None;
        };
        if !surface_element_unlocked(elements, &group_parents, &panel.source_id)
            || !surface_element_unlocked(elements, &group_parents, &panel.connector_id)
        {
            return None;
        }
        let group = group_parents.get(panel.source_id.as_str()).copied();
        let port = panel.direction.target_port();
        let choice = panel.resolved(choice);
        let rect = panel.preview_rect(choice);
        let index = next_spatial_index(&snapshot, &self.edgeless_runtime.surface_cards).ok()?;
        let client = self.page()?.client_id();
        let id = self.edgeless.authoring.next_id(
            match choice {
                AutoCompleteTarget::Text => "edgeless-text",
                AutoCompleteTarget::Note => "note",
                AutoCompleteTarget::Frame => "frame",
                _ => "shape",
            },
            client,
        );
        let para = self.edgeless.authoring.next_id("para", client);
        let defaults = self.edgeless.authoring.props.resolved().clone();
        let seed = (self.edgeless.authoring.next_id_seq as i32)
            .wrapping_mul(89)
            .wrapping_add(1);
        let zoom = self.edgeless.camera.zoom;
        let now_ms = self.now_ms(cx) as u64;
        let frames = || {
            root.walk()
                .filter(|node| matches!(node.content, BlockContent::Frame { .. }))
        };
        let frame_count = frames().count();
        let frame_index = if choice == AutoCompleteTarget::Frame {
            let last = frames()
                .filter_map(|node| node.props.get("prop:presentationIndex")?.as_str())
                .filter(|index| !index.is_empty())
                .max();
            Some(next_index_after(last).ok()?)
        } else {
            None
        };
        let title = blocksuite_editor::i18n::editor_edgeless_auto_complete_frame_title(
            self.locale,
            &(frame_count + 1).to_string(),
        );
        let commit = self
            .page_mut()
            .ok()?
            .structural_edit(now_ms, |page| -> DocResult {
                let xywh = [rect.x.into(), rect.y.into(), rect.w.into(), rect.h.into()];
                match choice {
                    AutoCompleteTarget::Shape(preset) => {
                        let shape = defaults.shape(preset);
                        page.add_surface_element(
                            surface_id,
                            id.clone(),
                            &index,
                            SurfaceElementSpec::Shape {
                                shape_type: preset.as_spec_str().into(),
                                xywh:
                                    blocksuite_playground_doc::session::PageDocSession::format_xywh(
                                        xywh,
                                    ),
                                seed,
                                filled: shape.filled,
                                text: Some(String::new()),
                            },
                            now_ms,
                        )?;
                        style_surface_element(
                            page,
                            &defaults,
                            EdgelessPropsKey::Shape(preset),
                            &["filled", "radius"],
                            (surface_id, &id),
                            now_ms,
                        )?;
                    }
                    AutoCompleteTarget::Text => {
                        let extent = 50.0 * f64::from(zoom);
                        page.add_edgeless_text(
                            Some(surface_id),
                            &id,
                            &para,
                            &index,
                            [
                                xywh[0] - extent / 2.0,
                                xywh[1] - extent / 2.0,
                                extent,
                                extent,
                            ],
                            "",
                            now_ms,
                        )?;
                        style_block(page, &defaults, EdgelessPropsKey::EdgelessText, &id, now_ms)?;
                    }
                    AutoCompleteTarget::Note => {
                        page.add_edgeless_note(&root.id, &id, &para, &index, xywh, "", now_ms)?;
                        style_block(page, &defaults, EdgelessPropsKey::Note, &id, now_ms)?;
                    }
                    AutoCompleteTarget::Frame => {
                        page.add_block(
                            &id,
                            BlockSpec::Frame {
                                title: title.to_string(),
                                xywh: Some(
                                    blocksuite_playground_doc::session::PageDocSession::format_xywh(
                                        xywh,
                                    ),
                                ),
                                presentation_index: frame_index.clone(),
                            },
                            Some(surface_id),
                            None,
                            now_ms,
                        )?;
                        page.set_block_index(&id, &index, now_ms)?;
                        style_block(page, &defaults, EdgelessPropsKey::Frame, &id, now_ms)?;
                    }
                }
                if let Some(group) = group
                    && choice != AutoCompleteTarget::Frame
                {
                    page.update_group_children_delta(
                        surface_id,
                        &group.id,
                        std::slice::from_ref(&id),
                        &[],
                        now_ms,
                    )?;
                }
                page.set_surface_element_field(
                    surface_id,
                    &panel.connector_id,
                    "target",
                    SessionValue::Any(
                        ConnectorEndpointSpec::element(id.clone(), Some(port)).to_any(),
                    ),
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()?;
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless_set_selection([id.clone()], cx);
        match choice {
            AutoCompleteTarget::Shape(_) => self.edgeless_edit_quick_connect_label(&id, window, cx),
            AutoCompleteTarget::Text => {
                self.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::SpatialBlock {
                    block_id: id,
                    is_note: false,
                    created_new: true,
                });
                let caret = DocPoint::new(&para, 0);
                self.editor.selection = Some(DocumentSelection {
                    anchor: caret.clone(),
                    focus: caret,
                });
                self.restore_software_keyboard(window);
                window.notify_text_input_changed(&self.editor_focus);
            }
            _ => {}
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{ShapeType, SurfaceElementKind};
    use ui::Modifiers;

    use super::*;
    use crate::edgeless::{
        canvas_interaction_tests::{pointer, press},
        edgeless_canvas_media_tests::{click, frame, keystroke},
        edgeless_toolbar_tests::start_edgeless_toolbar_view,
    };

    #[test]
    fn quick_connect_panel_choices_bind_the_new_target_and_preserve_the_source() {
        for (button, expected_shape) in [
            ("square", Some((ShapeType::Rect, 0.0))),
            ("ellipse", Some((ShapeType::Ellipse, 0.0))),
            ("diamond", Some((ShapeType::Diamond, 0.0))),
            ("triangle", Some((ShapeType::Triangle, 0.0))),
            ("rounded_rectangle", Some((ShapeType::Rect, 0.1))),
            ("text", None),
            ("note", None),
            ("frame", None),
            ("same", Some((ShapeType::Rect, 0.0))),
        ] {
            let (platform, app, win, headless) = start_edgeless_toolbar_view();
            let panel = app
                .update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.edgeless_set_selection(["shape-a".into()], cx);
                        view.edgeless_commit_quick_connect(
                            "shape-a",
                            "surf",
                            QuickConnectDirection::North,
                            (500.0, 100.0),
                            None,
                            None,
                            true,
                            window,
                            cx,
                        );
                        let panel = view
                            .edgeless
                            .authoring
                            .auto_complete_panel
                            .clone()
                            .expect("panel");
                        assert!(view.edgeless_selection().is_empty());
                        let (_, element) = find_surface_element(
                            view.page_snapshot().unwrap(),
                            &panel.connector_id,
                        )
                        .unwrap();
                        let SurfaceElementKind::Connector(connector) = &element.kind else {
                            panic!("expected connector");
                        };
                        assert_eq!(connector.target.position, Some([500.0, 100.0]));
                        assert_eq!(connector.target.id, None);
                        panel
                    })
                })
                .unwrap();
            let pane = frame(&app, win, &headless).elements["edgeless.auto_complete.panel"].bounds;
            assert_eq!(pane.width, 136.0);
            assert_eq!(pane.height, 108.0);
            click(
                &app,
                win,
                &headless,
                &platform,
                &format!("edgeless.auto_complete.panel.{button}"),
            );
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(view.edgeless.authoring.auto_complete_panel.is_none());
                    let snapshot = view.page_snapshot().unwrap();
                    let (_, element) = find_surface_element(snapshot, &panel.connector_id).unwrap();
                    let SurfaceElementKind::Connector(connector) = &element.kind else {
                        panic!("expected connector");
                    };
                    assert_eq!(connector.source.id.as_deref(), Some("shape-a"));
                    assert_eq!(connector.source.position, Some([0.5, 0.0]));
                    assert_eq!(
                        connector.target.position,
                        Some(panel.direction.target_port())
                    );
                    let id = connector.target.id.as_deref().expect("bound endpoint");
                    if let Some((kind, radius)) = expected_shape {
                        let (_, target) = find_surface_element(snapshot, id).expect("new shape");
                        let SurfaceElementKind::Shape(shape) = &target.kind else {
                            panic!("expected shape");
                        };
                        assert_eq!(shape.shape_type, kind);
                        assert_eq!(shape.radius, radius);
                        assert!(shape.text.plain.is_empty());
                        assert_eq!(
                            view.edgeless
                                .authoring
                                .label_editor()
                                .unwrap()
                                .target
                                .item_id(),
                            id
                        );
                    } else {
                        let block = snapshot.block(id).expect("new block");
                        assert_eq!(
                            block.flavour,
                            if button == "text" {
                                "affine:edgeless-text".to_owned()
                            } else {
                                format!("affine:{button}")
                            }
                        );
                        if button == "note" {
                            assert_eq!(block.props["prop:displayMode"], "edgeless");
                        }
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn quick_connect_panel_escape_keeps_it_open_and_outside_press_keeps_the_connector() {
        let (platform, app, win, headless) = start_edgeless_toolbar_view();
        let id = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.edgeless_set_selection(["shape-a".into()], cx);
                    view.edgeless_commit_quick_connect(
                        "shape-a",
                        "surf",
                        QuickConnectDirection::North,
                        (500.0, 100.0),
                        None,
                        None,
                        true,
                        window,
                        cx,
                    );
                    view.edgeless
                        .authoring
                        .auto_complete_panel
                        .as_ref()
                        .unwrap()
                        .connector_id
                        .clone()
                })
            })
            .unwrap();
        keystroke(
            &app,
            win,
            &headless,
            &platform,
            "escape",
            Modifiers::default(),
        );
        assert!(
            frame(&app, win, &headless)
                .elements
                .contains_key("edgeless.auto_complete.panel")
        );
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let outer = pointer(view, window, (1200.0, 100.0));
                view.on_edgeless_left_down(&press(outer, 1), window, cx);
                assert!(view.edgeless.authoring.auto_complete_panel.is_none());
                let (_, element) =
                    find_surface_element(view.page_snapshot().unwrap(), &id).unwrap();
                let SurfaceElementKind::Connector(connector) = &element.kind else {
                    panic!("expected connector");
                };
                assert_eq!(connector.target.position, Some([500.0, 100.0]));
                assert_eq!(connector.target.id, None);
            })
        })
        .unwrap();
    }

    #[test]
    fn quick_connect_panel_rejects_a_choice_when_a_peer_locks_an_outer_group() {
        use blocksuite_playground_doc::session::PageDocSession;
        let (platform, app, win, headless) = start_edgeless_toolbar_view();
        let (connector_id, commits) = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    let grouped = view
                        .page_mut()
                        .unwrap()
                        .structural_edit(100, |page| {
                            for (id, child) in [("inner", "shape-a"), ("outer", "inner")] {
                                page.add_surface_element(
                                    "surf",
                                    id,
                                    "b0",
                                    SurfaceElementSpec::Group {
                                        seed: 82,
                                        title: id.into(),
                                        children: vec![child.into()],
                                    },
                                    100,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(grouped, cx);
                    view.edgeless_set_selection(["shape-a".into()], cx);
                    view.edgeless_commit_quick_connect(
                        "shape-a",
                        "surf",
                        QuickConnectDirection::North,
                        (500.0, 100.0),
                        None,
                        None,
                        true,
                        window,
                        cx,
                    );
                    let connector_id = view
                        .edgeless
                        .authoring
                        .auto_complete_panel
                        .as_ref()
                        .unwrap()
                        .connector_id
                        .clone();
                    let page = view.page_mut().unwrap();
                    let mut peer = PageDocSession::new(page.guid(), 33107).unwrap();
                    peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                        .unwrap();
                    let locked = peer
                        .set_surface_element_field(
                            "surf",
                            "outer",
                            "lockedBySelf",
                            SessionValue::Any(y_octo::Any::True),
                            200,
                        )
                        .unwrap()
                        .unwrap();
                    page.apply_remote_update_v1(&locked.update).unwrap();
                    let commits = page.local_commits();
                    view.refresh_document();
                    (connector_id, commits)
                })
            })
            .unwrap();
        click(
            &app,
            win,
            &headless,
            &platform,
            "edgeless.auto_complete.panel.square",
        );
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert!(view.edgeless.authoring.auto_complete_panel.is_none());
                assert_eq!(view.page().unwrap().local_commits(), commits);
                let (_, element) =
                    find_surface_element(view.page_snapshot().unwrap(), &connector_id).unwrap();
                let SurfaceElementKind::Connector(connector) = &element.kind else {
                    panic!("expected connector");
                };
                assert_eq!(connector.target.id, None);
                assert_eq!(connector.target.position, Some([500.0, 100.0]));
            })
        })
        .unwrap();
    }
}

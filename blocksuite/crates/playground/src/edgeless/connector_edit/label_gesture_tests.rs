use blocksuite_playground_doc::schema::{ConnectorEndpointSpec, SurfaceElementSpec};
use ui::{EntityInputHandler, MouseMoveEvent};

use super::*;

fn connector(view: &PlaygroundView, id: &str) -> SurfaceConnector {
    let (_, element) = find_surface_element(view.page_snapshot().unwrap(), id).unwrap();
    let SurfaceElementKind::Connector(connector) = &element.kind else {
        panic!("expected connector");
    };
    connector.clone()
}

#[test]
fn connector_label_double_click_projects_the_anchor_and_drag_updates_only_label_fields() {
    let (_, app, win, headless) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(100, |page| {
                    for (id, y, index) in
                        [("unlabeled-a", 70.0, "b0"), ("unlabeled-b", 110.0, "b1")]
                    {
                        page.add_surface_element(
                            "surf",
                            id,
                            index,
                            SurfaceElementSpec::Connector {
                                mode: 0,
                                seed: 82,
                                source: ConnectorEndpointSpec::point(480.0, y),
                                target: ConnectorEndpointSpec::point(1040.0, y),
                                text: None,
                                label_xywh: None,
                            },
                            100,
                        )?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    headless.request_frame();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            for (id, start, expected) in [
                ("unlabeled-a", (620.0, 70.0), 0.25),
                ("unlabeled-b", (900.0, 110.0), 0.75),
            ] {
                let click = pointer(view, window, start);
                view.on_edgeless_left_down(&press(click, 2), window, cx);
                view.on_edgeless_left_up(&release(click), window, cx);
                let opened = connector(view, id);
                assert!((opened.label_offset.distance - expected).abs() < 1e-8);
                assert_eq!(
                    opened.label_xywh,
                    Some([
                        f64::from(start.0) - 8.0,
                        f64::from(start.1) - 8.0,
                        16.0,
                        16.0
                    ])
                );
                view.replace_text_in_range(None, "Review", window, cx);
                view.edgeless_commit_inline_edit(window, cx);
                assert_eq!(connector(view, id).text.plain, "Review");
            }
        })
    })
    .unwrap();
    headless.request_frame();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            let before = connector(view, "unlabeled-a");
            let start = pointer(view, window, (620.0, 70.0));
            let end = pointer(view, window, (760.0, 96.0));
            view.on_edgeless_left_down(&press(start, 1), window, cx);
            assert!(matches!(
                view.edgeless.authoring.gesture,
                Some(EdgelessGesture::DragConnectorLabel(_))
            ));
            view.on_edgeless_pointer_move(
                &MouseMoveEvent {
                    position: end,
                    pressed_button: Some(ui::MouseButton::Left),
                    modifiers: Default::default(),
                },
                window,
                cx,
            );
            assert_eq!(connector(view, "unlabeled-a").label_xywh, before.label_xywh);
            view.on_edgeless_left_up(&release(end), window, cx);
            let after = connector(view, "unlabeled-a");
            assert_eq!((after.source, after.target), (before.source, before.target));
            assert!((after.label_offset.distance - 0.5).abs() < 1e-8);
            let actual = after.label_xywh.unwrap();
            assert_eq!(actual[2..], before.label_xywh.unwrap()[2..]);
            assert!((actual[0] + actual[2] * 0.5 - 760.0).abs() < 1e-8);
        })
    })
    .unwrap();
}

#[test]
fn connector_label_off_route_clicks_edit_and_drag_with_live_peer_dimensions() {
    use blocksuite_playground_doc::session::PageDocSession;
    let (_, app, win, headless) = start_edgeless_toolbar_view();
    let cases = [
        (
            "horizontal",
            (480.0, 70.0),
            (1040.0, 70.0),
            (0.0, 7.0),
            (112.0, 0.0),
        ),
        (
            "vertical",
            (1170.0, 90.0),
            (1170.0, 650.0),
            (15.0, 0.0),
            (0.0, 112.0),
        ),
    ];
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(100, |page| {
                    for (id, a, b, _, _) in cases {
                        page.add_surface_element(
                            "surf",
                            id,
                            "b0",
                            SurfaceElementSpec::Connector {
                                mode: 0,
                                seed: 82,
                                source: ConnectorEndpointSpec::point(a.0, a.1),
                                target: ConnectorEndpointSpec::point(b.0, b.1),
                                text: Some("Review".into()),
                                label_xywh: Some([
                                    (a.0 + b.0) / 2.0 - 40.0,
                                    (a.1 + b.1) / 2.0 - 15.0,
                                    80.0,
                                    30.0,
                                ]),
                            },
                            100,
                        )?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    for (axis, (id, a, b, off, along)) in cases.into_iter().enumerate() {
        for (n, sign) in [-1.0_f32, 1.0].into_iter().enumerate() {
            headless.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let before = connector(view, id);
                    let distance = before.label_offset.distance as f32;
                    let x = a.0 as f32 + (b.0 - a.0) as f32 * distance + sign * off.0;
                    let y = a.1 as f32 + (b.1 - a.1) as f32 * distance + sign * off.1;
                    let start = pointer(view, window, (x, y));
                    view.on_edgeless_left_down(&press(start, 2), window, cx);
                    view.on_edgeless_left_up(&release(start), window, cx);
                    assert_eq!(
                        view.edgeless
                            .authoring
                            .label_editor()
                            .unwrap()
                            .target
                            .item_id(),
                        id
                    );
                    view.edgeless_commit_inline_edit(window, cx);

                    view.on_edgeless_left_down(&press(start, 1), window, cx);
                    assert!(matches!(
                        view.edgeless.authoring.gesture,
                        Some(EdgelessGesture::DragConnectorLabel(_))
                    ));
                    let end = pointer(view, window, (x + along.0, y + along.1));
                    view.on_edgeless_pointer_move(
                        &MouseMoveEvent {
                            position: end,
                            pressed_button: Some(ui::MouseButton::Left),
                            modifiers: Default::default(),
                        },
                        window,
                        cx,
                    );
                    let page = view.page_mut().unwrap();
                    let mut peer =
                        PageDocSession::new(page.guid(), 33105 + (axis * 2 + n) as u64).unwrap();
                    peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                        .unwrap();
                    let [x, y, _, _] = before.label_xywh.unwrap();
                    let size = if n == 0 { [106.0, 36.0] } else { [164.0, 40.0] };
                    let text = format!("Peer review {n}");
                    let edit = peer
                        .structural_edit(200, |page| {
                            page.set_surface_element_field(
                                "surf",
                                id,
                                "text",
                                SessionValue::Text(vec![TextDeltaOp::Insert {
                                    insert: TextInsert::Text(text.clone()),
                                    format: None,
                                }]),
                                200,
                            )?;
                            page.update_connector_label_geometry(
                                "surf",
                                id,
                                [x, y, size[0], size[1]],
                                200,
                            )?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    page.apply_remote_update_v1(&edit.update).unwrap();
                    view.refresh_document();
                    view.on_edgeless_left_up(&release(end), window, cx);

                    let after = connector(view, id);
                    assert_eq!((after.source, after.target), (before.source, before.target));
                    assert!(
                        (after.label_offset.distance - before.label_offset.distance - 0.2).abs()
                            < 1e-6
                    );
                    assert_eq!(after.text.plain, text);
                    assert_eq!(after.label_xywh.unwrap()[2..], size);
                })
            })
            .unwrap();
        }
    }
}

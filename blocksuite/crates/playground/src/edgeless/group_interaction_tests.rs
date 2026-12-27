use super::{
    canvas_interaction_tests::{drag, pointer, press, release},
    edgeless_canvas_media_tests::{frame, save_evidence},
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};

#[test]
fn group_title_hover_select_and_frame_marquee_selection() {
    let (_, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            for (from, to, id, selected) in [
                ((1190., 410.), (1120., 465.), "frame-empty", true),
                ((1160., 75.), (1060., 110.), "frame-outer", false),
            ] {
                drag(v, w, cx, from, to);
                assert_eq!(
                    v.edgeless.authoring.selection.contains(id),
                    selected,
                    "{id}"
                );
            }
            v.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            assert!(v.edgeless_group_selection(cx));
        })
    })
    .unwrap();
    hw.request_frame();
    let (id, pos, top_edge) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let group = v.edgeless.authoring.single_selected().unwrap();
                let id = group.id.clone();
                let title_pill = group.title_pill_rect.unwrap();
                let group_rect = group.rect;
                // Group spatial rect must stay flush with the member bounding box (GROUP_PAD = 12)
                // while its title sits completely above the top edge by 4 px.
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for member_id in ["shape-a", "shape-b"] {
                    let m = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == member_id)
                        .unwrap();
                    min_x = min_x.min(m.rect.x);
                    min_y = min_y.min(m.rect.y);
                    max_x = max_x.max(m.rect.right());
                    max_y = max_y.max(m.rect.bottom());
                }
                assert!(
                    (group_rect.x - (min_x - 12.0)).abs() < 0.01
                        && (group_rect.y - (min_y - 12.0)).abs() < 0.01
                        && (group_rect.right() - (max_x + 12.0)).abs() < 0.01
                        && (group_rect.bottom() - (max_y + 12.0)).abs() < 0.01,
                    "group rect {group_rect:?} should equal member bounds padded by 12 px"
                );
                assert!(
                    title_pill.bottom() <= group_rect.y - 4.0 + 0.01,
                    "group title {title_pill:?} must sit >= 4 px above group top {}",
                    group_rect.y
                );
                let pos = pointer(v, w, title_pill.center());
                let top_edge = pointer(v, w, (group_rect.center().0, group_rect.y));
                v.edgeless_set_selection([], cx);
                (id, pos, top_edge)
            })
        })
        .unwrap();
    let edge_pixels = || {
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                let image = w.render_to_image().unwrap();
                image::imageops::crop_imm(
                    &image,
                    f32::from(top_edge.x) as u32 - 10,
                    f32::from(top_edge.y) as u32 - 6,
                    20,
                    12,
                )
                .to_image()
            })
        })
        .unwrap()
    };
    let idle = edge_pixels();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_pointer_move(
                &ui::MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Default::default(),
                },
                w,
                cx,
            );
            assert_eq!(v.edgeless.authoring.hovered_item.as_ref(), Some(&id));
        })
    })
    .unwrap();
    assert_ne!(idle, edge_pixels());
    save_evidence(&app, win, "r30-group-hover.png");
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.on_edgeless_left_down(&press(pos, 1), w, cx);
            v.on_edgeless_left_up(&release(pos), w, cx);
            assert_eq!(v.edgeless.authoring.selection.first(), Some(&id));
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    save_evidence(&app, win, "r30-group-selected.png");
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_theme(blocksuite_editor::PlaygroundTheme::Dark, cx)
        })
        .unwrap();
    });
    frame(&app, win, &hw);
    save_evidence(&app, win, "r30-group-selected-dark.png");
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_set_selection([], cx);
            v.on_edgeless_pointer_move(
                &ui::MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Default::default(),
                },
                w,
                cx,
            );
            assert_eq!(v.edgeless.authoring.hovered_item.as_ref(), Some(&id));
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    save_evidence(&app, win, "r30-group-hover-dark.png");
}

#[test]
fn group_title_zoom_invariance_truncation_visibility_and_toolbar_avoidance() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    use y_octo::{Any, SessionValue};

    let (_, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |doc| {
                let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
                page.add_surface_element(
                    "surf",
                    "shape-narrow",
                    "z1",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[480,320,96,72]".into(),
                        seed: 91,
                        filled: true,
                        text: Some("Item".into()),
                    },
                    900,
                )
                .unwrap();
                page.add_surface_element(
                    "surf",
                    "group-narrow",
                    "z2",
                    SurfaceElementSpec::Group {
                        seed: 92,
                        title: "Very long narrow group title for zoom truncation check".into(),
                        children: vec!["shape-narrow".into()],
                    },
                    901,
                )
                .unwrap();
                page.add_surface_element(
                    "surf",
                    "shape-multiline",
                    "z3",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[640,320,260,72]".into(),
                        seed: 93,
                        filled: true,
                        text: Some("Multi".into()),
                    },
                    902,
                )
                .unwrap();
                page.add_surface_element(
                    "surf",
                    "group-multiline",
                    "z4",
                    SurfaceElementSpec::Group {
                        seed: 94,
                        title: "  Alpha\nBeta\r\n\nGamma  ".into(),
                        children: vec!["shape-multiline".into()],
                    },
                    903,
                )
                .unwrap();
            });
        })
    })
    .unwrap();
    frame(&app, win, &hw);

    let mut baseline_screen_h = None;
    for (zoom, tag) in [(0.5_f32, "z50"), (1.0, "z100"), (2.0, "z200")] {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_theme(blocksuite_editor::PlaygroundTheme::Light, cx);
                let vp = w.viewport_size();
                let pan_x = 528.0 - f32::from(vp.width) / (2.0 * zoom);
                let pan_y = 356.0 - f32::from(vp.height) / (2.0 * zoom);
                v.set_edgeless_camera(pan_x, pan_y, zoom, cx);
                v.edgeless_set_selection(["group-narrow".into()], cx);
            })
        })
        .unwrap();
        frame(&app, win, &hw);

        let title_click = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    let group = v.edgeless.authoring.single_selected().unwrap();
                    assert_eq!(group.id, "group-narrow");
                    let rect = group.rect;
                    let pill = group
                        .title_pill_rect
                        .expect("unlocked group must have title_pill_rect");
                    assert!(
                        pill.w <= rect.w + 0.01,
                        "{tag}: title width {} exceeds group width {}",
                        pill.w,
                        rect.w
                    );
                    if (zoom - 1.0).abs() < 1e-3 {
                        assert!(
                            (pill.w - rect.w).abs() < 0.01,
                            "{tag}: long narrow group title must clamp exactly to group width {} at 1x, got {}",
                            rect.w,
                            pill.w
                        );
                    }
                    let gap = rect.y - pill.bottom();
                    assert!(
                        (gap - 4.0 / zoom).abs() < 0.05,
                        "{tag}: world gap {gap} != {}",
                        4.0 / zoom
                    );
                    let screen_h = pill.h * zoom;
                    let expected_h = *baseline_screen_h.get_or_insert(screen_h);
                    assert!(
                        (screen_h - expected_h).abs() < 0.5,
                        "{tag}: screen height {screen_h} drifted from {expected_h}"
                    );
                    let tl = pointer(v, w, (pill.x, pill.y));
                    let br = pointer(v, w, (pill.right(), pill.bottom()));
                    let tb = w
                        .frame_snapshot()
                        .elements
                        .get("chrome.edgeless_element_toolbar")
                        .expect("element toolbar must be visible for selected group");
                    let overlap_x = tb.bounds.x < f32::from(br.x)
                        && tb.bounds.x + tb.bounds.width > f32::from(tl.x);
                    let overlap_y = tb.bounds.y < f32::from(br.y)
                        && tb.bounds.y + tb.bounds.height > f32::from(tl.y);
                    assert!(
                        !(overlap_x && overlap_y),
                        "{tag}: toolbar {:?} overlaps group title ({tl:?}..{br:?})",
                        tb.bounds
                    );
                    pointer(v, w, pill.center())
                })
            })
            .unwrap();
        save_evidence(&app, win, &format!("w18f-group-{tag}-light.png"));

        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_theme(blocksuite_editor::PlaygroundTheme::Dark, cx);
            })
        })
        .unwrap();
        frame(&app, win, &hw);
        save_evidence(&app, win, &format!("w18f-group-{tag}-dark.png"));

        // Clicking the zoomed title rect from idle selects the group.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_theme(blocksuite_editor::PlaygroundTheme::Light, cx);
                v.edgeless_set_selection([], cx);
                v.on_edgeless_left_down(&press(title_click, 1), w, cx);
                v.on_edgeless_left_up(&release(title_click), w, cx);
                assert_eq!(
                    v.edgeless.authoring.selection.first().map(String::as_str),
                    Some("group-narrow"),
                    "{tag}: clicking title_pill center must select group-narrow"
                );
            })
        })
        .unwrap();
    }

    // After initial fit and returning to exact 1x camera, a multiline group title with `\n` /
    // `\r\n\n` must normalize once and keep single-line height (`baseline_screen_h`) at `4 px`
    // above the group top edge without overflowing its wide group width.
    let expected_single_line_h = baseline_screen_h.expect("baseline single-line title height");
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let vp = w.viewport_size();
            v.set_edgeless_camera(
                770.0 - f32::from(vp.width) * 0.5,
                356.0 - f32::from(vp.height) * 0.5,
                1.0,
                cx,
            );
            v.edgeless_set_selection(["group-multiline".into()], cx);
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let group = v.edgeless.authoring.single_selected().unwrap();
            assert_eq!(group.id, "group-multiline");
            let pill = group
                .title_pill_rect
                .expect("multiline group must have title_pill_rect");
            assert!(
                (pill.h - expected_single_line_h).abs() < 0.5,
                "multiline group title must stay single-line at 1x (got {}, expected {})",
                pill.h,
                expected_single_line_h
            );
            assert!(
                pill.w < group.rect.w,
                "normalized multiline title width {} must fit inside wide group {}",
                pill.w,
                group.rect.w
            );
            let gap = group.rect.y - pill.bottom();
            assert!(
                (gap - 4.0).abs() < 0.05,
                "multiline group title 1x gap {gap} != 4.0"
            );
        })
    })
    .unwrap();

    // Idle hides the title; selecting a child shows it (`element-renderer.ts:34-40`).
    let title_box = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let vp = w.viewport_size();
                v.set_edgeless_camera(
                    528.0 - f32::from(vp.width) * 0.5,
                    356.0 - f32::from(vp.height) * 0.5,
                    1.0,
                    cx,
                );
                v.edgeless_set_selection(["group-narrow".into()], cx);
            })
        })
        .unwrap();
    let _ = title_box;
    frame(&app, win, &hw);
    let (crop_x, crop_y, crop_w, crop_h) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let pill = v
                    .edgeless
                    .authoring
                    .single_selected()
                    .unwrap()
                    .title_pill_rect
                    .unwrap();
                let tl = pointer(v, w, (pill.x, pill.y));
                let br = pointer(v, w, (pill.right(), pill.bottom()));
                (
                    f32::from(tl.x).floor().max(0.0) as u32,
                    f32::from(tl.y).floor().max(0.0) as u32,
                    (f32::from(br.x) - f32::from(tl.x)).ceil().max(4.0) as u32,
                    (f32::from(br.y) - f32::from(tl.y)).ceil().max(4.0) as u32,
                )
            })
        })
        .unwrap();
    let capture_title = || {
        frame(&app, win, &hw);
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                let image = w.render_to_image().unwrap();
                image::imageops::crop_imm(&image, crop_x, crop_y, crop_w, crop_h).to_image()
            })
        })
        .unwrap()
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection([], cx);
            v.edgeless.authoring.hovered_item = None;
        })
    })
    .unwrap();
    let idle_pixels = capture_title();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["shape-narrow".into()], cx);
        })
    })
    .unwrap();
    let child_selected_pixels = capture_title();
    assert_ne!(
        idle_pixels, child_selected_pixels,
        "selecting a child of a group must reveal the group title"
    );

    // Locking a group hides its title (`group.ts:108-110`).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_document(cx, |doc| {
                let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
                page.set_surface_element_field(
                    "surf",
                    "group-narrow",
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    904,
                )
                .unwrap();
            });
            v.edgeless_set_selection(["group-narrow".into()], cx);
        })
    })
    .unwrap();
    frame(&app, win, &hw);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let group = v.edgeless.authoring.single_selected().unwrap();
            assert!(
                group.title_pill_rect.is_none(),
                "locked group must hide its title pill"
            );
        })
    })
    .unwrap();
}

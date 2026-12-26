use super::{
    canvas_interaction_tests::{drag, pointer, press, release},
    edgeless_canvas_media_tests::{frame, save_evidence},
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};

#[test]
fn group_title_and_intersecting_empty_frame_select_without_capturing_filled_frames() {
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

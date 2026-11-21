//! The Edgeless element toolbar `More` menu scrolls its rows inside the free room of the
//! window, above `chrome.edgeless_toolbar`, and a scrolled row still runs its action.

use super::edgeless_toolbar_tests::{
    start_edgeless_toolbar_view, start_edgeless_toolbar_view_sized,
};

#[test]
fn more_menu_wheel_scrolls_the_last_row_into_view_and_deletes_with_it() {
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::{point, px};
    use y_octo::{Any, SessionValue};

    use super::{
        EdgelessElementAction, ElementSubMenu,
        edgeless_canvas_media_tests::{click, frame},
    };

    const MENU: &str = "chrome.edgeless_element_toolbar.more_menu";
    const DELETE: &str = "chrome.edgeless_element_toolbar.more.delete";
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let commit = view
                .page_mut()
                .unwrap()
                .structural_edit(300, |page| {
                    page.add_block(
                        "card-linked",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: "doc:other".into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some("surf"),
                        None,
                        300,
                    )?;
                    page.set_block_prop(
                        "card-linked",
                        "prop:xywh",
                        SessionValue::Any(Any::String("[400,330,300,140]".into())),
                        300,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            view.did_edgeless_doc_commit(commit, cx);
            view.edgeless_set_selection(["card-linked".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();

    let snap = frame(&app, win, &hw);
    let menu = snap.elements[MENU].bounds;
    let delete = snap.elements[DELETE].bounds;
    assert!(
        delete.y + delete.height > menu.y + menu.height,
        "the menu must need scrolling (menu={menu:?}, delete={delete:?})"
    );
    let center = point(
        px(menu.x + menu.width * 0.5),
        px(menu.y + menu.height * 0.5),
    );
    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: center,
        ..Default::default()
    }));
    frame(&app, win, &hw);
    for _ in 0..4 {
        hw.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position: point(
                px(menu.x + menu.width * 0.5),
                px(menu.y + menu.height * 0.5),
            ),
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-260.0))),
            ..Default::default()
        }));
        frame(&app, win, &hw);
    }
    let snap = frame(&app, win, &hw);
    let menu = snap.elements[MENU].bounds;
    let delete = snap.elements[DELETE].bounds;
    assert!(
        delete.y >= menu.y - 0.5 && delete.y + delete.height <= menu.y + menu.height + 0.5,
        "Delete must scroll into the menu (menu={menu:?}, delete={delete:?})"
    );
    click(&app, win, &hw, &platform, DELETE);
    let removed = app
        .update(|cx| {
            win.update(cx, |view, _, _| {
                view.page_snapshot().unwrap().block("card-linked").is_none()
            })
        })
        .unwrap();
    assert!(removed);
}

#[test]
fn more_menu_in_a_short_window_stays_above_the_creation_toolbar() {
    use ui::{point, px};

    use super::{
        EdgelessElementAction, ElementSubMenu,
        edgeless_canvas_media_tests::{click, frame},
    };

    const MENU: &str = "chrome.edgeless_element_toolbar.more_menu";
    const DELETE: &str = "chrome.edgeless_element_toolbar.more.delete";
    let (platform, app, win, hw) = start_edgeless_toolbar_view_sized(640, 320);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.edgeless_set_selection(["shape-a".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();
    let snap = frame(&app, win, &hw);
    let menu = snap.elements[MENU].bounds;
    for _ in 0..6 {
        hw.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position: point(
                px(menu.x + menu.width * 0.5),
                px(menu.y + menu.height * 0.5),
            ),
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-260.0))),
            ..Default::default()
        }));
        frame(&app, win, &hw);
    }
    let snap = frame(&app, win, &hw);
    let menu = snap.elements[MENU].bounds;
    let bar = snap.elements["chrome.edgeless_toolbar"].bounds;
    let delete = snap.elements[DELETE].bounds;
    let apart = menu.y + menu.height <= bar.y
        || menu.y >= bar.y + bar.height
        || menu.x + menu.width <= bar.x
        || menu.x >= bar.x + bar.width;
    assert!(apart, "menu={menu:?} covers bar={bar:?}");
    assert!(
        delete.y >= menu.y - 0.5 && delete.y + delete.height <= menu.y + menu.height + 0.5,
        "Delete must scroll into the menu (menu={menu:?}, delete={delete:?})"
    );
    click(&app, win, &hw, &platform, DELETE);
    let removed = app
        .update(|cx| {
            win.update(cx, |view, _, _| {
                super::find_surface_element(view.page_snapshot().unwrap(), "shape-a").is_none()
            })
        })
        .unwrap();
    assert!(removed);
}

#[test]
fn desktop_edgeless_toolbar_clears_bottom_bars_and_more_menu_stays_unclipped() {
    use super::edgeless_canvas_media_tests::{click, frame};

    const TB: &str = "chrome.edgeless_element_toolbar";
    const MORE_BTN: &str = "chrome.edgeless_element_toolbar.more";
    const MAIN_BAR: &str = "chrome.edgeless_toolbar";
    const ZOOM_BAR: &str = "chrome.edgeless_zoom";
    const MENU: &str = "chrome.edgeless_element_toolbar.more_menu";
    const DELETE: &str = "chrome.edgeless_element_toolbar.more.delete";

    let overlaps = |a: ui::harness::SnapshotRect, b: ui::harness::SnapshotRect| {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    };

    let (platform, app, win, hw) = start_edgeless_toolbar_view_sized(1280, 900);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            view.edgeless_set_selection(["shape-a".into()], cx);
        })
    })
    .unwrap();
    frame(&app, win, &hw);

    // Click the real More trigger button to open the menu.
    click(&app, win, &hw, &platform, MORE_BTN);
    let snap = frame(&app, win, &hw);
    let tb = snap.elements[TB].bounds;
    let more_btn = snap.elements[MORE_BTN].bounds;
    let main_bar = snap.elements[MAIN_BAR].bounds;
    let zoom_bar = snap.elements[ZOOM_BAR].bounds;
    let menu = snap.elements[MENU].bounds;
    let delete = snap.elements[DELETE].bounds;

    assert!(
        tb.y + tb.height <= main_bar.y && tb.y + tb.height <= zoom_bar.y,
        "toolbar {tb:?} must clear bottom bars {main_bar:?} and {zoom_bar:?}"
    );
    assert!(
        !overlaps(menu, tb) && !overlaps(menu, more_btn),
        "More menu {menu:?} must not cover toolbar {tb:?} or trigger {more_btn:?}"
    );
    assert!(
        !overlaps(menu, main_bar) && !overlaps(menu, zoom_bar),
        "More menu {menu:?} must not overlap {main_bar:?} or {zoom_bar:?}"
    );
    assert!(
        menu.y >= 0.0 && menu.y + menu.height <= main_bar.y,
        "More menu {menu:?} must stay inside viewport above {main_bar:?}"
    );
    assert!(
        delete.y >= menu.y - 0.5 && delete.y + delete.height <= menu.y + menu.height + 0.5,
        "Delete {delete:?} must be completely visible inside desktop More menu {menu:?}"
    );

    // Clicking the unobstructed More trigger button a second time closes the menu.
    click(&app, win, &hw, &platform, MORE_BTN);
    let snap = frame(&app, win, &hw);
    assert!(
        !snap.elements.contains_key(MENU),
        "second click on More trigger must close More menu"
    );
}

#[test]
fn mid_viewport_more_menu_frees_non_overlapping_creation_bar_and_scrolls_when_overlapping() {
    use ui::{point, px};

    use super::{
        EdgelessElementAction, ElementSubMenu,
        edgeless_canvas_media_tests::{click, frame},
    };

    const TB: &str = "chrome.edgeless_element_toolbar";
    const MAIN_BAR: &str = "chrome.edgeless_toolbar";
    const MENU: &str = "chrome.edgeless_element_toolbar.more_menu";
    const DELETE: &str = "chrome.edgeless_element_toolbar.more.delete";

    // 1. Mid-viewport 1280x800 horizontally clear of creation_bar: frees 58 px bottom room so
    //    the full menu fits cleanly below the toolbar without covering it and Delete stays visible.
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(1280, 800);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.set_edgeless_camera(-340.0, -220.0, 1.0, cx);
            view.edgeless_set_selection(["shape-a".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();
    let snap = frame(&app, win, &hw);
    let tb = snap.elements[TB].bounds;
    let main_bar = snap.elements[MAIN_BAR].bounds;
    let menu = snap.elements[MENU].bounds;
    let delete = snap.elements[DELETE].bounds;
    assert!(
        menu.x >= main_bar.x + main_bar.width + 8.0 || menu.x + menu.width <= main_bar.x - 8.0,
        "test setup must clear creation_bar horizontally (menu={menu:?}, main_bar={main_bar:?})"
    );
    assert!(
        menu.y >= tb.y + tb.height - 0.5,
        "More menu clear of creation_bar must sit below toolbar without covering it (tb={tb:?}, menu={menu:?})"
    );
    assert!(
        menu.y + menu.height > main_bar.y && menu.y + menu.height <= 800.0 - 10.0 + 0.5,
        "More menu clear of creation_bar must use the freed bottom viewport room (menu={menu:?}, main_bar={main_bar:?})"
    );
    assert!(
        delete.y >= menu.y - 0.5 && delete.y + delete.height <= menu.y + menu.height + 0.5,
        "Delete {delete:?} must be fully visible without scrolling inside {menu:?}"
    );

    // 2. Mid-viewport 1280x800 horizontally overlapping creation_bar: stays on one side of the
    //    toolbar without covering it, stays above creation_bar, and wheel-scrolls to click Delete.
    let (platform2, app2, win2, hw2) = start_edgeless_toolbar_view_sized(1280, 800);
    app2.update(|cx| {
        win2.update(cx, |view, _, cx| {
            view.set_edgeless_camera(110.0, -290.0, 1.0, cx);
            view.edgeless_set_selection(["shape-a".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();
    let snap2 = frame(&app2, win2, &hw2);
    let tb2 = snap2.elements[TB].bounds;
    let main_bar2 = snap2.elements[MAIN_BAR].bounds;
    let menu2 = snap2.elements[MENU].bounds;
    assert!(
        menu2.x < main_bar2.x + main_bar2.width + 8.0 && menu2.x + menu2.width > main_bar2.x - 8.0,
        "test setup must horizontally overlap creation_bar (menu={menu2:?}, main_bar={main_bar2:?})"
    );
    assert!(
        menu2.y >= tb2.y + tb2.height - 0.5 || menu2.y + menu2.height <= tb2.y + 0.5,
        "overlapping More menu must clear toolbar row (tb={tb2:?}, menu={menu2:?})"
    );
    assert!(
        menu2.y + menu2.height <= main_bar2.y,
        "overlapping More menu must stay above creation_bar (menu={menu2:?}, main_bar={main_bar2:?})"
    );
    for _ in 0..4 {
        hw2.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position: point(
                px(menu2.x + menu2.width * 0.5),
                px(menu2.y + menu2.height * 0.5),
            ),
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-260.0))),
            ..Default::default()
        }));
        frame(&app2, win2, &hw2);
    }
    let snap2 = frame(&app2, win2, &hw2);
    let menu2 = snap2.elements[MENU].bounds;
    let delete2 = snap2.elements[DELETE].bounds;
    assert!(
        delete2.y >= menu2.y - 0.5 && delete2.y + delete2.height <= menu2.y + menu2.height + 0.5,
        "Delete must scroll into view when overlapping creation_bar (menu={menu2:?}, delete={delete2:?})"
    );
    click(&app2, win2, &hw2, &platform2, DELETE);
    let removed = app2
        .update(|cx| {
            win2.update(cx, |view, _, _| {
                super::find_surface_element(view.page_snapshot().unwrap(), "shape-a").is_none()
            })
        })
        .unwrap();
    assert!(removed, "clicking scrolled Delete must remove the shape");
}

#[test]
fn more_menu_delete_icons_turn_error_red_on_hover() {
    use blocksuite_editor::overlays::OverlayEvent;
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::{AppContext as _, point, px};

    use super::{EdgelessElementAction, ElementSubMenu, edgeless_canvas_media_tests::frame};

    const DELETE: &str = "chrome.edgeless_element_toolbar.more.delete";

    let count_red_pixels = |img: &image::RgbaImage, x0: f32, y0: f32, w: f32, h: f32| -> usize {
        let min_x = (x0.floor().max(0.0) as u32).min(img.width());
        let max_x = ((x0 + w).ceil().max(0.0) as u32).min(img.width());
        let min_y = (y0.floor().max(0.0) as u32).min(img.height());
        let max_y = ((y0 + h).ceil().max(0.0) as u32).min(img.height());
        let mut count = 0usize;
        for y in min_y..max_y {
            for x in min_x..max_x {
                let p = img.get_pixel(x, y).0;
                if p[3] > 200
                    && p[0] > 180
                    && p[0].saturating_sub(p[1]) > 60
                    && p[0].saturating_sub(p[2]) > 60
                {
                    count += 1;
                }
            }
        }
        count
    };

    // 1. Edgeless More menu Delete row icon turns error-red on hover.
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(1280, 900);
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            view.edgeless_set_selection(["shape-a".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                cx,
            );
        })
    })
    .unwrap();
    let snap = frame(&app, win, &hw);
    let delete = snap.elements[DELETE].bounds;
    hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(
            px(delete.x + delete.width * 0.5),
            px(delete.y + delete.height * 0.5),
        ),
        ..Default::default()
    }));
    let _ = frame(&app, win, &hw);
    let hover_img = app
        .update(|cx| win.update(cx, |_, w, _| w.render_to_image().unwrap()))
        .unwrap();
    let edgeless_icon_red = count_red_pixels(
        &hover_img,
        delete.x + 8.0,
        delete.y + 4.0,
        18.0,
        delete.height - 8.0,
    );

    // 2. Page code_more_menu Delete row icon turns error-red on hover.
    let platform3 = ui::HeadlessPlatform::new(1024, 700, 1.0);
    let app3 = ui::Application::with_platform(platform3.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let mut doc3 = crate::DocState::new("code-hover-room", 77).unwrap();
    doc3.workspace.create_page("page-1", "Code", 1).unwrap();
    {
        let page = doc3.workspace.page_mut("page-1").unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Code".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "code-1",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
    }
    let win3 = app3
        .update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut view = crate::PlaygroundView::with_options(
                        crate::PlaygroundOptions {
                            theme: blocksuite_editor::theme::PlaygroundTheme::Light,
                            mode: crate::PlaygroundMode::Page,
                            ..Default::default()
                        },
                        cx,
                    );
                    view.set_document(doc3, cx);
                    view
                })
            })
        })
        .unwrap();
    let hw3 = platform3.windows().into_iter().next().unwrap();
    hw3.request_frame();
    let _ = frame(&app3, win3, &hw3);
    app3.update(|cx| {
        win3.update(cx, |view, window, cx| {
            view.dispatch_overlay(
                OverlayEvent::ToggleCodeMoreMenu("code-1".into()),
                window,
                cx,
            );
        })
    })
    .unwrap();
    platform3
        .scheduler()
        .advance_clock(std::time::Duration::from_millis(300));
    let _ = frame(&app3, win3, &hw3);
    let snap3 = frame(&app3, win3, &hw3);
    let code_del = snap3.elements["overlay.code_more_menu.delete"].bounds;
    hw3.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
        position: point(
            px(code_del.x + code_del.width * 0.5),
            px(code_del.y + code_del.height * 0.5),
        ),
        ..Default::default()
    }));
    let _ = frame(&app3, win3, &hw3);
    let code_img = app3
        .update(|cx| win3.update(cx, |_, w, _| w.render_to_image().unwrap()))
        .unwrap();
    let code_icon_red = count_red_pixels(
        &code_img,
        code_del.x + 8.0,
        code_del.y + 4.0,
        16.0,
        code_del.height - 8.0,
    );

    assert!(
        edgeless_icon_red >= 20,
        "Edgeless More Delete icon must turn error-red on hover, got {edgeless_icon_red} red pixels (delete={delete:?})"
    );
    assert!(
        code_icon_red >= 15,
        "Code More Delete icon must turn error-red on hover, got {code_icon_red} red pixels (delete={code_del:?})"
    );
}

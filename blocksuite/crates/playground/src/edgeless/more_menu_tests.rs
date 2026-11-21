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

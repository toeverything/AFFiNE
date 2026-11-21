//! Phone Edgeless floating `Element Toolbar` regression tests: readonly gating, 390×844 bottom
//! clearance, >= 44 pt touch targets, soft keyboard avoidance, and 1-step undo lock/unlock.

use ui::audit_frame_snapshot;

use crate::block_flow::FormFactor;

use super::{
    EdgelessElementAction, ElementSubMenu,
    edgeless_toolbar_tests::start_edgeless_toolbar_view_sized,
};

const BAR: &str = "chrome.edgeless_element_toolbar";
const ZOOM: &str = "chrome.edgeless_zoom";
const CREATION: &str = "chrome.edgeless_toolbar";

#[test]
fn phone_edgeless_element_toolbar_clears_bottom_bars_and_popovers() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(390, 844);

    for (readonly, item_id, pan_x) in [
        (true, "note-main", -20.0),
        (true, "shape-a", 340.0),
        (false, "note-main", -20.0),
        (false, "shape-a", 340.0),
    ] {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_form_factor(FormFactor::Phone, w, cx);
                v.set_edgeless_readonly(readonly, w, cx);
                v.set_edgeless_camera(pan_x, -40.0, 1.0, cx);
                v.edgeless_set_selection([item_id.to_string()], cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        if readonly {
            assert!(
                !snap.elements.contains_key(BAR),
                "readonly Phone Edgeless must not mount {BAR} for `{item_id}`"
            );
            continue;
        }
        assert!(
            audit_frame_snapshot(&snap).is_empty(),
            "Phone Edgeless `{item_id}` audit violations: {:?}",
            audit_frame_snapshot(&snap)
        );
        let bar = snap
            .elements
            .get(BAR)
            .unwrap_or_else(|| panic!("editable Phone Edgeless must mount {BAR} for `{item_id}`"))
            .bounds;
        assert!(
            bar.x >= 0.0 && bar.x + bar.width <= 390.0,
            "Phone {BAR} must fit within 390px width for `{item_id}`: {bar:?}"
        );
        assert!(
            bar.height >= 44.0,
            "Phone {BAR} must use >= 44pt touch height for `{item_id}`: {bar:?}"
        );
        let more_btn = snap
            .elements
            .get("chrome.edgeless_element_toolbar.more")
            .expect("Phone toolbar must expose More trigger")
            .bounds;
        assert!(
            more_btn.width >= 44.0 && more_btn.height >= 44.0,
            "Phone More trigger must be >= 44x44pt: {more_btn:?}"
        );
        let zoom = snap.elements[ZOOM].bounds;
        let creation = snap.elements[CREATION].bounds;
        assert!(
            bar.y + bar.height <= zoom.y && bar.y + bar.height <= creation.y,
            "Phone {BAR} ({bar:?}) must stay above zoom ({zoom:?}) and creation ({creation:?})"
        );
    }

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_readonly(false, w, cx);
            v.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
            v.edgeless_set_selection(["note-main".to_string()], cx);
        })
    })
    .unwrap();
    for (menu, expected_key) in [
        (
            ElementSubMenu::NoteStyle,
            "chrome.edgeless_element_toolbar.note_style",
        ),
        (
            ElementSubMenu::More,
            "chrome.edgeless_element_toolbar.more_menu",
        ),
    ] {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::ToggleSubMenu(menu), cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            audit_frame_snapshot(&snap).is_empty(),
            "Phone popover {menu:?} audit violations: {:?}",
            audit_frame_snapshot(&snap)
        );
        let pop = snap
            .elements
            .get(expected_key)
            .unwrap_or_else(|| panic!("missing popover `{expected_key}`"))
            .bounds;
        let zoom = snap.elements[ZOOM].bounds;
        let creation = snap.elements[CREATION].bounds;
        assert!(
            pop.x >= 0.0 && pop.x + pop.width <= 390.0,
            "Phone popover `{expected_key}` ({pop:?}) must fit within 390px"
        );
        let zoom_overlaps = pop.x < zoom.x + zoom.width
            && pop.x + pop.width > zoom.x
            && pop.y < zoom.y + zoom.height
            && pop.y + pop.height > zoom.y;
        assert!(
            !zoom_overlaps && pop.y + pop.height <= creation.y,
            "Phone popover `{expected_key}` ({pop:?}) must not overlap zoom ({zoom:?}) or creation ({creation:?})"
        );
        if menu == ElementSubMenu::More {
            let copy_row = snap
                .elements
                .get("chrome.edgeless_element_toolbar.more.copy")
                .expect("More menu must include copy row")
                .bounds;
            assert!(
                copy_row.height >= 44.0,
                "Phone More menu rows must be >= 44pt tall: {copy_row:?}"
            );
            for key in [
                "chrome.edgeless_element_toolbar.more.copy",
                "chrome.edgeless_element_toolbar.more.duplicate",
                "chrome.edgeless_element_toolbar.more.delete",
            ] {
                let el = snap
                    .elements
                    .get(key)
                    .unwrap_or_else(|| panic!("Phone More menu must include `{key}`"));
                let text = el.text.as_deref().unwrap_or("");
                assert!(
                    !text.contains("⌘") && !text.contains("Ctrl+"),
                    "Phone More menu row `{key}` must not render desktop shortcuts: {text:?}"
                );
            }
        }
    }
}

#[test]
fn phone_edgeless_element_toolbar_stays_above_keyboard() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(390, 844);

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_form_factor(FormFactor::Phone, w, cx);
            v.set_edgeless_readonly(false, w, cx);
            v.set_host_ime_bottom(320.0);
            v.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
            v.edgeless_set_selection(["note-main".to_string()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let bar = snap
        .elements
        .get(BAR)
        .expect("Phone element toolbar must stay mounted when keyboard is visible")
        .bounds;
    assert!(
        bar.y + bar.height <= 844.0 - 320.0,
        "Phone {BAR} ({bar:?}) must stay above 320px keyboard"
    );
}

#[test]
fn phone_edgeless_element_toolbar_clips_ime_to_embedded_canvas_overlap() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(390, 844);

    // Embedded canvas shrunk to sit above the 328px keyboard (origin.y=52, h=464 -> bottom=516).
    // Note is positioned in the lower half of the 464px canvas (y ~ 260..340).
    // Without clipping IME to `canvas_bottom_overlap`, `ime_top` double-subtracts 328 from 464
    // (136px) and forces the element toolbar into the top 136px band.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.hide_chrome = true;
            v.set_form_factor(FormFactor::Phone, w, cx);
            v.set_edgeless_readonly(false, w, cx);
            v.set_embedded_rect(0.0, 52.0, 390.0, 464.0);
            v.set_host_ime_bottom(328.0);
            v.set_edgeless_camera(-20.0, -240.0, 1.0, cx);
            v.edgeless_set_selection(["note-main".to_string()], cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let bar = snap
        .elements
        .get(BAR)
        .expect("Phone element toolbar must stay mounted on embedded canvas above keyboard")
        .bounds;
    assert!(
        bar.y > 140.0 && bar.y + bar.height <= 464.0,
        "Phone {BAR} ({bar:?}) must not double-subtract IME when canvas already sits above keyboard"
    );
}

#[test]
fn phone_edgeless_element_toolbar_lock_undoes_in_one_step() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view_sized(390, 844);

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_form_factor(FormFactor::Phone, w, cx);
            v.set_edgeless_readonly(false, w, cx);
            v.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
            v.edgeless_set_selection(["note-main".to_string()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleLock, cx);
        })
    })
    .unwrap();
    hw.request_frame();
    let locked_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let unlock = locked_snap
        .elements
        .get("chrome.edgeless_element_toolbar.unlock")
        .expect("locking note-main on Phone must switch toolbar to unlock control")
        .bounds;
    assert!(
        unlock.height >= 44.0,
        "Phone unlock control must be >= 44pt tall: {unlock:?}"
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(v.history(false, w, cx).is_ok());
        })
    })
    .unwrap();
    hw.request_frame();
    let undone_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        !undone_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.unlock"),
        "1-step Undo must unlock note-main on Phone"
    );
}

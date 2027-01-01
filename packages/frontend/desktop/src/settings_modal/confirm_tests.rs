//! Viewport coverage and edge dimming of the confirmation dialogs in Settings.

#![cfg(not(target_arch = "wasm32"))]

use super::{
    MODAL_ID, Page,
    backup_tests::{choose_row_action, session_with_archived_workspace},
    tests::Session,
};

#[test]
fn settings_confirmations_cover_the_window_and_darken_the_dialog_edge() {
    let frame = |app: &Session| app.shell(|_, window, _| window.frame_snapshot().clone());
    let cases: [(_, _, fn(&Session), _); 2] = [
        (
            "backup",
            Page::Backup,
            |app| choose_row_action(app, "delete"),
            "desktop.settings.backup.delete_confirm",
        ),
        (
            "workspace",
            Page::Preference,
            |app| {
                app.scroll_page(-400.0);
                app.click("desktop.settings.preference.delete_workspace");
            },
            "desktop.settings.delete_workspace_confirm",
        ),
    ];
    for (label, page, open, dialog) in cases {
        let app = session_with_archived_workspace();
        app.click(page.id());
        app.run_until_parked();
        let modal = frame(&app).elements[MODAL_ID].bounds;
        // Sample the border and its shadow halfway down the start edge.
        let y = (modal.y + modal.height / 2.0) as u32;
        let edge = [(modal.x as u32, y), (modal.x as u32 - 4, y)];
        let luma = |app: &Session| {
            app.shell(|_, window, _| {
                let image = window.render_to_image().expect("offscreen render");
                edge.map(|(x, y)| {
                    let [r, g, b, _] = image.get_pixel(x, y).0;
                    u32::from(r) + u32::from(g) + u32::from(b)
                })
            })
        };
        let before = luma(&app);
        open(&app);
        app.run_until_parked();
        let snap = frame(&app);
        let card = &snap.elements[dialog];
        let window = snap.elements["desktop.shell.root"].bounds;
        for (x, y) in [
            (window.x + 1.0, window.y + 1.0),
            (window.right() - 1.0, window.bottom() - 1.0),
        ] {
            assert!(
                card.content_mask.contains_point(x, y),
                "{label}: the confirmation mask {:?} must cover the window",
                card.content_mask
            );
        }
        let after = luma(&app);
        for (point, (before, after)) in ["border", "shadow"]
            .iter()
            .zip(before.into_iter().zip(after))
        {
            assert!(
                after + 12 <= before,
                "{label}: the backdrop must darken the dialog {point} ({before} -> {after})"
            );
        }
    }
}

#[test]
fn delete_workspace_confirm_requires_exact_name_and_allows_escape() {
    use ui::PlatformWindow as _;

    let app = session_with_archived_workspace();
    let (ws_id, ws_name) = app.shell(|shell, _, _| {
        let ws = shell.state.store.active_workspace();
        (ws.id.clone(), ws.name.clone())
    });
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.scroll_page(-400.0);
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();

    let has_input = app.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm.input")
    });
    assert!(has_input, "delete workspace confirm must mount name input");

    // Empty input keeps Delete disabled.
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
    });

    // Wrong name keeps Delete disabled.
    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), "Wrong Name");
    window.set_input_handler(input);
    app.window.request_frame();
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
    });

    // Escape closes the modal even while the name input is focused.
    app.press_key("escape");
    app.run_until_parked();
    let still_open = app.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    });
    assert!(!still_open, "Escape must close delete workspace confirm");
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
    });

    // Reopen: input must be cleared, and typing the exact name unlocks deletion.
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
    });

    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), &ws_name);
    window.set_input_handler(input);
    app.window.request_frame();

    // IME preedit: Escape cancels composition without closing the modal, and Delete is blocked
    // while composing even when the committed buffer already matches `ws_name`.
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_and_mark_text_in_range(None, "中", None);
    window.set_input_handler(input);
    app.window.request_frame();

    app.press_key("escape");
    app.run_until_parked();
    let still_open_after_ime_esc = app.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    });
    assert!(
        still_open_after_ime_esc,
        "Escape during IME preedit must cancel preedit without closing the modal"
    );

    // Re-enter IME preedit while buffer matches `ws_name`: clicking Delete must be blocked.
    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_and_mark_text_in_range(None, "中", None);
    window.set_input_handler(input);
    app.window.request_frame();

    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(
            shell.state.store.active_workspace().id,
            ws_id,
            "Delete must be blocked while IME composition is active"
        );
    });

    // Clicking the input discards preedit (`ClickPreedit::Discard`), unlocking Delete.
    app.click("desktop.settings.delete_workspace_confirm.input");
    app.run_until_parked();
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_ne!(shell.state.store.active_workspace().id, ws_id);
    });
}

#[test]
fn delete_workspace_confirm_enter_submits_without_reentrant_panic_and_guards_mismatch_or_ime() {
    use ui::PlatformWindow as _;

    let app = session_with_archived_workspace();
    let (ws_id, ws_name) = app.shell(|shell, _, _| {
        let ws = shell.state.store.active_workspace();
        (ws.id.clone(), ws.name.clone())
    });
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.scroll_page(-400.0);
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();

    // 1. Empty input + Enter must not delete.
    app.press_key("enter");
    app.run_until_parked();
    app.shell(|shell, _, _| assert_eq!(shell.state.store.active_workspace().id, ws_id));

    // 2. Mismatched name + Enter must not delete.
    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), "Wrong Name");
    window.set_input_handler(input);
    app.window.request_frame();
    app.press_key("enter");
    app.run_until_parked();
    app.shell(|shell, _, _| assert_eq!(shell.state.store.active_workspace().id, ws_id));

    // 3. Exact name + active IME composition + Enter must not delete.
    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), &ws_name);
    input.replace_and_mark_text_in_range(None, "中", None);
    window.set_input_handler(input);
    app.window.request_frame();
    app.press_key("enter");
    app.run_until_parked();
    app.shell(|shell, _, _| assert_eq!(shell.state.store.active_workspace().id, ws_id));

    // 4. Discard preedit (clicking input) then press Enter with exact name: must succeed without
    // re-entrant `CloudTextInput` read panic.
    app.click("desktop.settings.delete_workspace_confirm.input");
    app.run_until_parked();
    app.press_key("enter");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_ne!(
            shell.state.store.active_workspace().id,
            ws_id,
            "Enter with exact workspace name must confirm deletion without panic"
        );
    });
}

#[test]
fn cold_open_cloud_doc_auto_fetches_sharing_disabled_for_non_owner() {
    use super::{
        settings_cloud_ui_tests::signed_in_session,
        settings_controls_tests::{MockState, test_scope},
    };

    let mut mock = MockState::default();
    mock.is_owner = false;
    mock.settings.sharing.sharing_enabled = false;
    let (session, _shared) = signed_in_session(mock);
    session.shell(|view, _, cx| {
        view.state.modal = None;
        view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        let doc_id = view
            .state
            .store
            .docs
            .keys()
            .next()
            .expect("cloud doc")
            .clone();
        view.state.open_doc_in_active_pane(&doc_id);
        cx.notify();
    });
    session.run_until_parked();
    session.window.request_frame();
    session.run_until_parked();
    session.window.request_frame();

    // Without ever opening Settings, cold-opening the cloud doc auto-fetches workspace_sharing
    // and disables the Topbar Share button for non-owner members.
    session.shell(|view, _, _| {
        assert!(
            view.workspace_sharing_disabled(),
            "cold-opened cloud doc must auto-fetch sharing_enabled == false for non-owner"
        );
    });
    session.click("desktop.topbar.share");
    session.run_until_parked();
    session.shell(|view, _, _| {
        assert!(
            !view.has_open_shell_overlay(),
            "clicking disabled Share button must not open Share overlay"
        );
    });
}

#[test]
fn delete_workspace_confirm_tab_ring_includes_input_and_switches_between_3_and_4_stops() {
    use ui::PlatformWindow as _;

    let app = session_with_archived_workspace();
    let ws_name = app.shell(|shell, _, _| shell.state.store.active_workspace().name.clone());
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.scroll_page(-400.0);
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();

    let focused = |app: &Session| app.shell(|_, window, cx| window.focused(cx));

    // Initially focused on the workspace name input; confirm is disabled so the ring has 3 stops:
    // [close, input, cancel].
    let input_id = focused(&app).expect("initial focus on delete workspace input");
    app.press_key("tab");
    let cancel_id = focused(&app).expect("tab from input moves to cancel");
    assert_ne!(cancel_id, input_id);
    app.press_key("tab");
    let close_id =
        focused(&app).expect("tab from cancel wraps to close (skipping disabled confirm)");
    assert_ne!(close_id, input_id);
    assert_ne!(close_id, cancel_id);
    app.press_key("tab");
    assert_eq!(
        focused(&app).as_ref(),
        Some(&input_id),
        "tab from close returns to input"
    );

    // Reverse (Shift+Tab) on the 3-stop ring: input -> close -> cancel -> input.
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&close_id));
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&cancel_id));
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&input_id));

    // Type the exact workspace name: confirm becomes enabled so the ring has 4 stops:
    // [close, input, cancel, confirm].
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), &ws_name);
    window.set_input_handler(input);
    app.window.request_frame();

    app.press_key("tab");
    assert_eq!(focused(&app).as_ref(), Some(&cancel_id));
    app.press_key("tab");
    let confirm_id = focused(&app).expect("tab from cancel moves to enabled confirm");
    assert_ne!(confirm_id, input_id);
    assert_ne!(confirm_id, cancel_id);
    assert_ne!(confirm_id, close_id);
    app.press_key("tab");
    assert_eq!(focused(&app).as_ref(), Some(&close_id));
    app.press_key("tab");
    assert_eq!(focused(&app).as_ref(), Some(&input_id));

    // Reverse (Shift+Tab) on the 4-stop ring: input -> close -> confirm -> cancel -> input.
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&close_id));
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&confirm_id));
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&cancel_id));
    app.press_key("shift-tab");
    assert_eq!(focused(&app).as_ref(), Some(&input_id));
}

#[test]
fn inflight_sharing_disabled_closes_open_share_overlay_and_disables_menu_share() {
    use ui::PlatformWindow as _;

    use super::{
        settings_cloud_ui_tests::signed_in_session,
        settings_controls_tests::{MockState, test_scope},
    };

    let mock = MockState::default();
    let (mut session, _shared) = signed_in_session(mock);
    session.shell(|view, _, cx| {
        view.state.modal = None;
        view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        let doc_id = view
            .state
            .store
            .docs
            .keys()
            .next()
            .expect("cloud doc")
            .clone();
        view.state.open_doc_in_active_pane(&doc_id);
        cx.notify();
    });
    session.run_until_parked();
    session.window.request_frame();

    // Open Share overlay while sharing is enabled.
    session.click("desktop.topbar.share");
    session.run_until_parked();
    session.shell(|view, _, _| {
        assert!(
            view.has_open_shell_overlay(),
            "Share overlay must open when sharing_enabled is true"
        );
    });

    // Simulate in-flight workspace settings update flipping sharing_enabled to false:
    // HeaderOverlay::is_current must auto-close the open Share overlay on the next frame.
    session.shell(|view, _, cx| {
        let ws = view
            .cloud
            .settings
            .workspace
            .as_mut()
            .expect("workspace settings loaded");
        ws.sharing
            .as_mut()
            .expect("workspace sharing loaded")
            .sharing_enabled = false;
        cx.notify();
    });
    session.window.request_frame();
    session.run_until_parked();
    session.shell(|view, _, _| {
        assert!(
            !view.has_open_shell_overlay(),
            "open Share overlay must auto-close once sharing_enabled becomes false"
        );
    });

    // Narrow the window (< 500px pane width) so Share moves into the `...` header menu
    // (`MenuAction::Share`); clicking it while sharing is disabled must not open the Share overlay.
    session
        .window
        .resize(ui::size(ui::px(460.0), ui::px(800.0)));
    session.window.request_frame();
    session.run_until_parked();
    session.click("desktop.topbar.more");
    session.run_until_parked();
    let has_menu_share = session.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("desktop.header.menu.share")
    });
    assert!(
        has_menu_share,
        "narrow viewport header menu must include the Share row"
    );
    session.click("desktop.header.menu.share");
    session.run_until_parked();
    session.shell(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.header.share"),
            "disabled MenuAction::Share must not transition to the Share overlay"
        );
    });
}

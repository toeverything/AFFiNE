use ui::PlatformWindow as _;

use super::*;

fn type_delete_workspace_name(app: &Session) {
    let ws_name = app.shell(|shell, _, _| shell.state.store.active_workspace().name.clone());
    app.click("desktop.settings.delete_workspace_confirm.input");
    let mut window = app.window.clone();
    let mut input = window
        .take_input_handler()
        .expect("focused delete workspace confirm input");
    input.replace_text_in_range(Some(0..usize::MAX), &ws_name);
    window.set_input_handler(input);
    app.window.request_frame();
}

#[test]
fn failed_archive_aborts_local_workspace_deletion_and_preserves_state_until_retry() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    let (ws_id, doc_id) = app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .create_new_doc(affine_store::directory::DocMode::Page);
        let t = shell.state.logical_clock_ms;
        assert!(
            shell
                .state
                .store
                .rename_doc(&doc_id, "Important Local Doc", t)
        );
        shell.sync_editors(cx);
        (shell.state.store.active_workspace().id.clone(), doc_id)
    });
    app.run_until_parked();

    port.0.borrow_mut().archive_error =
        Some("stat /Users/alice/deleted-workspaces/ws.affine: disk full (os error 28)".into());
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.scroll_page(-400.0);
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.preference.delete_workspace"),
        "missing delete_workspace: {:?}",
        frame(&app)
            .elements
            .keys()
            .filter(|k| k.contains("preference") || k.contains("delete"))
            .collect::<Vec<_>>()
    );
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm.confirm"),
        "missing confirm button: {:?}",
        frame(&app)
            .elements
            .keys()
            .filter(|k| k.contains("delete"))
            .collect::<Vec<_>>()
    );
    type_delete_workspace_name(&app);
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();

    // Workspace, active ID, doc, and workspace list must remain intact after failed archive.
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
        assert!(shell.state.store.workspaces.iter().any(|w| w.id == ws_id));
        assert_eq!(
            shell
                .state
                .store
                .get_doc(&doc_id)
                .map(|d| d.meta.title.as_str()),
            Some("Important Local Doc")
        );
        assert!(shell.state.modal.is_some());
    });
    let snap = frame(&app);
    let archive_msg = text_of(&snap, "desktop.settings.preference.archive_error");
    assert!(archive_msg.contains("disk full"), "{archive_msg}");
    assert!(!archive_msg.contains("/Users/") && !archive_msg.contains("deleted-workspaces/"));
    assert!(port.0.borrow().items.is_empty());

    // Retry after fixing archive port deletes and archives cleanly.
    port.0.borrow_mut().archive_error = None;
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.preference.delete_workspace")
    );
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm.confirm"),
        "retry confirm dialog did not open"
    );
    type_delete_workspace_name(&app);
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_ne!(shell.state.store.active_workspace().id, ws_id);
        assert!(!shell.state.store.workspaces.iter().any(|w| w.id == ws_id));
    });
    assert_eq!(port.0.borrow().items.len(), 1);
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(ws_id.as_str())
    );
}

#[test]
fn same_modal_backup_empty_then_delete_workspace_then_switch_back_shows_archive() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.empty")
    );

    // Stay in the same settings modal: switch to Appearance, archive & delete local workspace, switch back.
    app.click(Page::Appearance.id());
    app.run_until_parked();
    let (deleted_id, snapshot) = app.shell(|shell, _, cx| {
        assert!(shell.state.store.rename_workspace("Freshly Archived"));
        shell.sync_editors(cx);
        let (id, snapshot) = shell
            .state
            .store
            .prepare_local_workspace_archive()
            .unwrap()
            .unwrap();
        (id, snapshot)
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(port.archive_local_workspace(snapshot))
        .unwrap();
    app.shell(|shell, _, cx| {
        assert!(shell.finish_delete_workspace_by_id(&deleted_id, cx));
        cx.notify();
    });
    app.run_until_parked();

    app.click(Page::Backup.id());
    app.run_until_parked();
    let snap = frame(&app);
    assert!(!snap.elements.contains_key("desktop.settings.backup.empty"));
    let row0 = text_of(&snap, "desktop.settings.backup.item.0");
    assert!(row0.contains("Freshly Archived"), "{row0}");
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(deleted_id.as_str())
    );
}

#[test]
fn two_open_windows_on_backup_auto_sync_list_when_window_a_acts() {
    let port = MockArchivePort::with_items(vec![
        archived("old", "Old Window Item", 5, 2, 1024),
        archived("new", "New Window Item", 0, 4, 2048),
    ]);
    let win_a = session_with_port(&port, false);
    let win_b = session_with_port(&port, false);

    win_a.click(Page::Backup.id());
    win_b.click(Page::Backup.id());
    win_a.run_until_parked();
    win_b.run_until_parked();
    assert!(text_of(&frame(&win_b), "desktop.settings.backup.item.0").contains("New Window Item"));

    // Window A restores the first archive.
    choose_row_action(&win_a, "restore");
    win_a.run_until_parked();

    // Window B receives notification and auto-reloads because archive_revision incremented.
    win_b.shell(|_, _, cx| cx.notify());
    win_b.run_until_parked();
    win_b.run_until_parked();
    let snap_b = frame(&win_b);
    assert!(text_of(&snap_b, "desktop.settings.backup.item.0").contains("Old Window Item"));
    assert!(
        !snap_b
            .elements
            .contains_key("desktop.settings.backup.item.1")
    );
}

#[test]
fn async_workspace_delete_does_not_block_ui_locks_modal_and_deletes_original_id_on_switch() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    let (target_id, other_id) = app.shell(|shell, _, _| {
        assert!(shell.state.store.workspaces.len() >= 2);
        let target_id = shell.state.store.workspaces[0].id.clone();
        let other_id = shell.state.store.workspaces[1].id.clone();
        assert_eq!(shell.state.store.active_workspace().id, target_id);
        (target_id, other_id)
    });

    port.0.borrow_mut().hold_archive = true;
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.scroll_page(-400.0);
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    type_delete_workspace_name(&app);
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();

    // Confirm modal stays locked open while async archival runs in the background.
    let snap = frame(&app);
    assert!(
        snap.elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    );
    app.press_key("escape");
    app.click("desktop.settings.delete_workspace_confirm.cancel");
    app.click("desktop.settings.delete_workspace_confirm.close");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    );

    // Switching active workspace while background archive is in flight must never delete the wrong one.
    app.shell(|shell, _, cx| {
        shell.state.switch_workspace(1);
        assert_eq!(shell.state.store.active_workspace().id, other_id);
        cx.notify();
    });
    port.release_archive();
    app.run_until_parked();

    app.shell(|shell, _, _| {
        assert!(
            !shell
                .state
                .store
                .workspaces
                .iter()
                .any(|w| w.id == target_id)
        );
        assert!(
            shell
                .state
                .store
                .workspaces
                .iter()
                .any(|w| w.id == other_id)
        );
        assert_eq!(shell.state.store.active_workspace().id, other_id);
        assert!(shell.state.modal.is_none());
    });
    assert_eq!(port.0.borrow().items.len(), 1);
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(target_id.as_str())
    );
}

#[test]
fn restore_survives_external_archive_revision_bump_without_deadlocking() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    port.0.borrow_mut().hold_restore = true;
    choose_row_action(&app, "restore");
    app.run_until_parked();
    let snap = frame(&app);
    assert!(!snap.elements["desktop.settings.backup.item.0"].interactive);

    // External revision bump and redraw while restore is in flight must not corrupt mutation token.
    {
        let mut s = port.0.borrow_mut();
        s.items
            .push(archived("gamma", "Gamma Archive", -1, 5, 4096));
        s.revision += 1;
    }
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();

    port.release_restore();
    app.run_until_parked();

    let snap = frame(&app);
    assert_eq!(
        text_of(&snap, "desktop.settings.backup.notice"),
        "Workspace enabled successfully"
    );
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Gamma Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.1").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);

    // Buttons remain interactive after mutation completes.
    choose_row_action(&app, "restore");
    app.run_until_parked();
    assert_eq!(port.0.borrow().restored, vec!["arch-alpha", "arch-gamma"]);
}

#[test]
fn restore_across_settings_page_switch_resolves_cleanly_with_single_reload() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();
    let calls_before = port.0.borrow().list_calls;

    port.0.borrow_mut().hold_restore = true;
    choose_row_action(&app, "restore");
    app.run_until_parked();

    // Switch away and back to Backup while restore is pending; visit_token increments.
    app.click(Page::Appearance.id());
    app.run_until_parked();
    app.click(Page::Backup.id());
    app.run_until_parked();
    assert_eq!(port.0.borrow().list_calls, calls_before);

    port.release_restore();
    app.run_until_parked();

    assert_eq!(port.0.borrow().list_calls, calls_before + 1);
    let snap = frame(&app);
    assert_eq!(
        text_of(&snap, "desktop.settings.backup.notice"),
        "Workspace enabled successfully"
    );
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);
}

#[test]
fn open_delete_prompt_defers_archive_revision_reload_until_confirm_completes() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    choose_row_action(&app, "delete");
    app.run_until_parked();
    let confirm_snap = frame(&app);
    assert!(
        confirm_snap
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    let deleted_label = text_of(&confirm_snap, "desktop.settings.backup.item.0.deleted");
    assert!(
        deleted_label.starts_with("Deleted on ") && deleted_label.contains(" at "),
        "expected 'Deleted on <date> at <time>', got {deleted_label:?}"
    );
    assert_eq!(
        text_of(
            &confirm_snap,
            "desktop.settings.backup.delete_confirm.title"
        ),
        "Delete workspace"
    );
    assert_eq!(
        text_of(
            &confirm_snap,
            "desktop.settings.backup.delete_confirm.description"
        ),
        "Are you sure you want to delete this workspace. This action cannot be undone. Make sure you no longer need them before proceeding."
    );
    let calls_before = port.0.borrow().list_calls;

    // External revision bump while delete prompt is open must not trigger reload or swallow confirm.
    {
        let mut s = port.0.borrow_mut();
        s.items
            .push(archived("gamma", "Gamma Archive", -1, 5, 4096));
        s.revision += 1;
    }
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    assert_eq!(port.0.borrow().list_calls, calls_before);
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );

    app.click("desktop.settings.backup.delete_confirm.confirm");
    app.run_until_parked();
    assert_eq!(port.0.borrow().deleted, vec!["arch-alpha"]);
    let snap = frame(&app);
    assert!(
        !snap
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Gamma Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.1").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);
}

#[cfg(test)]
mod menu {
    use super::*;

    #[test]
    fn backup_ui_sanitizes_host_paths_in_rendered_errors() {
        let port =
            MockArchivePort::with_items(vec![archived("alpha", "Alpha Archive", 0, 2, 2048)]);
        let leaked = ["/Users/", "/home/", "deleted-workspaces/", "os error"];
        port.0.borrow_mut().list_error =
            Some("stat /Users/a/deleted-workspaces/i: Permission denied (os error 13)".into());
        let app = session_with_port(&port, false);
        app.click(Page::Backup.id());
        app.run_until_parked();
        let list_msg = text_of(&frame(&app), "desktop.settings.backup.list_error");
        assert!(list_msg.contains("Permission denied"), "{list_msg}");
        assert!(leaked.iter().all(|s| !list_msg.contains(s)), "{list_msg}");

        port.0.borrow_mut().list_error = None;
        port.0.borrow_mut().restore_error =
            Some("read /home/b/deleted-workspaces/a: No such file (os error 2)".into());
        app.click("desktop.settings.backup.retry");
        app.run_until_parked();
        choose_row_action(&app, "restore");
        app.run_until_parked();
        let action_msg = text_of(&frame(&app), "desktop.settings.backup.error");
        assert!(action_msg.contains("No such file"), "{action_msg}");
        assert!(
            leaked.iter().all(|s| !action_msg.contains(s)),
            "{action_msg}"
        );
    }

    #[test]
    fn backup_menu_dismisses_with_escape_and_keeps_the_archive() {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let port = MockArchivePort::with_items(vec![
                archived("1", "Travel notes", 0, 4, 4096),
                archived("2", "Reading list", 1, 2, 2048),
            ]);
            let app = session_with_theme(&port, false, theme);
            app.click(Page::Backup.id());
            app.run_until_parked();
            app.click("desktop.settings.backup.item.0");
            app.run_until_parked();
            assert!(frame(&app).elements["desktop.settings.backup.item.0.restore"].interactive);
            if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
                app.capture(&std::path::Path::new(&dir).join(format!("backup-{name}.png")));
            }
            assert!(app.press_key("escape"));
            app.run_until_parked();
            let snap = frame(&app);
            assert!(
                !snap
                    .elements
                    .contains_key("desktop.settings.backup.item.0.restore")
            );
            assert!(
                snap.elements
                    .contains_key("desktop.settings.backup.item.0.more")
            );
            assert_eq!(port.0.borrow().items.len(), 2);
        }
    }
}
